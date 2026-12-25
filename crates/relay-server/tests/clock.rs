//! All times in the relay come from one clock.

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::{alert, data_dir, start, telemetry, CAR};
use relay_server::prices::parse_nserb;
use relay_server::settings::Settings;
use relay_server::RelayConfig;
use rstart_proto::{
    AlertEvent, CommandOutcome, DistanceQuality, FuelMethod, LogBody, LogChunk, LogEvent,
    LogRecord, Packet, TelemetrySnapshot, TripRecord, UNKNOWN_FUEL_X2,
};
use serde_json::Value;

const WAIT: Duration = Duration::from_secs(10);
const NOW: i64 = 1_700_000_000;

/// The system clock can be corrected while the relay runs.
#[tokio::test]
async fn a_result_counts_after_the_clock_went_back() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let relay_clock = clock.clone();
    let cfg = RelayConfig::new([0x11; 32]).with_clock(move || relay_clock.load(Ordering::SeqCst));
    let (relay, mut car) = start(cfg).await;
    let at = |vbat_mv| TelemetrySnapshot {
        vbat_mv,
        ..Default::default()
    };
    let result = Packet::CommandResult {
        req_id: 1,
        outcome: CommandOutcome::Confirmed,
        snapshot: at(12_200),
    };
    let next_alert = alert(1, 0, AlertEvent::RemoteStartExpired, at(12_300));
    let mut held_after = async |packet| {
        car.send(&packet).await;
        // A result gets no answer, so ask for one.
        car.send(&Packet::DistanceProbe).await;
        while car.recv(WAIT).await.expect("no answer") != Packet::DistanceSupported {}
        relay.shadow_state(CAR).await.unwrap().latest_snapshot
    };

    assert_eq!(held_after(telemetry(1, at(12_100))).await, Some(at(12_100)));
    clock.store(NOW - 3600, Ordering::SeqCst);
    assert_eq!(held_after(result).await, Some(at(12_200)));
    assert_eq!(held_after(next_alert).await, Some(at(12_300)));
    relay.shutdown().await;
}

#[tokio::test]
async fn every_row_says_when_it_was_written_by_the_same_clock() {
    let dir = data_dir("clock");
    let cfg = RelayConfig::new([0x11; 32])
        .with_data_dir(&dir)
        .with_clock(|| NOW);
    let (relay, mut car) = start(cfg).await;
    let fill_up = AlertEvent::RefuelDetected {
        pct_before_x2: 40,
        pct_after_x2: 160,
        location: None,
    };
    let trip = TripRecord {
        trip_id: 1,
        start_unix: 0,
        end_unix: 0,
        duration_s: 600,
        start_fix: None,
        end_fix: None,
        odo_start_km: 100,
        odo_end_km: 108,
        distance_m: 8_000,
        distance_quality: DistanceQuality::Odometer,
        fuel_used_ml: 500,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: UNKNOWN_FUEL_X2,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 90,
    };
    let mut chunk = LogChunk::new(1, 100, 0);
    let record = LogRecord {
        seq: 1,
        boot_id: 1,
        mono_s: 100,
        body: LogBody::Event(LogEvent::IgnitionOn),
    };
    chunk.push(&record).unwrap();

    for packet in [
        alert(1, 0, fill_up, TelemetrySnapshot::default()),
        Packet::TripPush(trip),
        Packet::LogPush(chunk),
    ] {
        car.send(&packet).await;
        car.recv(WAIT).await.expect("no answer");
    }
    let prices = include_str!("fixtures/nserb-sample.html");
    relay.ingest_prices(parse_nserb(prices).unwrap()).await;
    relay.put_settings(CAR, Settings::default()).await.unwrap();
    relay.log_oil_change(CAR, 1_000, None).await.unwrap();
    let litres = Some(Some(20_000));
    relay.edit_refuel(CAR, 1, litres, None).await.unwrap();

    for (file, field) in [
        ("refuels", "detected_unix"),
        ("log_alerts", "received_unix"),
        ("trips", "received_unix"),
        ("log_records", "unix"),
        ("log_cursors", "updated_unix"),
        ("prices", "fetched_unix"),
        ("settings", "updated_unix"),
        ("maintenance", "updated_unix"),
        ("refuel_edits", "edited_unix"),
    ] {
        let rows = std::fs::read_to_string(dir.join(format!("{file}.jsonl"))).unwrap();
        let row: Value = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
        assert_eq!(row[field], NOW, "{file}");
    }
    relay.shutdown().await;
    std::fs::remove_dir_all(dir).unwrap();
}
