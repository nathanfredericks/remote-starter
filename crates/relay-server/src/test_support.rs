//! What the tests of several modules share: a relay with one car, and what the car sends.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use rstart_proto::{
    AlertEvent, CommandOutcome, FuelMethod, GpsFix, LocationReport, Packet, ParkSource,
    TelemetrySnapshot, TripRecord, UNKNOWN_FUEL_X2,
};

use crate::prices::parse_nserb;
use crate::settings::{Home, Settings};
use crate::weather::Weather;
use crate::{spawn_relay, RecordingAlertNotifier, RelayConfig, RelayHandle};

pub(crate) const NSERB_HTML: &str = include_str!("../tests/fixtures/nserb-sample.html");
pub(crate) const DEV: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

// Halifax (zone 1), Bridgewater (zone 2), Moncton (out of province).
pub(crate) const HALIFAX: (i32, i32) = (446_476_000, -635_806_000);
pub(crate) const BRIDGEWATER: (i32, i32) = (443_780_000, -645_190_000);
pub(crate) const MONCTON: (i32, i32) = (460_880_000, -647_780_000);

pub(crate) fn fix((lat_e7, lon_e7): (i32, i32), age_s: u16) -> GpsFix {
    GpsFix {
        lat_e7,
        lon_e7,
        accuracy_m: 5,
        age_s,
    }
}

pub(crate) fn temp_dir(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "relay-engine-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&p);
    p
}

pub(crate) async fn relay_with(cfg: RelayConfig) -> RelayHandle {
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay.register_device(DEV, [9u8; 32]).await;
    relay
}

pub(crate) async fn forecast(relay: &RelayHandle) -> Option<Weather> {
    relay.state.read().await.weather.get(&DEV).cloned()
}

pub(crate) fn cfg_with(notifier: Arc<RecordingAlertNotifier>) -> RelayConfig {
    RelayConfig::new([0x11; 32]).with_alert_notifier(notifier)
}

pub(crate) fn trip(id: u32, start_unix: u32, start: Option<GpsFix>, ml: u32) -> TripRecord {
    TripRecord {
        trip_id: id,
        start_unix,
        end_unix: start_unix + 600,
        duration_s: 600,
        start_fix: start,
        end_fix: None,
        odo_start_km: 100,
        odo_end_km: 108,
        distance_m: 8_000,
        distance_quality: rstart_proto::DistanceQuality::Legacy,
        fuel_used_ml: ml,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: 150,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 90,
    }
}

/// The car hands over a trip.
pub(crate) async fn drive(relay: &RelayHandle, trip: TripRecord) {
    relay.receive(DEV, Packet::TripPush(trip)).await;
}

/// The car says what it is like now, in the answer to a command. Telemetry would need a
/// number of its own each time.
pub(crate) async fn report(relay: &RelayHandle, snapshot: TelemetrySnapshot) {
    let result = Packet::CommandResult {
        req_id: 0,
        outcome: CommandOutcome::Confirmed,
        snapshot,
    };
    relay.receive(DEV, result).await;
}

/// The car sends a new alert, raised `age_s` seconds ago, with the state it reported last.
pub(crate) async fn raise(relay: &RelayHandle, age_s: u32, alert: AlertEvent) {
    let car = relay.shadow_state(DEV).await.unwrap();
    let packet = Packet::AlertPush {
        alert_seq: relay.log_alerts(DEV).await.len() as u32,
        boot_id: 0,
        age_s,
        alert,
        snapshot: car.latest_snapshot.unwrap_or_default(),
    };
    relay.receive(DEV, packet).await;
}

pub(crate) async fn load_prices(relay: &RelayHandle) {
    relay.ingest_prices(parse_nserb(NSERB_HTML).unwrap()).await;
}

/// 2026-12-15 20:00 in Halifax (AST) as Unix seconds.
pub(crate) const EVENING: i64 = 1_797_379_200;

pub(crate) fn halifax_weather_at(low: i16, high: i16, fetched_unix: i64) -> Weather {
    Weather {
        city: "Halifax".into(),
        city_lat: 44.65,
        city_lon: -63.57,
        target_lat_e7: 0,
        target_lon_e7: 0,
        low_c: Some(low),
        high_c: Some(high),
        issued: None,
        fetched_unix,
    }
}

/// A clock the test can move, as Unix seconds.
pub(crate) fn test_clock(start: i64) -> Arc<AtomicI64> {
    Arc::new(AtomicI64::new(start))
}

pub(crate) async fn climate_setup(notifier: Arc<RecordingAlertNotifier>) -> RelayHandle {
    climate_setup_with_clock(notifier, test_clock(EVENING)).await
}

pub(crate) async fn climate_setup_with_clock(
    notifier: Arc<RecordingAlertNotifier>,
    clock: Arc<AtomicI64>,
) -> RelayHandle {
    let start = clock.load(Ordering::SeqCst);
    let relay =
        relay_with(cfg_with(notifier).with_clock(move || clock.load(Ordering::SeqCst))).await;
    let mut s = Settings::default();
    s.climate.enabled = true;
    s.climate.home = Some(Home {
        lat: 44.6476,
        lon: -63.5806,
    });
    s.unlocked_reminder_min = None;
    relay.put_settings(DEV, s).await.unwrap();
    relay
        .set_weather(DEV, halifax_weather_at(-12, 3, start))
        .await;
    relay
}

pub(crate) fn parked(last_fix: Option<GpsFix>) -> AlertEvent {
    AlertEvent::Parked {
        source: ParkSource::GearPark,
        last_fix,
        fuel_pct_x2: UNKNOWN_FUEL_X2,
        odometer_km: 0,
    }
}

/// The car parks now.
pub(crate) async fn park(relay: &RelayHandle, last_fix: Option<GpsFix>) {
    raise(relay, 0, parked(last_fix)).await;
}

pub(crate) fn parked_fix_snapshot(f: (i32, i32), age_min: u32) -> TelemetrySnapshot {
    TelemetrySnapshot {
        location: LocationReport::ParkedFix {
            lat_e7: f.0,
            lon_e7: f.1,
            acc_m: 8,
            age_min,
        },
        ..Default::default()
    }
}

pub(crate) fn set_clock(clock: &AtomicI64, unix: i64) {
    clock.store(unix, Ordering::SeqCst);
}
