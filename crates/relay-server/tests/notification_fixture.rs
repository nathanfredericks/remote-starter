//! Car-alert pushes say, group and identify themselves exactly like the app's local
//! notifications. `tests/fixtures/alert_notifications.json` holds the app's notification for
//! every alert kind; RemoteStarterKit's `AlertNotificationFixtureTests` checks the app against the same
//! file.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use p256::ecdsa::SigningKey as P256SigningKey;
use p256::pkcs8::EncodePrivateKey;
use relay_server::apns::ApnsNotifier;
use relay_server::climate::{climate_decision, ClimateDecision, ParkPosition};
use relay_server::config::ApnsConfig;
use relay_server::local_time::LocalTime;
use relay_server::notification_copy::{
    alert_copy, notification_id, refuel_body, thread_id, NotificationLevel, LOCK_UNKNOWN_BODY,
    LOCK_UNKNOWN_TITLE, REFUEL_TITLE, WALK_AWAY_BODY, WALK_AWAY_TITLE,
};
use relay_server::prices::cost_millicents;
use relay_server::settings::{Home, Settings};
use relay_server::weather::Weather;
use relay_server::{PushNotification, CATEGORY_WALK_AWAY_UNLOCKED};
use rstart_proto::{
    AlertEvent, FaultCode, ParkSource, TelemetrySnapshot, ValidityFlags, ValidityFlags2,
    VehicleState, UNKNOWN_FUEL_PCT_X2,
};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

/// 1970-01-12 18:46 in Halifax, within the test forecast's age limit (the wording is "Tomorrow"
/// from mid-afternoon on).
const EVENING: i64 = 1_032_400;
const DEVICE: [u8; 8] = [0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, 0x18];

fn fixture() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/alert_notifications.json"
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn fault_named(name: &str) -> FaultCode {
    (0..=u8::MAX)
        .filter_map(|n| FaultCode::from_u8(n).ok())
        .find(|c| relay_server::api::FaultCodeName::from(*c).as_str() == name)
        .unwrap_or_else(|| panic!("unknown fault {name}"))
}

fn num<T: TryFrom<i64>>(v: &Value, key: &str) -> T {
    T::try_from(v[key].as_i64().unwrap()).ok().unwrap()
}

/// The fixture's alert (the WebSocket `alert` object's shape) as an [`AlertEvent`].
fn alert(v: &Value) -> AlertEvent {
    match v["kind"].as_str().unwrap() {
        "fault" => AlertEvent::Fault(fault_named(v["fault"].as_str().unwrap())),
        "low_battery_warning" => AlertEvent::LowBatteryWarning {
            vbat_mv: num(v, "vbat_mv"),
        },
        "remote_start_expired" => AlertEvent::RemoteStartExpired,
        "ota_completed" => AlertEvent::OtaCompleted {
            firmware_version: num(v, "firmware_version"),
        },
        "warmup_ready" => AlertEvent::WarmupReady {
            coolant_c: num(v, "coolant_c"),
        },
        "parked" => AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: None,
            fuel_pct_x2: 100,
            odometer_km: 0,
        },
        "refuel_detected" => AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 190,
            location: None,
        },
        other => panic!("unknown alert kind {other}"),
    }
}

fn snapshot(v: &Value) -> TelemetrySnapshot {
    let vehicle_state = match v["state"].as_str().unwrap() {
        "parked" => VehicleState::Parked,
        "low_battery_lockout" => VehicleState::LowBatteryLockout,
        "hibernating" => VehicleState::Hibernating,
        "fault_cooldown" => VehicleState::FaultCooldown { remaining_s: 60 },
        other => panic!("unknown state {other}"),
    };
    let mut flags = 0;
    if v["start_lockout"].as_bool().unwrap() {
        flags |= ValidityFlags::START_LOCKOUT;
    }
    let mut fuel_pct_x2 = UNKNOWN_FUEL_PCT_X2;
    if !v["fuel_pct_x2"].is_null() {
        flags |= ValidityFlags::FUEL_VALID;
        fuel_pct_x2 = num(v, "fuel_pct_x2");
    }
    let flags2 = if v["needs_repair"].as_bool().unwrap_or(false) {
        ValidityFlags2::FAULT_LATCHED
    } else {
        0
    };
    TelemetrySnapshot {
        vbat_mv: 12_400,
        vehicle_state,
        flags,
        fuel_pct_x2,
        flags2,
        ..Default::default()
    }
}

