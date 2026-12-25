//! The car deletes what the relay has answered for, so the answer waits until it is on disk.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{alert, data_dir, start, Car, CAR};
use relay_server::{RecordingAlertNotifier, RelayConfig, RelayEvent};
use rstart_proto::{
    AlertEvent, DistanceQuality, FaultCode, FuelMethod, GpsFix, IdleOutcome, IdleRecord,
    LocationReport, LogAck, LogBody, LogChunk, LogEvent, LogRecord, LogStream, Packet, ParkSource,
    TelemetrySnapshot, TripRecord, VehicleState, UNKNOWN_FUEL_X2,
};

const FILL_UP: AlertEvent = AlertEvent::RefuelDetected {
    pct_before_x2: 40,
    pct_after_x2: 160,
    location: None,
};

/// Something the car hands over, and the files that get a row for it.
struct Handover {
    packet: Packet,
    answer: Packet,
    files: &'static [&'static str],
}

fn handovers() -> [Handover; 5] {
    let snapshot = TelemetrySnapshot::default();
    let trip = TripRecord {
        trip_id: 7,
        start_unix: 1_700_000_000,
        end_unix: 1_700_000_600,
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
    let run = IdleRecord {
        session_id: 7,
        start_unix: 1_700_000_000,
        duration_ms: 600_000,
        fuel_used_ml: Some(200),
        coverage_pct: 100,
        fuel_start_pct_x2: None,
        start_fix: None,
        outcome: IdleOutcome::Stopped,
    };
    let mut chunk = LogChunk::new(1, 100, 0);
    let anchor = LogEvent::Anchor {
        utc_unix: 1_700_000_000,
    };
    chunk
        .push(&LogRecord {
            seq: 1,
            boot_id: 1,
            mono_s: 10,
            body: LogBody::Event(anchor),
        })
        .unwrap();
    [
        Handover {
            packet: alert(7, 0, AlertEvent::RemoteStartExpired, snapshot),
            answer: Packet::AlertAck { alert_seq: 7 },
            files: &["log_alerts"],
        },
        Handover {
            packet: alert(7, 0, FILL_UP, snapshot),
            answer: Packet::AlertAck { alert_seq: 7 },
            files: &["refuels", "log_alerts"],
        },
        Handover {
            packet: Packet::TripPush(trip),
            answer: Packet::TripAck { trip_id: 7 },
            files: &["trips"],
        },
        Handover {
            packet: Packet::IdlePush(run),
            answer: Packet::IdleAck { session_id: 7 },
            files: &["idle"],
        },
        Handover {
            packet: Packet::LogPush(chunk),
            answer: Packet::LogAck(LogAck {
                stream: LogStream::Records,
                acked_through_seq: 1,
                gap_hint: false,
            }),
            files: &["log_records", "log_anchors", "log_cursors"],
        },
    ]
}

/// Sends `packet` and returns the relay's next one.
async fn answer_to(car: &mut Car, packet: &Packet) -> Option<Packet> {
    car.send(packet).await;
    car.recv(Duration::from_secs(10)).await
}

/// Sends `packet`, which must get no answer: the next packet from the relay is the one to a
/// question asked after it.
async fn assert_unanswered(car: &mut Car, packet: &Packet) {
    car.send(packet).await;
    let next = answer_to(car, &Packet::DistanceProbe).await;
    assert_eq!(next, Some(Packet::DistanceSupported), "{packet:?}");
}

/// Makes every append to `file` fail: a directory is in its place.
fn block(file: &Path) {
    std::fs::create_dir(file).unwrap();
}

fn unblock(file: &Path) {
    std::fs::remove_dir(file).unwrap();
}

#[tokio::test]
async fn what_the_car_hands_over_is_answered_once_it_is_stored_and_stored_once() {
    for Handover {
        packet,
        answer,
        files,
    } in handovers()
    {
        for blocked in files {
            let dir = data_dir("handover");
            let path = |file: &str| dir.join(format!("{file}.jsonl"));
            let cfg = || RelayConfig::new([0x11; 32]).with_data_dir(&dir);
            let (relay, mut car) = start(cfg()).await;
            block(&path(blocked));
            assert_unanswered(&mut car, &packet).await;
            unblock(&path(blocked));
            for copy in 0..2 {
                let got = answer_to(&mut car, &packet).await;
                assert_eq!(got, Some(answer), "{blocked}, copy {copy}");
            }
            relay.shutdown().await;

            let (relay, mut car) = start(cfg()).await;
            let got = answer_to(&mut car, &packet).await;
            assert_eq!(got, Some(answer), "{blocked}, after a restart");
            for file in files {
                let rows = std::fs::read_to_string(path(file)).unwrap();
                assert_eq!(rows.lines().count(), 1, "{blocked}: {file}: {rows}");
            }
            relay.shutdown().await;
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

/// A module that resets forgets its run and never sends the last record of it.
#[tokio::test]
async fn a_run_that_went_silent_is_stored_whatever_the_car_hands_over_next() {
    for Handover { packet, .. } in handovers() {
        let dir = data_dir("silent-run");
        let cfg = RelayConfig::new([0x11; 32]).with_data_dir(&dir);
        let (relay, _car) = start(cfg).await;
        let running = IdleRecord {
            session_id: 8,
            start_unix: 1_700_001_000,
            duration_ms: 60_000,
            fuel_used_ml: Some(20),
            coverage_pct: 100,
            fuel_start_pct_x2: None,
            start_fix: None,
            outcome: IdleOutcome::Running,
        };
        relay.receive(CAR, Packet::IdlePush(running)).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(90)).await;
        tokio::time::resume();
        relay.receive(CAR, packet).await;
        let runs = std::fs::read_to_string(dir.join("idle.jsonl")).unwrap_or_default();
        assert_eq!(runs.matches("aborted").count(), 1, "{packet:?}: {runs}");
        relay.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The purchase is stored and announced before its alert is.
#[tokio::test]
async fn a_fill_up_whose_alert_could_not_be_stored_is_announced_once() {
    let dir = data_dir("fill-up");
    let notifier = Arc::new(RecordingAlertNotifier::new());
    let cfg = RelayConfig::new([0x11; 32])
        .with_data_dir(&dir)
        .with_alert_notifier(notifier.clone());
    let (relay, mut car) = start(cfg).await;
    let mut events = relay.subscribe_events();
    let fill_up = alert(1, 0, FILL_UP, TelemetrySnapshot::default());
    let alerts = dir.join("log_alerts.jsonl");
    block(&alerts);
    assert_unanswered(&mut car, &fill_up).await;
    assert_eq!(notifier.pushes().await.len(), 1);
    let event = events.try_recv().unwrap();
    assert!(
        matches!(event, RelayEvent::RefuelDetected { .. }),
        "{event:?}"
    );

    unblock(&alerts);
    let answer = answer_to(&mut car, &fill_up).await;
    assert_eq!(answer, Some(Packet::AlertAck { alert_seq: 1 }));
    assert_eq!(notifier.pushes().await.len(), 1);
    let event = events.try_recv().unwrap();
    assert!(matches!(event, RelayEvent::Alert { .. }), "{event:?}");
    assert!(events.try_recv().is_err());
    assert_eq!(relay.refuel_views(CAR).await.0.len(), 1);
    relay.shutdown().await;
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn every_kind_of_alert_is_stored_whole() {
    let fix = GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s: 60,
    };
    let kinds = [
        AlertEvent::Fault(FaultCode::MidRunStall),
        AlertEvent::LowBatteryWarning { vbat_mv: 11_900 },
        AlertEvent::RemoteStartExpired,
        AlertEvent::OtaCompleted {
            firmware_version: 7,
        },
        AlertEvent::WarmupReady { coolant_c: 60 },
        AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: Some(fix),
            fuel_pct_x2: 100,
            odometer_km: 123_456,
        },
        AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 160,
            location: Some(fix),
        },
    ];
    // The variants that take the most bytes.
    let snapshot = TelemetrySnapshot {
        vehicle_state: VehicleState::RemoteRunning { remaining_s: 900 },
        location: LocationReport::ParkedFix {
            lat_e7: fix.lat_e7,
            lon_e7: fix.lon_e7,
            acc_m: fix.accuracy_m,
            age_min: 1,
        },
        ..Default::default()
    };
    let (relay, mut car) = start(RelayConfig::new([0x11; 32])).await;
    for (alert_seq, kind) in (1..).zip(kinds) {
        // A new kind that stops here belongs in the list above.
        match kind {
            AlertEvent::Fault(_)
            | AlertEvent::LowBatteryWarning { .. }
            | AlertEvent::RemoteStartExpired
            | AlertEvent::OtaCompleted { .. }
            | AlertEvent::WarmupReady { .. }
            | AlertEvent::Parked { .. }
            | AlertEvent::RefuelDetected { .. } => {}
        }
        let answer = answer_to(&mut car, &alert(alert_seq, 0, kind, snapshot)).await;
        assert_eq!(answer, Some(Packet::AlertAck { alert_seq }));
        let stored = relay.log_alerts(CAR).await.pop().unwrap();
        assert_eq!(stored.decode(), Some((kind, snapshot)));
    }
    relay.shutdown().await;
}
