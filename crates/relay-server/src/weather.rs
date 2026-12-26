//! Environment Canada MSC GeoMet `citypageweather-realtime` forecast lookup.
//!
//! The relay keeps tomorrow's low and high precomputed so the park-time climate reminder never
//! needs the network.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::climate::haversine_m;
use crate::config::{decode_hex_array, encode_hex};
use crate::store::{Kind, Store};

/// Default GeoMet items endpoint.
pub(crate) const GEOMET_URL: &str =
    "https://api.weather.gc.ca/collections/citypageweather-realtime/items";

/// Bounding-box half-widths in degrees tried in order until a city is found.
const BBOX_HALF_WIDTHS: [f64; 5] = [0.3, 0.6, 1.2, 2.4, 4.8];

/// Cached forecast for the city nearest a location.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    /// City name (English).
    pub city: String,
    /// City latitude in degrees.
    pub city_lat: f64,
    /// City longitude in degrees.
    pub city_lon: f64,
    /// Latitude the lookup was made for, degrees times 1e7.
    pub target_lat_e7: i32,
    /// Longitude the lookup was made for, degrees times 1e7.
    pub target_lon_e7: i32,
    /// Tomorrow's low in whole degrees Celsius (the next night period).
    pub low_c: Option<i16>,
    /// Tomorrow's high in whole degrees Celsius (the next day period after today).
    pub high_c: Option<i16>,
    /// Forecast issue time reported by ECCC.
    pub issued: Option<String>,
    /// When the relay fetched it (Unix seconds).
    pub fetched_unix: i64,
}

#[derive(Serialize, Deserialize)]
struct WeatherRecord {
    device_id: String,
    #[serde(flatten)]
    weather: Weather,
}

/// The newest forecast of each car. No other is ever used.
pub(crate) struct Forecasts {
    store: Store,
    cars: HashMap<[u8; 8], WeatherRecord>,
}

