//! Park-time climate reminder decision (pure, no I/O).

use crate::local_time::LocalTime;
use crate::settings::Settings;
use crate::weather::Weather;

/// Forecasts older than this are not used for reminders.
const MAX_FORECAST_AGE_SECS: i64 = 12 * 3600;

/// Great-circle distance in metres between two WGS84 points in degrees.
pub(crate) fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dphi = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dphi / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().asin()
}

/// A parked position with its horizontal accuracy.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParkPosition {
    /// Latitude in degrees times 1e7.
    pub lat_e7: i32,
    /// Longitude in degrees times 1e7.
    pub lon_e7: i32,
    /// Horizontal accuracy in metres.
    pub accuracy_m: u16,
}

/// Outcome of evaluating the reminder for one park.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClimateDecision {
    /// Reminder disabled in settings.
    Disabled,
    /// Enabled but no home point set.
    NoHome,
    /// Parked farther than `home_radius_m + accuracy_m` from home.
    Outside,
    /// No (fresh enough) forecast cached.
    NoForecast,
    /// Mild day and `notify_mild_days` is off.
    Quiet,
    /// Send this notification.
    Notify {
        /// Notification title.
        title: String,
        /// Notification body.
        body: String,
        /// What the forecast calls for: `"heat"`, `"cool"` or `"none"` (heat wins when both).
        need: &'static str,
        /// The forecast temperature behind `need` (the coming low for heat, tomorrow's high for cool).
        forecast_c: Option<i16>,
    },
}

/// Before this local hour the coming low is tonight's, so the reminder says "Tonight".
const TONIGHT_BEFORE_HOUR: u8 = 15;

/// Formats whole degrees with a true minus sign, e.g. `-12` becomes `"−12 °C"`.
fn fmt_temp(c: i16) -> String {
    if c < 0 {
        format!("\u{2212}{} \u{00b0}C", -i32::from(c))
    } else {
        format!("{c} \u{00b0}C")
    }
}