/// The app's level name (`timeSensitive`) as the APNs value (`time-sensitive`).
fn aps_level(app_level: &str) -> &'static str {
    match app_level {
        "passive" => "passive",
        "active" => "active",
        "timeSensitive" => "time-sensitive",
        other => panic!("unknown level {other}"),
    }
}

#[test]
fn alert_copy_matches_the_apps_notifications() {
    let f = fixture();
    assert_eq!(f["device_id"], "a1b2c3d4e5f60718");
    assert_eq!(thread_id(DEVICE), f["thread"].as_str().unwrap());
    for case in f["alerts"].as_array().unwrap() {
        let copy = alert_copy(alert(&case["alert"]), &snapshot(&case["snapshot"]))
            .unwrap_or_else(|| panic!("not notified: {case}"));
        assert_eq!(copy.title, case["title"].as_str().unwrap(), "{case}");
        assert_eq!(copy.body, case["body"].as_str().unwrap(), "{case}");
        assert_eq!(
            copy.level.as_str(),
            aps_level(case["level"].as_str().unwrap()),
            "{case}"
        );
        assert_eq!(copy.category, case["category"].as_str().unwrap(), "{case}");
        assert_eq!(
            notification_id(DEVICE, &copy.kind),
            case["identifier"].as_str().unwrap(),
            "{case}"
        );
    }
    for case in f["not_notified"].as_array().unwrap() {
        assert_eq!(
            alert_copy(alert(case), &TelemetrySnapshot::default()),
            None,
            "{case}"
        );
    }
}

