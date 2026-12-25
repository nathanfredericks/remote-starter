//! What the relay does some time after a packet, with its real times on a clock that only the
//! test moves.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{alert, pass, start, telemetry, Car, CAR};
use relay_server::api::spawn_http_api;
use relay_server::config::encode_hex;
use relay_server::glance_push::Surface;
use relay_server::settings::Settings;
use relay_server::{RecordingAlertNotifier, RelayConfig, RelayHandle};
use rstart_proto::{
    AlertEvent, GpsFix, LocationReport, LockState, Packet, ParkSource, TelemetrySnapshot,
    VehicleState,
};

const MINUTE: Duration = Duration::from_secs(60);
const HALIFAX: GpsFix = GpsFix {
    lat_e7: 446_476_000,
    lon_e7: -635_806_000,
    accuracy_m: 5,
    age_s: 0,
};

/// An unlocked car with its doors closed.
fn unlocked(vehicle_state: VehicleState) -> TelemetrySnapshot {
    TelemetrySnapshot {
        lock_state: LockState::Unlocked,
        vehicle_state,
        ..Default::default()
    }
}

fn parked(
    alert_seq: u32,
    age_s: u32,
    last_fix: Option<GpsFix>,
    snapshot: TelemetrySnapshot,
) -> Packet {
    let event = AlertEvent::Parked {
        source: ParkSource::GearPark,
        last_fix,
        fuel_pct_x2: 100,
        odometer_km: 1000,
    };
    alert(alert_seq, age_s, event, snapshot)
}

/// A relay with a car, what it sends, and a clock that only the test moves.
async fn start_paused() -> (RelayHandle, Car, Arc<RecordingAlertNotifier>) {
    let notifier = Arc::new(RecordingAlertNotifier::new());
    let cfg = RelayConfig::new([0x11; 32]).with_alert_notifier(notifier.clone());
    let (relay, car) = start(cfg).await;
    tokio::time::pause();
    (relay, car, notifier)
}

/// Sends `packet` and waits for its answer, on the paused clock.
async fn send_acked(car: &mut Car, packet: Packet) {
    car.send(&packet).await;
    let answer = car.next(Duration::from_secs(1)).await;
    assert!(
        matches!(
            answer,
            Some(Packet::AlertAck { .. } | Packet::BatchAck { .. })
        ),
        "{answer:?}"
    );
}

/// The car reports the park at the shift into Park, with the driver still in it.
#[tokio::test]
async fn the_unlocked_reminder_comes_once_five_minutes_after_the_key_off() {
    let (relay, mut car, notifier) = start_paused().await;
    let key_on = unlocked(VehicleState::DrivingHidden);
    send_acked(&mut car, parked(1, 0, None, key_on)).await;
    pass(20 * MINUTE).await;
    assert!(notifier.pushes().await.is_empty(), "the key is on");

    send_acked(&mut car, telemetry(1, unlocked(VehicleState::Parked))).await;
    pass(Duration::from_secs(298)).await;
    assert!(notifier.pushes().await.is_empty(), "too early");
    pass(Duration::from_secs(4)).await;
    let pushes = notifier.pushes().await;
    assert_eq!(pushes.len(), 1);
    let push = &pushes[0].1;
    assert_eq!(push.title, "Your car is unlocked");
    assert_eq!(push.category, Some("rstart.category.walkAwayUnlocked"));
    assert_eq!(push.kind, "walkAwayUnlocked", "as the phone's own reminder");

    pass(20 * MINUTE).await;
    assert_eq!(notifier.pushes().await.len(), 1);
    relay.shutdown().await;
}

#[tokio::test]
async fn the_unlocked_reminder_comes_after_the_minutes_that_the_owner_set() {
    let (relay, mut car, notifier) = start_paused().await;
    let reminders = async || notifier.pushes().await.len() as u32;
    let mut park_with = async |park, unlocked_reminder_min| {
        let settings = Settings {
            unlocked_reminder_min,
            ..Default::default()
        };
        relay.put_settings(CAR, settings).await.unwrap();
        let snapshot = unlocked(VehicleState::Parked);
        send_acked(&mut car, parked(park, 0, None, snapshot)).await;
    };
    for (park, minutes) in [(1, 3), (2, 10)] {
        park_with(park, Some(minutes)).await;
        pass(u32::from(minutes) * MINUTE - Duration::from_secs(2)).await;
        assert_eq!(reminders().await, park - 1, "before {minutes} min");
        pass(Duration::from_secs(4)).await;
        assert_eq!(reminders().await, park, "after {minutes} min");
    }
    park_with(3, None).await;
    pass(20 * MINUTE).await;
    assert_eq!(reminders().await, 2, "switched off");
    relay.shutdown().await;
}