impl Forecasts {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let mut cars = HashMap::new();
        let records = store.load_as::<WeatherRecord>(Kind::Weather)?;
        let rows = records.len();
        for record in records {
            if let Ok(id) = decode_hex_array::<8>(&record.device_id) {
                cars.insert(id, record);
            }
        }
        store.compact(Kind::Weather, cars.values(), rows, 1);
        Ok(Self { store, cars })
    }

    pub(crate) fn get(&self, device_id: &[u8; 8]) -> Option<&Weather> {
        self.cars.get(device_id).map(|record| &record.weather)
    }

    pub(crate) fn set(&mut self, device_id: [u8; 8], weather: Weather) {
        let record = WeatherRecord {
            device_id: encode_hex(&device_id),
            weather,
        };
        let _ = self.store.append_logged(Kind::Weather, &record);
        self.cars.insert(device_id, record);
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Class {
    Low,
    High,
}

fn period_temp(period: &Value) -> Option<(Class, i16)> {
    let t = period
        .get("temperatures")?
        .get("temperature")?
        .as_array()?
        .first()?;
    let class = match t.get("class")?.get("en")?.as_str()? {
        "low" => Class::Low,
        "high" => Class::High,
        _ => return None,
    };
    let v = t.get("value")?.get("en")?;
    let n = v
        .as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
    Some((class, n.round() as i16))
}

/// Derives `(tomorrow_low, tomorrow_high)` from `forecastGroup.forecasts[]`.
///
/// The forecast starts with either "Today" (a high) or "Tonight" (a low). Tomorrow's low is the
/// first low period (the coming night). Tomorrow's high is the first high period after today: when
/// the list begins with today's high it is skipped.
fn tomorrow_low_high(forecasts: &[Value]) -> (Option<i16>, Option<i16>) {
    let temps: Vec<Option<(Class, i16)>> = forecasts.iter().map(period_temp).collect();
    let low = temps
        .iter()
        .flatten()
        .find(|(c, _)| *c == Class::Low)
        .map(|(_, v)| *v);
    let skip = usize::from(matches!(temps.first(), Some(Some((Class::High, _)))));
    let high = temps
        .iter()
        .skip(skip)
        .flatten()
        .find(|(c, _)| *c == Class::High)
        .map(|(_, v)| *v);
    (low, high)
}

/// Picks the nearest city feature to `(lat, lon)` and extracts its forecast.
fn parse_citypage(v: &Value, lat: f64, lon: f64, now_unix: i64) -> Option<Weather> {
    let features = v.get("features")?.as_array()?;
    let mut best: Option<(f64, &Value, f64, f64)> = None;
    for f in features {
        let Some(c) = f
            .get("geometry")
            .and_then(|g| g.get("coordinates"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let (Some(clon), Some(clat)) = (
            c.first().and_then(Value::as_f64),
            c.get(1).and_then(Value::as_f64),
        ) else {
            continue;
        };
        let d = haversine_m(lat, lon, clat, clon);
        if best.as_ref().is_none_or(|b| d < b.0) {
            best = Some((d, f, clat, clon));
        }
    }
    let (_, feature, clat, clon) = best?;
    let props = feature.get("properties")?;
    let forecasts = props.get("forecastGroup")?.get("forecasts")?.as_array()?;
    let (low_c, high_c) = tomorrow_low_high(forecasts);
    if low_c.is_none() && high_c.is_none() {
        return None;
    }
    let city = props
        .get("name")
        .and_then(|n| n.get("en").and_then(Value::as_str).or_else(|| n.as_str()))
        .unwrap_or("unknown")
        .to_string();
    let issued = props
        .get("forecastGroup")
        .and_then(|g| g.get("timestamp"))
        .and_then(|t| t.get("en").and_then(Value::as_str).or_else(|| t.as_str()))
        .map(str::to_string);
    Some(Weather {
        city,
        city_lat: clat,
        city_lon: clon,
        target_lat_e7: (lat * 1e7).round() as i32,
        target_lon_e7: (lon * 1e7).round() as i32,
        low_c,
        high_c,
        issued,
        fetched_unix: now_unix,
    })
}

/// GeoMet request URL for a bounding box of half-width `half` degrees around the point.
fn bbox_url(base: &str, lat: f64, lon: f64, half: f64) -> String {
    format!(
        "{base}?f=json&lang=en&bbox={:.4},{:.4},{:.4},{:.4}",
        lon - half,
        lat - half,
        lon + half,
        lat + half
    )
}

/// Fetches the forecast for the city nearest `(lat, lon)`, widening the bbox until one is found.
/// The URL shows where the car or its home is, so no error may hold it.
pub(crate) async fn fetch_weather(
    client: &reqwest::Client,
    base: &str,
    lat: f64,
    lon: f64,
    now_unix: i64,
) -> Result<Weather, String> {
    for half in BBOX_HALF_WIDTHS {
        let url = bbox_url(base, lat, lon, half);
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("weather request failed: {}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("weather HTTP {}", resp.status()));
        }
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("weather JSON parse failed: {}", e.without_url()))?;
        let empty = v
            .get("features")
            .and_then(Value::as_array)
            .is_none_or(|a| a.is_empty());
        if empty {
            continue;
        }
        return parse_citypage(&v, lat, lon, now_unix)
            .ok_or_else(|| "weather response had no usable forecast".to_string());
    }
    Err("no ECCC city found near location".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/eccc-citypage-halifax.json");

    #[test]
    fn parses_halifax_tomorrow() {
        let v: Value = serde_json::from_str(FIXTURE).unwrap();
        let w = parse_citypage(&v, 44.6476, -63.5806, 1_000).unwrap();
        assert_eq!(w.city, "Halifax");
        assert_eq!(w.low_c, Some(-6), "tonight's low");
        assert_eq!(w.high_c, Some(9), "Monday's high, not today's");
        assert_eq!(w.issued.as_deref(), Some("2026-12-06T15:00:00Z"));
        assert_eq!(w.fetched_unix, 1_000);
    }

    #[test]
    fn a_start_keeps_the_newest_forecast_of_each_car() {
        let store = Store::open(crate::test_support::temp_dir("weather")).unwrap();
        let page: Value = serde_json::from_str(FIXTURE).unwrap();
        let fetched = |at| parse_citypage(&page, 44.6476, -63.5806, at).unwrap();
        let mut forecasts = Forecasts::load(store.clone()).unwrap();
        for (car, at) in [([1; 8], 1), ([2; 8], 2), ([1; 8], 3), ([1; 8], 4)] {
            forecasts.set(car, fetched(at));
        }
        let by_car = || {
            let mut rows = store.load(Kind::Weather).unwrap();
            rows.sort_by_key(|row| row["device_id"].to_string());
            rows
        };
        let all = store.load(Kind::Weather).unwrap();
        assert_eq!(all.len(), 4);

        for _ in 0..2 {
            let restarted = Forecasts::load(store.clone()).unwrap();
            assert_eq!(restarted.get(&[1; 8]), Some(&fetched(4)));
            assert_eq!(restarted.get(&[2; 8]), Some(&fetched(2)));
            assert_eq!(by_car(), [all[3].clone(), all[1].clone()]);
        }
    }

    #[test]
    fn evening_forecast_starts_with_a_low() {
        let mk = |class: &str, v: i64| serde_json::json!({"temperatures":{"temperature":[{"class":{"en":class},"value":{"en":v}}]}});
        let f = vec![mk("low", -9), mk("high", 3), mk("low", -1)];
        assert_eq!(tomorrow_low_high(&f), (Some(-9), Some(3)));
        let f = vec![mk("high", 2), mk("low", -4), mk("high", 12)];
        assert_eq!(tomorrow_low_high(&f), (Some(-4), Some(12)));
    }

    #[tokio::test]
    async fn no_error_tells_where_the_car_is() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        // The first request gets a page that is not JSON, the second no answer.
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 2048]).await;
            let page = b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nconnection: close\r\n\r\noops";
            socket.write_all(page).await.unwrap();
        });
        for expected in ["weather JSON parse failed", "weather request failed"] {
            let client = reqwest::Client::new();
            let result = fetch_weather(&client, &base, 44.6476, -63.5806, 1_000).await;
            let error = result.unwrap_err();
            assert!(error.starts_with(expected), "{error}");
            for part in ["bbox", "44.", "-63."] {
                assert!(!error.contains(part), "{error}");
            }
        }
    }

    #[test]
    fn bbox_format() {
        let u = bbox_url(GEOMET_URL, 44.5, -63.5, 0.3);
        assert!(u.ends_with("bbox=-63.8000,44.2000,-63.2000,44.8000"), "{u}");
        assert!(u.contains("f=json&lang=en"));
    }
}