#[test]
fn the_fixture_covers_every_fault() {
    let f = fixture();
    let named: Vec<&str> = f["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["alert"]["fault"].as_str())
        .collect();
    for code in (0..=u8::MAX).filter_map(|n| FaultCode::from_u8(n).ok()) {
        let name = relay_server::api::FaultCodeName::from(code).as_str();
        assert!(named.contains(&name), "{name} missing from the fixture");
    }
}

/// Every alert kind the relay can send (the `kind` values of `AlertEventDto`) has a fixture case:
/// notified kinds in `alerts`, the rest in `not_notified`. A new alert kind fails here until the
/// app's notification for it is added to the fixture.
#[test]
fn the_fixture_covers_every_alert_kind() {
    let f = fixture();
    let doc = relay_server::api::openapi::document();
    let mapping = doc["components"]["schemas"]["AlertEventDto"]["discriminator"]["mapping"]
        .as_object()
        .expect("AlertEventDto discriminator");
    assert!(mapping.len() >= 7, "{mapping:?}");
    let mut covered: Vec<&str> = f["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["alert"]["kind"].as_str().unwrap())
        .collect();
    covered.extend(
        f["not_notified"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["kind"].as_str().unwrap()),
    );
    for kind in mapping.keys() {
        assert!(
            covered.contains(&kind.as_str()),
            "alert kind {kind} missing from the fixture"
        );
    }
    let faults = doc["components"]["schemas"]["FaultCodeName"]["enum"]
        .as_array()
        .expect("FaultCodeName enum");
    let named: Vec<&str> = f["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["alert"]["fault"].as_str())
        .collect();
    for name in faults {
        assert!(
            named.contains(&name.as_str().unwrap()),
            "fault {name} missing from the fixture"
        );
    }
}

/// The relay's own pushes: titles are the app's, bodies the app's unless the fixture gives a
/// `relay_body` (wording the app's sentence would be untrue for).
#[test]
fn relay_composed_copy_matches_the_fixture() {
    let f = fixture();
    let n = &f["app_notifications"];

    let walk = &n["walk_away_unlocked"];
    assert_eq!(WALK_AWAY_TITLE, walk["title"].as_str().unwrap());
    assert_eq!(WALK_AWAY_BODY, walk["relay_body"].as_str().unwrap());
    let unknown = &n["lock_unknown"];
    assert_eq!(LOCK_UNKNOWN_TITLE, unknown["title"].as_str().unwrap());
    assert_eq!(LOCK_UNKNOWN_BODY, unknown["relay_body"].as_str().unwrap());

    let mut settings = Settings::default();
    settings.climate.enabled = true;
    settings.climate.notify_mild_days = true;
    settings.climate.home = Some(Home {
        lat: 44.6476,
        lon: -63.5806,
    });
    let at_home = ParkPosition {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
    };
    for case in n["climate_reminder"]["cases"].as_array().unwrap() {
        let weather = Weather {
            city: "Halifax".into(),
            city_lat: 44.6476,
            city_lon: -63.5806,
            target_lat_e7: 0,
            target_lon_e7: 0,
            low_c: Some(num(case, "low_c")),
            high_c: Some(num(case, "high_c")),
            issued: None,
            fetched_unix: 1_000_000,
        };
        let ClimateDecision::Notify {
            title, body, need, ..
        } = climate_decision(
            &settings,
            at_home,
            Some(&weather),
            EVENING,
            LocalTime::default(),
        )
        else {
            panic!("no reminder for {case}");
        };
        assert_eq!(need, case["need"].as_str().unwrap(), "{case}");
        assert_eq!(title, case["title"].as_str().unwrap(), "{case}");
        assert_eq!(body, case["relay_body"].as_str().unwrap(), "{case}");
    }

    let refuel = &n["refuel_detected"];
    assert_eq!(REFUEL_TITLE, refuel["title"].as_str().unwrap());
    for case in refuel["cases"].as_array().unwrap() {
        let ml: u32 = num(case, "litres_ml");
        let cost = case["price_tenths_cent_per_l"]
            .as_u64()
            .map(|tenths| cost_millicents(u64::from(ml), u32::try_from(tenths).unwrap()));
        assert_eq!(
            refuel_body(ml, cost),
            case["body"].as_str().unwrap(),
            "{case}"
        );
    }
}

#[derive(Clone, Debug)]
struct Captured {
    collapse_id: String,
    priority: String,
    body: Value,
}

async fn mock_apns() -> (
    ApnsNotifier,
    Arc<Mutex<Vec<Captured>>>,
    tokio::task::JoinHandle<()>,
) {
    let captured = Arc::new(Mutex::new(Vec::<Captured>::new()));
    let app = Router::new()
        .route(
            "/3/device/{token}",
            post(
                |State(store): State<Arc<Mutex<Vec<Captured>>>>,
                 Path(_token): Path<String>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let hdr = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string()
                    };
                    store.lock().await.push(Captured {
                        collapse_id: hdr("apns-collapse-id"),
                        priority: hdr("apns-priority"),
                        body,
                    });
                    StatusCode::OK
                },
            ),
        )
        .with_state(captured.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let pem = P256SigningKey::from_slice(&[0x45u8; 32])
        .unwrap()
        .to_pkcs8_pem(p256::pkcs8::LineEnding::LF)
        .unwrap();
    let cfg = ApnsConfig {
        endpoint_override: Some(format!("http://{addr}")),
        sandbox: true,
        team_id: "TEAM123456".to_string(),
        key_id: "KEY1234567".to_string(),
        p8_pem_path: String::new(),
        bundle_id: "com.example.RemoteStart".to_string(),
        apns_timeout_secs: 10,
        jwt_cache_ttl_secs: 3000,
        device_tokens: vec!["deadbeef00112233".to_string()],
    };
    (ApnsNotifier::from_pem(cfg, &pem).unwrap(), captured, server)
}

#[tokio::test]
async fn every_alert_push_carries_the_apps_wording_and_identity() {
    let f = fixture();
    let (notifier, captured, server) = mock_apns().await;
    let cases = f["alerts"].as_array().unwrap();
    for case in cases {
        notifier
            .send_alert(DEVICE, alert(&case["alert"]), snapshot(&case["snapshot"]))
            .await
            .unwrap();
    }
    for case in f["not_notified"].as_array().unwrap() {
        notifier
            .send_alert(DEVICE, alert(case), TelemetrySnapshot::default())
            .await
            .unwrap();
    }
    let calls = captured.lock().await;
    assert_eq!(
        calls.len(),
        cases.len(),
        "parked and refuel_detected are not pushed"
    );
    for (case, call) in cases.iter().zip(calls.iter()) {
        let aps = &call.body["aps"];
        let level = aps_level(case["level"].as_str().unwrap());
        assert_eq!(aps["alert"]["title"], case["title"], "{case}");
        assert_eq!(aps["alert"]["body"], case["body"], "{case}");
        assert_eq!(aps["category"], case["category"], "{case}");
        assert_eq!(aps["thread-id"], f["thread"], "{case}");
        assert_eq!(aps["interruption-level"], level, "{case}");
        assert_eq!(
            call.collapse_id,
            case["identifier"].as_str().unwrap(),
            "{case}"
        );
        if level == "passive" {
            assert!(aps.get("sound").is_none(), "passive is silent: {case}");
            assert_eq!(call.priority, "5", "{case}");
        } else {
            assert_eq!(aps["sound"], "default", "{case}");
            assert_eq!(call.priority, "10", "{case}");
        }
        assert!(call.body["alert"]["type"].is_string(), "{case}");
    }
    server.abort();
}

#[tokio::test]
async fn fault_payload_in_full() {
    let (notifier, captured, server) = mock_apns().await;
    let snap = TelemetrySnapshot {
        vbat_mv: 12_400,
        ..Default::default()
    };
    notifier
        .send_alert(DEVICE, AlertEvent::Fault(FaultCode::StartStuck), snap)
        .await
        .unwrap();
    let calls = captured.lock().await;
    assert_eq!(
        calls[0].collapse_id,
        "rstart.a1b2c3d4e5f60718.fault.startStuck"
    );
    assert_eq!(
        calls[0].body,
        serde_json::json!({
            "aps": {
                "alert": {
                    "title": "Car fault",
                    "body": "The car found a hardware fault. Start stays off until it is repaired.",
                },
                "category": "rstart.category.activity",
                "thread-id": "vehicle.a1b2c3d4e5f60718",
                "interruption-level": "active",
                "sound": "default",
            },
            "alert": {
                "type": "Fault",
                "fault": "StartStuck",
                "device_id": "a1b2c3d4e5f60718",
                "vbat_mv": 12400,
            },
        })
    );
    server.abort();
}

#[tokio::test]
async fn relay_composed_pushes_share_the_apps_identity() {
    let f = fixture();
    let (notifier, captured, server) = mock_apns().await;
    notifier
        .send_push(
            DEVICE,
            PushNotification {
                title: WALK_AWAY_TITLE.into(),
                body: WALK_AWAY_BODY.into(),
                category: Some(CATEGORY_WALK_AWAY_UNLOCKED),
                level: NotificationLevel::Active,
                kind: "walkAwayUnlocked",
                data: serde_json::json!({ "type": "WalkAwayUnlocked" }),
            },
        )
        .await
        .unwrap();
    let calls = captured.lock().await;
    let walk = &f["app_notifications"]["walk_away_unlocked"];
    assert_eq!(calls[0].collapse_id, walk["identifier"].as_str().unwrap());
    assert_eq!(calls[0].body["aps"]["category"], walk["category"]);
    assert_eq!(calls[0].body["aps"]["thread-id"], f["thread"]);
    assert_eq!(calls[0].body["aps"]["interruption-level"], "active");
    assert_eq!(calls[0].priority, "10");
    server.abort();
}