/// Decides whether to remind about a park at `pos`.
pub fn climate_decision(
    settings: &Settings,
    pos: ParkPosition,
    weather: Option<&Weather>,
    now_unix: i64,
    local: LocalTime,
) -> ClimateDecision {
    let c = &settings.climate;
    if !c.enabled {
        return ClimateDecision::Disabled;
    }
    let Some(home) = c.home else {
        return ClimateDecision::NoHome;
    };
    let dist = haversine_m(
        f64::from(pos.lat_e7) / 1e7,
        f64::from(pos.lon_e7) / 1e7,
        home.lat,
        home.lon,
    );
    if dist > f64::from(c.home_radius_m) + f64::from(pos.accuracy_m) {
        return ClimateDecision::Outside;
    }
    let Some(w) = weather.filter(|w| now_unix - w.fetched_unix <= MAX_FORECAST_AGE_SECS) else {
        return ClimateDecision::NoForecast;
    };
    // The forecast's low is the coming night and its high is the next day's. A park before
    // mid-afternoon must not call that night "tomorrow".
    let (_, hour) = local.day_and_hour(now_unix);
    let tonight = hour < TONIGHT_BEFORE_HOUR;
    let cold = w.low_c.filter(|l| *l < c.heat_below_c);
    let hot = w.high_c.filter(|h| *h > c.ac_above_c);
    let mut body = String::new();
    if let Some(low) = cold {
        body.push_str(&format!(
            "{}\u{2019}s low is {}. Set the heat before you leave the car.",
            if tonight { "Tonight" } else { "Tomorrow" },
            fmt_temp(low)
        ));
    }
    if let Some(high) = hot {
        if !body.is_empty() {
            body.push(' ');
        }
        body.push_str(&format!(
            "Tomorrow\u{2019}s high is {}. Set the A/C before you leave the car.",
            fmt_temp(high)
        ));
    }
    if body.is_empty() {
        if !c.notify_mild_days {
            return ClimateDecision::Quiet;
        }
        let (both, low_only) = if tonight {
            ("Tonight and tomorrow look mild", "Tonight looks mild")
        } else {
            ("Tomorrow looks mild", "Tomorrow looks mild")
        };
        body = match (w.low_c, w.high_c) {
            (Some(l), Some(h)) => format!(
                "{both}, low {} and high {}. No climate changes needed.",
                fmt_temp(l),
                fmt_temp(h)
            ),
            (Some(l), None) => format!(
                "{low_only}, low {}. No climate changes needed.",
                fmt_temp(l)
            ),
            (None, Some(h)) => format!(
                "Tomorrow looks mild, high {}. No climate changes needed.",
                fmt_temp(h)
            ),
            (None, None) => return ClimateDecision::NoForecast,
        };
    }
    let (need, forecast_c) = match (cold, hot) {
        (Some(l), _) => ("heat", Some(l)),
        (None, Some(h)) => ("cool", Some(h)),
        (None, None) => ("none", None),
    };
    ClimateDecision::Notify {
        title: crate::notification_copy::climate_title(need).to_string(),
        body,
        need,
        forecast_c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_time::{days_from_civil, HALIFAX};
    use crate::settings::Home;
    use std::time::Instant;

    const HOME_LAT: f64 = 44.6476;
    const HOME_LON: f64 = -63.5806;
    /// 1970-01-12 09:48 in Halifax (AST), 100 s after the test forecast was fetched.
    const MORNING: i64 = 1_000_100;
    /// 1970-01-12 18:46 in Halifax, still inside the forecast's age limit.
    const EVENING: i64 = 1_032_400;

    fn climate_decision(
        settings: &Settings,
        pos: ParkPosition,
        weather: Option<&Weather>,
        now_unix: i64,
    ) -> ClimateDecision {
        super::climate_decision(settings, pos, weather, now_unix, HALIFAX)
    }

    fn settings() -> Settings {
        let mut s = Settings::default();
        s.climate.enabled = true;
        s.climate.home = Some(Home {
            lat: HOME_LAT,
            lon: HOME_LON,
        });
        s
    }

    fn weather(low: i16, high: i16) -> Weather {
        Weather {
            city: "Halifax".into(),
            city_lat: HOME_LAT,
            city_lon: HOME_LON,
            target_lat_e7: 0,
            target_lon_e7: 0,
            low_c: Some(low),
            high_c: Some(high),
            issued: None,
            fetched_unix: 1_000_000,
        }
    }

    /// A position `north_m` metres north of home.
    fn pos(north_m: f64, acc: u16) -> ParkPosition {
        let dlat = north_m / 111_195.0;
        ParkPosition {
            lat_e7: ((HOME_LAT + dlat) * 1e7).round() as i32,
            lon_e7: (HOME_LON * 1e7).round() as i32,
            accuracy_m: acc,
        }
    }

    #[test]
    fn tonight_follows_the_configured_local_time() {
        // 18:46 in Halifax is 14:46 at UTC-8.
        let pacific = LocalTime {
            utc_offset_minutes: -480,
            daylight_saving: true,
        };
        let w = weather(-12, 2);
        for (local, word) in [(HALIFAX, "Tomorrow"), (pacific, "Tonight")] {
            let decision =
                super::climate_decision(&settings(), pos(0.0, 5), Some(&w), EVENING, local);
            let ClimateDecision::Notify { body, .. } = decision else {
                panic!("no reminder");
            };
            assert!(body.starts_with(word), "{body}");
        }
    }

    #[test]
    fn cold_hot_both_mild_and_quiet() {
        let s = settings();
        let now = EVENING;
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&s, pos(0.0, 5), Some(&weather(-12, 2)), now)
        else {
            panic!("expected notify");
        };
        assert_eq!(
            body,
            "Tomorrow\u{2019}s low is \u{2212}12 \u{00b0}C. Set the heat before you leave the car."
        );
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&s, pos(0.0, 5), Some(&weather(10, 29)), now)
        else {
            panic!()
        };
        assert_eq!(
            body,
            "Tomorrow\u{2019}s high is 29 \u{00b0}C. Set the A/C before you leave the car."
        );
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&s, pos(0.0, 5), Some(&weather(-8, 30)), now)
        else {
            panic!()
        };
        assert!(body.contains("low is \u{2212}8") && body.contains("high is 30"));
        assert_eq!(
            climate_decision(&s, pos(0.0, 5), Some(&weather(3, 14)), now),
            ClimateDecision::Quiet
        );
        let mut mild = s.clone();
        mild.climate.notify_mild_days = true;
        assert!(matches!(
            climate_decision(&mild, pos(0.0, 5), Some(&weather(3, 14)), now),
            ClimateDecision::Notify { .. }
        ));
        // Thresholds are strict: exactly -5 low and exactly 25 high are mild.
        assert_eq!(
            climate_decision(&s, pos(0.0, 5), Some(&weather(-5, 25)), now),
            ClimateDecision::Quiet
        );
    }

    #[test]
    fn inside_outside_and_edge_with_accuracy() {
        let s = settings(); // radius 150 m
        let w = weather(-12, 2);
        let now = 1_000_100;
        assert!(matches!(
            climate_decision(&s, pos(100.0, 5), Some(&w), now),
            ClimateDecision::Notify { .. }
        ));
        assert_eq!(
            climate_decision(&s, pos(400.0, 5), Some(&w), now),
            ClimateDecision::Outside
        );
        // 200 m away: outside with accuracy 20 (limit 170), inside with accuracy 60 (limit 210).
        assert_eq!(
            climate_decision(&s, pos(200.0, 20), Some(&w), now),
            ClimateDecision::Outside
        );
        assert!(matches!(
            climate_decision(&s, pos(200.0, 60), Some(&w), now),
            ClimateDecision::Notify { .. }
        ));
    }

    #[test]
    fn disabled_nohome_stale_forecast_and_speed() {
        let w = weather(-12, 2);
        let mut s = settings();
        s.climate.enabled = false;
        assert_eq!(
            climate_decision(&s, pos(0.0, 5), Some(&w), 1_000_100),
            ClimateDecision::Disabled
        );
        let mut s = settings();
        s.climate.home = None;
        assert_eq!(
            climate_decision(&s, pos(0.0, 5), Some(&w), 1_000_100),
            ClimateDecision::NoHome
        );
        let s = settings();
        assert_eq!(
            climate_decision(&s, pos(0.0, 5), None, 1_000_100),
            ClimateDecision::NoForecast
        );
        assert_eq!(
            climate_decision(
                &s,
                pos(0.0, 5),
                Some(&w),
                1_000_000 + MAX_FORECAST_AGE_SECS + 1
            ),
            ClimateDecision::NoForecast
        );
        let t = Instant::now();
        for _ in 0..1000 {
            let _ = climate_decision(&s, pos(0.0, 5), Some(&w), 1_000_100);
        }
        assert!(
            t.elapsed().as_millis() < 100,
            "1000 decisions well under 100 ms"
        );
    }

    #[test]
    fn morning_park_calls_tonights_low_tonight() {
        let s = settings();
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&s, pos(0.0, 5), Some(&weather(-12, 2)), MORNING)
        else {
            panic!("expected notify");
        };
        assert_eq!(
            body,
            "Tonight\u{2019}s low is \u{2212}12 \u{00b0}C. Set the heat before you leave the car."
        );
        let mut mild = s.clone();
        mild.climate.notify_mild_days = true;
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&mild, pos(0.0, 5), Some(&weather(3, 14)), MORNING)
        else {
            panic!()
        };
        assert_eq!(
            body,
            "Tonight and tomorrow look mild, low 3 \u{00b0}C and high 14 \u{00b0}C. No climate changes needed."
        );
    }

    #[test]
    fn tonight_tomorrow_switches_at_15_00_local_in_standard_and_daylight_time() {
        let s = settings();
        // (year, month, day, offset from UTC in hours): December is AST, July is ADT.
        for (y, m, d, off) in [(2026, 12, 15, -4i64), (2026, 7, 15, -3)] {
            let local = |h: i64, min: i64| {
                days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60 - off * 3600
            };
            for (h, min, expect) in [(14, 59, "Tonight\u{2019}s"), (15, 0, "Tomorrow\u{2019}s")] {
                let now = local(h, min);
                let mut w = weather(-12, 2);
                w.fetched_unix = now - 100;
                let ClimateDecision::Notify { body, .. } =
                    climate_decision(&s, pos(0.0, 5), Some(&w), now)
                else {
                    panic!("expected notify at {h}:{min}");
                };
                assert!(
                    body.starts_with(&format!("{expect} low is")),
                    "{y}-{m} {h}:{min}: {body}"
                );
            }
        }
    }

    #[test]
    fn morning_hot_and_low_only_mild_wording() {
        let s = settings();
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&s, pos(0.0, 5), Some(&weather(10, 29)), MORNING)
        else {
            panic!()
        };
        assert_eq!(
            body,
            "Tomorrow\u{2019}s high is 29 \u{00b0}C. Set the A/C before you leave the car."
        );
        let mut mild = s.clone();
        mild.climate.notify_mild_days = true;
        let mut w = weather(3, 14);
        w.high_c = None;
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&mild, pos(0.0, 5), Some(&w), MORNING)
        else {
            panic!()
        };
        assert_eq!(
            body,
            "Tonight looks mild, low 3 \u{00b0}C. No climate changes needed."
        );
        // A high only has no night to name, so it reads the same morning or evening.
        let mut w = weather(3, 14);
        w.low_c = None;
        let ClimateDecision::Notify { body, .. } =
            climate_decision(&mild, pos(0.0, 5), Some(&w), MORNING)
        else {
            panic!()
        };
        assert_eq!(
            body,
            "Tomorrow looks mild, high 14 \u{00b0}C. No climate changes needed."
        );
    }
}

