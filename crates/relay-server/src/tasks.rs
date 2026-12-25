//! The hourly fetches of fuel prices and forecasts.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::{interval, Interval, MissedTickBehavior};

use crate::config::encode_hex;
use crate::prices::ParsedPrices;
use crate::weather::{fetch_weather, Weather};
use crate::{RelayEvent, RelayHandle};

/// A first tick now, then one every `period`, counted from the last when that one came late.
pub(crate) fn ticks(period: Duration) -> Interval {
    let mut tick = interval(period);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick
}

impl RelayHandle {
    /// Spawns the hourly price and weather refresh tasks (no-ops unless `external_fetch` is on).
    /// Abort the returned handles to stop them.
    pub fn spawn_background_tasks(&self) -> Vec<JoinHandle<()>> {
        if !self.config.external_fetch {
            return Vec::new();
        }
        let prices = self.clone();
        let weather = self.clone();
        vec![
            tokio::spawn(async move {
                let mut tick = ticks(prices.config.fetch_interval);
                loop {
                    tick.tick().await;
                    let _ = prices.refresh_prices().await;
                }
            }),
            tokio::spawn(async move {
                let mut tick = ticks(weather.config.fetch_interval);
                loop {
                    tick.tick().await;
                    weather.refresh_weather().await;
                }
            }),
        ]
    }

    /// Stores a parsed NSERB page. Returns how many (date, zone) prices were new or corrected.
    pub async fn ingest_prices(&self, parsed: ParsedPrices) -> usize {
        let now = self.now().unix;
        let new = self.state.write().await.prices.ingest(&parsed, now);
        if new > 0 {
            let _ = self.event_tx.send(RelayEvent::PricesUpdated);
        }
        new
    }

    /// Records a failed scrape: logs loudly, marks prices stale, raises an operator event.
    async fn note_price_failure(&self, message: String) {
        eprintln!("RELAY OPERATOR ALERT: fuel price scrape failed: {message}");
        self.state.write().await.prices.note_failure(&message);
        let _ = self.event_tx.send(RelayEvent::Operator {
            message: format!(
                "fuel price scrape failed, keeping previous prices (stale): {message}"
            ),
        });
    }

