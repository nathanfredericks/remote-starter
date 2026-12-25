use crate::refuels::ManualRequest;
use crate::{spawn_relay, RelayConfig, RelayHandle};
use rstart_proto::{
    AlertEvent, GpsFix, Packet, ParkSource, TelemetrySnapshot, TripRecord, UNKNOWN_FUEL_X2,
};
use std::{fs, path::Path};

const D: [u8; 8] = [1; 8];
const TIME: i64 = 1700000000;

async fn open(dir: &Path) -> RelayHandle {
    let cfg = RelayConfig::new([11; 32])
        .with_clock(|| TIME)
        .with_data_dir(dir);
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay.register_device(D, [2; 32]).await;
    relay
}

fn dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "purchase-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

const FILL_UP: AlertEvent = AlertEvent::RefuelDetected {
    pct_before_x2: 40,
    pct_after_x2: 80,
    location: None,
};

fn parked(last_fix: Option<GpsFix>) -> AlertEvent {
    AlertEvent::Parked {
        source: ParkSource::GearPark,
        last_fix,
        fuel_pct_x2: UNKNOWN_FUEL_X2,
        odometer_km: 0,
    }
}

/// An alert that the car raised `age_s` seconds ago.
fn raised(age_s: u32, alert: AlertEvent) -> Packet {
    Packet::AlertPush {
        alert_seq: 42,
        boot_id: 0,
        age_s,
        alert,
        snapshot: TelemetrySnapshot::default(),
    }
}

fn request(id: u8, ml: u32) -> ManualRequest {
    ManualRequest {
        detected_unix: TIME,
        actual_litres_ml: Some(ml),
        actual_total_millicents: Some(2_000_000),
        request_id: format!("671fb0dd-477d-4459-b0f2-{id:012}"),
    }
}

#[tokio::test]
async fn purchase_write_retry_and_alert_retry_across_restart() {
    let path = dir("retry");
    let relay = open(&path).await;
    let mut events = relay.subscribe_events();
    let purchases = path.join("refuels.jsonl");
    let alerts = path.join("log_alerts.jsonl");
    fs::create_dir(&purchases).unwrap();
    relay.receive(D, raised(0, FILL_UP)).await;
    assert!(events.try_recv().is_err());
    assert!(relay.refuel_views(D).await.0.is_empty());
    assert!(relay.log_alerts(D).await.is_empty());
    assert!(!alerts.exists());
    fs::remove_dir(&purchases).unwrap();
    fs::create_dir(&alerts).unwrap();
    relay.receive(D, raised(0, FILL_UP)).await;
    assert!(relay.log_alerts(D).await.is_empty());
    assert_eq!(relay.refuel_views(D).await.0[0].entry.refuel_id, 1);
    fs::remove_dir(&alerts).unwrap();
    let restarted = open(&path).await;
    for age in [7200, 7201] {
        restarted.receive(D, raised(age, FILL_UP)).await;
    }
    assert_eq!(restarted.log_alerts(D).await[0].alert_seq, 42);
    assert_eq!(fs::read_to_string(purchases).unwrap().lines().count(), 1);
    assert_eq!(fs::read_to_string(alerts).unwrap().lines().count(), 1);
    assert_eq!(open(&path).await.refuel_views(D).await.0.len(), 1);
    fs::remove_dir_all(path).unwrap();
}

/// The car starts its alerts at a random number after its storage is erased.
#[tokio::test]
async fn new_alerts_under_a_used_number_are_stored_and_repeats_are_not() {
    let path = dir("alert-numbers");
    let push = |alert, vbat_mv| Packet::AlertPush {
        alert_seq: 42,
        boot_id: 0,
        age_s: 0,
        alert,
        snapshot: TelemetrySnapshot {
            vbat_mv,
            ..Default::default()
        },
    };
    let fill_up = |pct_after_x2| AlertEvent::RefuelDetected {
        pct_before_x2: 40,
        pct_after_x2,
        location: None,
    };
    let sent = [
        push(fill_up(80), 12_600),
        push(fill_up(120), 12_600),
        push(AlertEvent::RemoteStartExpired, 12_600),
        push(AlertEvent::RemoteStartExpired, 12_500),
    ];
    for _restart in 0..2 {
        let relay = open(&path).await;
        for packet in sent.iter().flat_map(|p| [p, p]) {
            relay.receive(D, *packet).await;
        }
        assert_eq!(relay.refuel_views(D).await.0.len(), 2);
        assert_eq!(relay.log_alerts(D).await.len(), sent.len());
    }
    fs::remove_dir_all(path).unwrap();
}

/// Without a fix at the pump, the last one the relay holds is from an earlier park.
#[tokio::test]
async fn a_purchase_entered_by_hand_is_not_placed_at_an_earlier_park() {
    let path = dir("place");
    let relay = open(&path).await;
    let halifax = GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s: 0,
    };
    relay.receive(D, raised(3600, parked(Some(halifax)))).await;
    let to_the_pump = TripRecord {
        trip_id: 1,
        start_unix: (TIME - 1200) as u32,
        end_unix: (TIME - 300) as u32,
        duration_s: 900,
        start_fix: Some(halifax),
        end_fix: None,
        odo_start_km: 100,
        odo_end_km: 110,
        distance_m: 10_000,
        distance_quality: rstart_proto::DistanceQuality::Odometer,
        fuel_used_ml: 800,
        fuel_method: rstart_proto::FuelMethod::Maf,
        fuel_start_pct_x2: 60,
        fuel_end_pct_x2: 40,
        max_speed_kmh: 90,
    };
    relay.receive(D, Packet::TripPush(to_the_pump)).await;
    assert_eq!(relay.trips(D).await.len(), 1);

    let bought = request(1, 10300);
    let view = relay.add_refuel(D, bought).await.unwrap();
    assert_eq!((view.entry.location, view.entry.cost.zone), (None, None));
    fs::remove_dir_all(path).unwrap();
}

/// The car parks at the pump, and the drive there has not arrived when the purchase is entered.
#[tokio::test]
async fn a_purchase_entered_before_its_drive_arrives_is_not_placed_at_the_drive_before() {
    let path = dir("early");
    let relay = open(&path).await;
    let home = GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s: 0,
    };
    let yesterday = TripRecord {
        trip_id: 1,
        start_unix: (TIME - 87_300) as u32,
        end_unix: (TIME - 86_400) as u32,
        duration_s: 900,
        start_fix: None,
        end_fix: Some(home),
        odo_start_km: 90,
        odo_end_km: 100,
        distance_m: 10_000,
        distance_quality: rstart_proto::DistanceQuality::Odometer,
        fuel_used_ml: 800,
        fuel_method: rstart_proto::FuelMethod::Maf,
        fuel_start_pct_x2: 80,
        fuel_end_pct_x2: 60,
        max_speed_kmh: 90,
    };
    relay.receive(D, Packet::TripPush(yesterday)).await;
    let place = |view: crate::records::RefuelView| view.entry.location.map(|f| f.lat_e7);

    let before = relay.add_refuel(D, request(1, 10300)).await;
    assert_eq!(
        place(before.unwrap()),
        Some(home.lat_e7),
        "still parked at home"
    );

    relay.receive(D, raised(60, parked(None))).await;
    let after = relay.add_refuel(D, request(2, 20300)).await;
    assert_eq!(place(after.unwrap()), None);
    fs::remove_dir_all(path).unwrap();
}