#[cfg(test)]
mod reminder_tests {
    use super::*;
    use crate::settings::Home;
    use crate::test_support::*;
    use crate::{PushNotification, RecordingAlertNotifier, RelayConfig};
    use rstart_proto::TelemetrySnapshot;
    use std::sync::Arc;
    use std::time::Duration;

    fn halifax_weather(low: i16, high: i16) -> Weather {
        halifax_weather_at(low, high, EVENING)
    }

    #[tokio::test]
    async fn climate_reminder_fresh_fix_is_immediate_and_home_gated() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;

        // Inside home with a 5 s old fix: decided on the spot.
        let t = std::time::Instant::now();
        park(&relay, Some(fix(HALIFAX, 5))).await;
        let elapsed = t.elapsed();
        assert!(
            elapsed < Duration::from_millis(100),
            "decision took {elapsed:?}"
        );
        let pushes = notifier.pushes().await;
        assert_eq!(pushes.len(), 1);
        assert_eq!(
            pushes[0].1.body,
            "Tomorrow\u{2019}s low is \u{2212}12 \u{00b0}C. Set the heat before you leave the car."
        );

        // Parked outside home: nothing.
        park(&relay, Some(fix(BRIDGEWATER, 5))).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    #[tokio::test]
    async fn climate_reminder_edge_uses_fix_accuracy() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        // About 190 m north of home (radius 150): outside at 5 m accuracy, inside at 60 m.
        let north = ((44.6476 + 190.0 / 111_195.0) * 1e7) as i32;
        let mut f = fix((north, -635_806_000), 5);
        park(&relay, Some(f)).await;
        assert_eq!(notifier.pushes().await.len(), 0);
        f.accuracy_m = 60;
        park(&relay, Some(f)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    #[tokio::test]
    async fn climate_reminder_mild_day_toggle() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        relay.set_weather(DEV, halifax_weather(4, 14)).await;
        park(&relay, Some(fix(HALIFAX, 1))).await;
        assert_eq!(notifier.pushes().await.len(), 0);
        let mut s = relay.settings(DEV).await.unwrap();
        s.climate.notify_mild_days = true;
        relay.put_settings(DEV, s).await.unwrap();
        park(&relay, Some(fix(HALIFAX, 1))).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    /// A notifier whose push hand-off can be made to fail.
    #[derive(Default)]
    struct FlakyNotifier {
        fail: std::sync::atomic::AtomicBool,
        inner: RecordingAlertNotifier,
    }

    impl crate::AlertNotifier for FlakyNotifier {
        fn on_alert(&self, d: [u8; 8], a: rstart_proto::AlertEvent, s: TelemetrySnapshot) {
            self.inner.on_alert(d, a, s);
        }

        fn on_push(&self, d: [u8; 8], p: PushNotification) -> bool {
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            self.inner.on_push(d, p)
        }
    }

    #[tokio::test]
    async fn failed_climate_hand_off_does_not_use_up_the_day() {
        let flaky = Arc::new(FlakyNotifier::default());
        let relay = relay_with(
            RelayConfig::new([0x11; 32])
                .with_alert_notifier(flaky.clone())
                .with_clock(|| EVENING),
        )
        .await;
        let mut s = Settings::default();
        s.climate.enabled = true;
        s.climate.home = Some(Home {
            lat: 44.6476,
            lon: -63.5806,
        });
        s.unlocked_reminder_min = None;
        relay.put_settings(DEV, s).await.unwrap();
        relay.set_weather(DEV, halifax_weather(-12, 3)).await;

        flaky.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert!(flaky.inner.pushes().await.is_empty());

        // The sender works again: the next park the same day still gets its reminder, once.
        flaky.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(flaky.inner.pushes().await.len(), 1);
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(flaky.inner.pushes().await.len(), 1);
    }

    #[tokio::test]
    async fn climate_reminder_morning_park_says_tonight() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        // 2026-12-15 08:00 Halifax.
        let morning = EVENING - 12 * 3600;
        let relay = climate_setup_with_clock(notifier.clone(), test_clock(morning)).await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        let pushes = notifier.pushes().await;
        assert_eq!(pushes.len(), 1);
        assert_eq!(
            pushes[0].1.body,
            "Tonight\u{2019}s low is \u{2212}12 \u{00b0}C. Set the heat before you leave the car."
        );
    }