    /// Fetches and ingests the NSERB page once. Failures are recorded and returned.
    pub(crate) async fn refresh_prices(&self) -> Result<usize, String> {
        if self.config.price_url.is_empty() {
            return Ok(0);
        }
        let result: Result<String, String> = async {
            let resp = self
                .http
                .get(&self.config.price_url)
                .send()
                .await
                .map_err(|e| format!("request failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status()));
            }
            resp.text()
                .await
                .map_err(|e| format!("body read failed: {e}"))
        }
        .await;
        let now = self.now().unix;
        let parsed = result
            .and_then(|html| crate::prices::parse_nserb(&html))
            .and_then(|page| page.with_possible_date(now));
        let result = match parsed {
            Ok(page) => {
                let outdated = page.outdated(now);
                let new = self.ingest_prices(page).await;
                outdated.map_or(Ok(new), Err)
            }
            Err(e) => Err(e),
        };
        if let Err(e) = &result {
            self.note_price_failure(e.clone()).await;
        }
        result
    }

    /// Caches (and persists) a forecast for `device_id`.
    pub async fn set_weather(&self, device_id: [u8; 8], weather: Weather) {
        self.state.write().await.weather.set(device_id, weather);
    }

    /// Refreshes the forecast for every device with the climate reminder on and a target: its
    /// home point, else its last parked fix. Devices with the reminder off are never looked up.
    pub(crate) async fn refresh_weather(&self) {
        let url = &self.config.weather_url;
        if url.is_empty() {
            return;
        }
        let targets = {
            let st = self.state.read().await;
            let mut t = Vec::new();
            for (&id, car) in st.cars.iter() {
                // Coordinates leave the relay only for a device whose reminder is switched on.
                let climate = st.settings.of(&id).climate;
                if !climate.enabled {
                    continue;
                }
                if let Some(h) = climate.home {
                    t.push((id, h.lat, h.lon));
                } else if let Some(f) = car.live.fix {
                    t.push((id, f64::from(f.lat_e7) / 1e7, f64::from(f.lon_e7) / 1e7));
                }
            }
            t
        };
        for (id, lat, lon) in targets {
            match fetch_weather(&self.http, url, lat, lon, self.now().unix).await {
                Ok(w) => self.set_weather(id, w).await,
                Err(e) => eprintln!("relay weather: refresh for {} failed: {e}", encode_hex(&id)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::date_to_unix;
    use crate::settings::{Home, Settings};
    use crate::test_support::*;
    use crate::RelayConfig;
    use std::sync::{Arc, Mutex as StdMutex};

    const ECCC_JSON: &str = include_str!("../tests/fixtures/eccc-citypage-halifax.json");

    #[tokio::test]
    async fn weather_is_fetched_only_when_the_climate_reminder_is_on() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h2 = hits.clone();
        let url = serve(axum::Router::new().route(
            "/items",
            axum::routing::get(move || {
                let h = h2.clone();
                async move {
                    h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    ECCC_JSON.to_string()
                }
            }),
        ))
        .await;
        let relay = relay_with(
            RelayConfig::new([0x11; 32])
                .with_weather_url(format!("{url}/items"))
                .with_external_fetch(true),
        )
        .await;
        // A home point and a last fix, but the reminder is off.
        let mut s = Settings::default();
        s.climate.home = Some(Home {
            lat: 44.6476,
            lon: -63.5806,
        });
        relay.put_settings(DEV, s.clone()).await.unwrap();
        relay.refresh_weather().await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no request while off"
        );
        assert!(forecast(&relay).await.is_none());

        // Switched on: the same call now fetches.
        s.climate.enabled = true;
        relay.put_settings(DEV, s).await.unwrap();
        relay.refresh_weather().await;
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(forecast(&relay).await.is_some());
    }

    async fn serve(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn price_scraper_stores_new_prices_and_flags_failures() {
        let body = Arc::new(StdMutex::new(NSERB_HTML.to_string()));
        let b2 = body.clone();
        let url = serve(axum::Router::new().route(
            "/prices",
            axum::routing::get(move || {
                let b = b2.clone();
                async move { b.lock().unwrap().clone() }
            }),
        ))
        .await;
        let clock = test_clock(date_to_unix("2026-12-05").unwrap());
        let relay_clock = clock.clone();
        let relay = relay_with(
            RelayConfig::new([0x11; 32])
                .with_price_url(format!("{url}/prices"))
                .with_clock(move || relay_clock.load(std::sync::atomic::Ordering::SeqCst)),
        )
        .await;
        let mut events = relay.subscribe_events();

        assert_eq!(relay.refresh_prices().await, Ok(6));
        assert_eq!(events.recv().await.unwrap(), RelayEvent::PricesUpdated);
        assert_eq!(
            relay.refresh_prices().await,
            Ok(0),
            "same date stores nothing"
        );
        let snap = relay.price_snapshot().await;
        assert!(!snap.stale);
        assert_eq!(snap.current[0].min_tenths_cent, 1624);

        // The page changes shape: loud failure, old prices kept and marked stale.
        *body.lock().unwrap() = "<html>redesigned</html>".to_string();
        assert!(relay.refresh_prices().await.is_err());
        match events.recv().await.unwrap() {
            RelayEvent::Operator { message } => {
                assert!(message.contains("scrape failed"), "{message}")
            }
            other => panic!("expected operator event, got {other:?}"),
        }
        let snap = relay.price_snapshot().await;
        assert!(snap.stale);
        assert!(snap.last_error.is_some());
        assert_eq!(snap.current.len(), 6, "old prices kept");

        // So does a mistyped year, which would otherwise be the current price until then.
        *body.lock().unwrap() = NSERB_HTML.replace("2026-12-04", "2062-12-04");
        assert!(relay.refresh_prices().await.is_err());
        assert_eq!(relay.price_snapshot().await.history.len(), 6);

        // Recovery clears the flag.
        *body.lock().unwrap() = NSERB_HTML.replace("2026-12-04", "2026-12-11");
        assert_eq!(relay.refresh_prices().await, Ok(6));
        assert!(!relay.price_snapshot().await.stale);

        // A page that still reads well but is no longer kept up. A price a few days late is normal.
        set_clock(&clock, date_to_unix("2026-12-20").unwrap());
        assert_eq!(relay.refresh_prices().await, Ok(0));
        set_clock(&clock, date_to_unix("2026-12-22").unwrap());
        assert!(relay.refresh_prices().await.is_err());
        let snap = relay.price_snapshot().await;
        assert!(snap.stale);
        assert!(snap.last_error.unwrap().contains("2026-12-11"));
        assert_eq!(snap.current.len(), 6);
    }

    #[tokio::test]
    async fn an_empty_price_url_is_no_failed_scrape() {
        let relay = relay_with(RelayConfig::new([0x11; 32]).with_price_url("")).await;
        let mut events = relay.subscribe_events();
        assert_eq!(relay.refresh_prices().await, Ok(0));
        let snap = relay.price_snapshot().await;
        assert!(!snap.stale);
        assert_eq!(snap.last_error, None);
        assert!(events.try_recv().is_err(), "no operator event");
    }

    #[tokio::test]
    async fn weather_refresh_widens_bbox_and_caches_nearest_city() {
        let calls = Arc::new(StdMutex::new(Vec::<String>::new()));
        let c2 = calls.clone();
        let url = serve(axum::Router::new().route(
            "/items",
            axum::routing::get(move |axum::extract::RawQuery(q): axum::extract::RawQuery| {
                let c = c2.clone();
                async move {
                    let q = q.unwrap_or_default();
                    let n = {
                        let mut g = c.lock().unwrap();
                        g.push(q);
                        g.len()
                    };
                    if n < 2 {
                        r#"{"type":"FeatureCollection","features":[]}"#.to_string()
                    } else {
                        ECCC_JSON.to_string()
                    }
                }
            }),
        ))
        .await;
        let relay =
            relay_with(RelayConfig::new([0x11; 32]).with_weather_url(format!("{url}/items"))).await;
        let mut s = Settings::default();
        s.climate.enabled = true;
        s.climate.home = Some(Home {
            lat: 44.6476,
            lon: -63.5806,
        });
        relay.put_settings(DEV, s).await.unwrap();

        relay.refresh_weather().await;
        let w = forecast(&relay).await.expect("weather cached");
        assert_eq!(w.city, "Halifax");
        assert_eq!((w.low_c, w.high_c), (Some(-6), Some(9)));
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2, "first bbox empty, second found");
        assert!(calls[0].contains("bbox=") && calls[0].contains("f=json"));
    }
}