#[tokio::test]
async fn replayed_parked_alert_starts_no_reminders_but_keeps_position() {
    let (relay, mut car, notifier) = start_paused().await;
    let snapshot = unlocked(VehicleState::Parked);
    let at_halifax = TelemetrySnapshot {
        location: LocationReport::ParkedFix {
            lat_e7: HALIFAX.lat_e7,
            lon_e7: HALIFAX.lon_e7,
            acc_m: HALIFAX.accuracy_m,
            age_min: 0,
        },
        ..snapshot
    };

    // Unknown age and 11 minutes old: replays. Not pushed, no park starts and no walk-away
    // timer fires although the snapshot is parked, unlocked and closed.
    send_acked(&mut car, parked(1, u32::MAX, None, snapshot)).await;
    send_acked(&mut car, parked(2, 11 * 60, Some(HALIFAX), snapshot)).await;
    pass(15 * MINUTE).await;
    assert!(notifier.snapshot().await.is_empty());
    assert!(notifier.pushes().await.is_empty());

    // The replayed park's position still counts: today's price is the one of its zone.
    let page = include_str!("fixtures/nserb-sample.html");
    let prices = relay_server::prices::parse_nserb(page).unwrap();
    relay.ingest_prices(prices).await;
    // The request needs a clock that runs.
    tokio::time::resume();
    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        "token".into(),
    )
    .await
    .unwrap();
    let inventory: serde_json::Value = reqwest::Client::new()
        .get(format!(
            "http://{}/v1/devices/{}/fuel-inventory",
            http.local_addr(),
            encode_hex(&CAR)
        ))
        .bearer_auth("token")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(inventory["current_price_tenths_cent_per_l"], 1624);
    http.shutdown();
    tokio::time::pause();

    // The app hears of a position only when it is the one of a park.
    send_acked(&mut car, telemetry(1, at_halifax)).await;
    assert!(notifier.park_refreshes().await.is_empty());

    // A recent park (within 10 minutes) is pushed and runs the usual park handling.
    send_acked(&mut car, parked(3, 60, None, snapshot)).await;
    send_acked(&mut car, telemetry(2, at_halifax)).await;
    assert_eq!(notifier.park_refreshes().await, [CAR]);
    let parks = notifier.snapshot().await;
    assert_eq!(
        parks
            .iter()
            .filter(|(_, a, _)| matches!(a, AlertEvent::Parked { .. }))
            .count(),
        1
    );
    pass(6 * MINUTE).await;
    let pushes = notifier.pushes().await;
    assert!(
        pushes
            .iter()
            .any(|(_, p)| p.title == "Your car is unlocked"),
        "walk-away push after a live park: {pushes:?}"
    );
    relay.shutdown().await;
}

/// A stop in Park with the key on, then a park without signal that is reported an hour late.
#[tokio::test]
async fn replayed_parked_alert_ends_the_unlocked_reminder_of_the_park_before_it() {
    let (relay, mut car, notifier) = start_paused().await;
    let key_on = unlocked(VehicleState::DrivingHidden);
    send_acked(&mut car, parked(1, 0, None, key_on)).await;

    let snapshot = unlocked(VehicleState::Parked);
    send_acked(&mut car, parked(2, 3600, None, snapshot)).await;
    send_acked(&mut car, telemetry(1, snapshot)).await;

    pass(15 * MINUTE).await;
    let held = relay.shadow_state(CAR).await.unwrap().latest_snapshot;
    assert_eq!(held, Some(snapshot), "parked and unlocked");
    assert!(notifier.pushes().await.is_empty());
    relay.shutdown().await;
}

#[tokio::test]
async fn reloads_are_spaced_and_the_last_change_still_arrives() {
    let (relay, mut car, notifier) = start_paused().await;
    let running = unlocked(VehicleState::RemoteRunning { remaining_s: 900 });
    let parked = unlocked(VehicleState::Parked);

    send_acked(&mut car, telemetry(1, parked)).await;
    assert!(notifier.reloads().await.is_empty(), "first snapshot");
    send_acked(&mut car, telemetry(2, running)).await;
    let both = [(CAR, Surface::Widgets), (CAR, Surface::Controls)];
    assert_eq!(notifier.reloads().await, both);

    send_acked(&mut car, telemetry(3, parked)).await;
    pass(Duration::from_secs(58)).await;
    assert_eq!(notifier.reloads().await.len(), 2, "within the minute");
    pass(Duration::from_secs(4)).await;
    assert_eq!(notifier.reloads().await, both.repeat(2));

    pass(5 * MINUTE).await;
    assert_eq!(notifier.reloads().await.len(), 4);
    relay.shutdown().await;
}