    #[tokio::test]
    async fn climate_reminder_evening_park_says_tomorrow() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup_with_clock(notifier.clone(), test_clock(EVENING)).await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        let pushes = notifier.pushes().await;
        assert_eq!(pushes.len(), 1);
        assert!(
            pushes[0].1.body.starts_with("Tomorrow\u{2019}s low is"),
            "{}",
            pushes[0].1.body
        );
    }

    #[tokio::test]
    async fn climate_reminder_fires_once_per_local_day() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let clock = test_clock(EVENING - 12 * 3600);
        let relay = climate_setup_with_clock(notifier.clone(), clock.clone()).await;

        // Morning park, then the evening park of the same Halifax day: one reminder.
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(notifier.pushes().await.len(), 1);
        set_clock(&clock, EVENING);
        relay
            .set_weather(DEV, halifax_weather_at(-12, 3, EVENING))
            .await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(
            notifier.pushes().await.len(),
            1,
            "second park on the same day"
        );

        // 23:30 local is already the next UTC day but still the same Halifax day.
        set_clock(&clock, EVENING + 3 * 3600 + 1800);
        relay
            .set_weather(DEV, halifax_weather_at(-12, 3, EVENING + 3 * 3600 + 1800))
            .await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(notifier.pushes().await.len(), 1);

        // The next local day reminds again.
        set_clock(&clock, EVENING + 24 * 3600);
        relay
            .set_weather(DEV, halifax_weather_at(-12, 3, EVENING + 24 * 3600))
            .await;
        park(&relay, Some(fix(HALIFAX, 5))).await;
        assert_eq!(notifier.pushes().await.len(), 2);
    }
}
