//! Live Activity pushes, reloads and park refreshes: what triggers them, which tokens they go to
//! and what APNs receives.

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use common::{alert, data_dir};
use p256::ecdsa::SigningKey as P256SigningKey;
use p256::pkcs8::EncodePrivateKey;
use relay_server::api::spawn_http_api;
use relay_server::apns::ApnsNotifier;
use relay_server::config::{encode_hex, ApnsConfig};
use relay_server::glance_push::Surface;
use relay_server::push_tokens::{PushTokenKind, PushTokens};
use relay_server::run_activity::RunTracker;
use relay_server::{spawn_relay, AlertNotifier, RecordingAlertNotifier, RelayConfig, RelayHandle};
use rstart_proto::{
    AlertEvent, CommandOutcome, DistanceQuality, FuelMethod, GpsFix, LocationReport, LogBody,
    LogChunk, LogEvent, LogRecord, Packet, ParkSource, TelemetrySnapshot, TripRecord,
    ValidityFlags, VehicleState, UNKNOWN_FUEL_X2,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const DEV: [u8; 8] = [7; 8];
const NOW: i64 = 1_800_000_000;

use PushTokenKind::{Alert, Controls, LiveActivity, Widgets};

fn token(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

async fn relay() -> (RelayHandle, Arc<RecordingAlertNotifier>) {
    let notifier = Arc::new(RecordingAlertNotifier::new());
    let cfg = RelayConfig::new([0x31; 32])
        .with_alert_notifier(notifier.clone())
        .with_clock(|| NOW);
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay.register_device(DEV, [1; 32]).await;
    (relay, notifier)
}

fn state(vehicle_state: VehicleState) -> TelemetrySnapshot {
    TelemetrySnapshot {
        vehicle_state,
        ..Default::default()
    }
}

fn running(remaining_s: u16) -> TelemetrySnapshot {
    state(VehicleState::RemoteRunning { remaining_s })
}

fn parked_at(age_min: u32) -> TelemetrySnapshot {
    TelemetrySnapshot {
        location: LocationReport::ParkedFix {
            lat_e7: 446_476_000,
            lon_e7: -635_806_000,
            acc_m: 5,
            age_min,
        },
        ..Default::default()
    }
}

fn fix(age_s: u16) -> GpsFix {
    GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s,
    }
}

/// The car says what it is like now, in the answer to a command. Telemetry would need a number of
/// its own each time.
async fn report(relay: &RelayHandle, snapshot: TelemetrySnapshot) {
    let result = Packet::CommandResult {
        req_id: 0,
        outcome: CommandOutcome::Confirmed,
        snapshot,
    };
    relay.receive(DEV, result).await;
}

fn phase(push: &relay_server::run_activity::LiveActivityPush) -> String {
    let state = serde_json::to_value(&push.content_state).unwrap();
    state["phase"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn an_activity_token_gets_the_run_at_once_and_is_forgotten_when_it_ends() {
    let (relay, notifier) = relay().await;
    // With no run it is only stored.
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    assert!(notifier.live_activities().await.is_empty());

    report(&relay, state(VehicleState::Cranking { attempt: 1 })).await;
    report(&relay, running(900)).await;
    // A token registered during the run is brought up to date by itself.
    relay
        .register_push_token(DEV, LiveActivity, &token(2))
        .await
        .unwrap();
    report(&relay, running(890)).await;
    report(&relay, state(VehicleState::Parked)).await;

    let pushes = notifier.live_activities().await;
    let seen: Vec<(Vec<String>, String)> = pushes
        .iter()
        .map(|(_, to, push)| (to.clone(), phase(push)))
        .collect();
    let both = vec![token(1), token(2)];
    assert_eq!(
        seen,
        [
            (vec![token(1)], "starting".to_string()),
            (vec![token(1)], "running".to_string()),
            (vec![token(2)], "running".to_string()),
            (both, "ended".to_string()),
        ]
    );
    assert!(relay.push_tokens().tokens(DEV, LiveActivity).is_empty());
    relay.shutdown().await;
}

#[tokio::test]
async fn a_run_is_followed_without_tokens() {
    let (relay, notifier) = relay().await;
    report(&relay, running(900)).await;
    assert!(notifier.live_activities().await.is_empty());
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    assert_eq!(notifier.live_activities().await.len(), 1);
    relay.shutdown().await;
}

/// A relay whose clock the test moves.
async fn relay_at(
    clock: Arc<AtomicI64>,
    dir: Option<&std::path::Path>,
) -> (RelayHandle, Arc<RecordingAlertNotifier>) {
    let notifier = Arc::new(RecordingAlertNotifier::new());
    let mut cfg = RelayConfig::new([0x32; 32])
        .with_alert_notifier(notifier.clone())
        .with_clock(move || clock.load(Ordering::SeqCst));
    if let Some(dir) = dir {
        cfg = cfg.with_data_dir(dir);
    }
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay.register_device(DEV, [1; 32]).await;
    (relay, notifier)
}

/// The tokens and phase of every Live Activity push so far.
async fn sent(notifier: &RecordingAlertNotifier) -> Vec<(Vec<String>, String)> {
    let pushes = notifier.live_activities().await;
    pushes
        .iter()
        .map(|(_, to, push)| (to.clone(), phase(push)))
        .collect()
}

fn to(n: u8, phase: &str) -> (Vec<String>, String) {
    (vec![token(n)], phase.to_string())
}

#[tokio::test]
async fn a_token_that_misses_its_run_is_ended_and_not_kept() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, notifier) = relay_at(clock.clone(), None).await;
    let parked = state(VehicleState::Parked);
    report(&relay, running(900)).await;
    report(&relay, parked).await;
    clock.store(NOW + 60, Ordering::SeqCst);
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    assert_eq!(sent(&notifier).await, [to(1, "ended")]);
    let tokens = relay.push_tokens();
    assert!(tokens.tokens(DEV, LiveActivity).is_empty());

    // Later than that, a token is taken to be for the next run.
    clock.store(NOW + 61, Ordering::SeqCst);
    relay
        .register_push_token(DEV, LiveActivity, &token(2))
        .await
        .unwrap();
    assert_eq!(tokens.tokens(DEV, LiveActivity), [token(2)]);
    relay.shutdown().await;
}

#[tokio::test]
async fn an_end_that_was_delivered_leaves_the_next_runs_token_alone() {
    let (relay, notifier) = relay().await;
    report(&relay, running(900)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Parked)).await;
    // The next run's token arrives before its first snapshot.
    relay
        .register_push_token(DEV, LiveActivity, &token(2))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Cranking { attempt: 1 })).await;
    assert_eq!(
        sent(&notifier).await,
        [to(1, "running"), to(1, "ended"), to(2, "starting")]
    );
    relay.shutdown().await;
}

#[tokio::test]
async fn a_token_after_a_quiet_run_is_not_ended_with_it() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, notifier) = relay_at(clock.clone(), None).await;
    report(&relay, running(900)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    clock.store(NOW + 5_000, Ordering::SeqCst);
    relay
        .register_push_token(DEV, LiveActivity, &token(2))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Cranking { attempt: 1 })).await;
    assert_eq!(
        sent(&notifier).await,
        [to(1, "running"), to(1, "ended"), to(2, "starting")]
    );
    relay.shutdown().await;
}

/// The end of the first reached no phone, so it is held for a token that is still on its way.
/// The one that comes next belongs to the second run.
#[tokio::test]
async fn a_run_soon_after_another_is_not_ended_with_it() {
    let (relay, notifier) = relay().await;
    report(&relay, running(900)).await;
    report(&relay, state(VehicleState::Parked)).await;
    report(&relay, state(VehicleState::Cranking { attempt: 1 })).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    assert_eq!(sent(&notifier).await, [to(1, "starting")]);
    relay.shutdown().await;
}

#[tokio::test]
async fn the_end_of_a_quiet_run_without_a_phone_is_not_for_the_next_run() {
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, notifier) = relay_at(clock.clone(), None).await;
    report(&relay, running(900)).await;
    clock.store(NOW + 5_000, Ordering::SeqCst);
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Cranking { attempt: 1 })).await;
    assert_eq!(sent(&notifier).await, [to(1, "starting")]);
    relay.shutdown().await;
}

/// The car's clock can be ahead. What it wrote then counts from now, not from later.
#[tokio::test]
async fn a_log_record_dated_after_now_does_not_move_the_end_of_the_run() {
    let (relay, notifier) = relay().await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    report(&relay, running(900)).await;

    let anchor = LogEvent::Anchor {
        utc_unix: NOW as u32 + 600,
    };
    let snapshot = TelemetrySnapshot {
        vbat_mv: 14_200,
        ..running(900)
    };
    let mut from_boot_1 = LogChunk::new(2, 0, 0);
    for (seq, body) in [(1, LogBody::Event(anchor)), (2, LogBody::Telem(snapshot))] {
        let record = LogRecord {
            seq,
            boot_id: 1,
            mono_s: 10,
            body,
        };
        from_boot_1.push(&record).unwrap();
    }
    relay.receive(DEV, Packet::LogPush(from_boot_1)).await;
    let held = relay.shadow_state(DEV).await.unwrap().latest_snapshot;
    assert_eq!(held, Some(snapshot));
    assert_eq!(sent(&notifier).await, [to(1, "running")]);
    relay.shutdown().await;
}

#[tokio::test]
async fn after_a_restart_leftover_activities_are_ended() {
    let dir = data_dir("orphans");
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, _) = relay_at(clock.clone(), Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    relay.shutdown().await;

    let (relay, notifier) = relay_at(clock.clone(), Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(2))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Parked)).await;
    assert_eq!(sent(&notifier).await, [to(1, "ended")]);
    let tokens = relay.push_tokens();
    assert_eq!(tokens.tokens(DEV, LiveActivity), [token(2)]);
    relay.shutdown().await;

    // Restarted mid-run, the stored token is that run's.
    let (relay, notifier) = relay_at(clock, Some(&dir)).await;
    report(&relay, running(900)).await;
    assert_eq!(sent(&notifier).await, [to(2, "running")]);
    let tokens = relay.push_tokens();
    assert_eq!(tokens.tokens(DEV, LiveActivity), [token(2)]);
    report(&relay, state(VehicleState::Parked)).await;
    assert_eq!(sent(&notifier).await, [to(2, "running"), to(2, "ended")]);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The car hands over its log oldest first, so what it says first can be from before the run.
#[tokio::test]
async fn a_log_record_from_before_a_restart_ends_no_leftover_activity() {
    let dir = data_dir("old-record");
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, _) = relay_at(clock.clone(), Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    relay.shutdown().await;

    let (relay, notifier) = relay_at(clock, Some(&dir)).await;
    let parked = state(VehicleState::Parked);
    for (seq, age_s, snapshot) in [(1, 200, parked), (2, 5, running(900))] {
        let mut chunk = LogChunk::new(1, 1_000, seq - 1);
        let record = LogRecord {
            seq,
            boot_id: 1,
            mono_s: 1_000 - age_s,
            body: LogBody::Telem(snapshot),
        };
        chunk.push(&record).unwrap();
        relay.receive(DEV, Packet::LogPush(chunk)).await;
    }
    assert_eq!(sent(&notifier).await, [to(1, "running")]);
    let tokens = relay.push_tokens();
    assert_eq!(tokens.tokens(DEV, LiveActivity), [token(1)]);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_leftover_activity_whose_token_is_gone_gets_no_end() {
    let dir = data_dir("gone");
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, _) = relay_at(clock.clone(), Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    relay.shutdown().await;

    let (relay, notifier) = relay_at(clock, Some(&dir)).await;
    assert!(relay.push_tokens().remove(DEV, &token(1)));
    report(&relay, state(VehicleState::Parked)).await;
    assert_eq!(sent(&notifier).await, []);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_activity_token_that_cannot_be_stored_gets_no_push() {
    let dir = data_dir("unstored");
    let (relay, notifier) = relay_at(Arc::new(AtomicI64::new(NOW)), Some(&dir)).await;
    report(&relay, running(900)).await;
    std::fs::create_dir(dir.join("push_tokens.jsonl")).unwrap();
    let stored = relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await;
    assert!(stored.is_err());
    assert_eq!(sent(&notifier).await, []);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app still shows that activity, for a run that the relay has not heard of yet.
#[tokio::test]
async fn a_leftover_activity_that_the_app_registers_again_is_not_ended() {
    let dir = data_dir("registered-again");
    let clock = Arc::new(AtomicI64::new(NOW));
    let (relay, _) = relay_at(clock.clone(), Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    relay.shutdown().await;

    let (relay, notifier) = relay_at(clock, Some(&dir)).await;
    relay
        .register_push_token(DEV, LiveActivity, &token(1))
        .await
        .unwrap();
    report(&relay, state(VehicleState::Parked)).await;
    assert_eq!(sent(&notifier).await, []);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn one_park_refresh_per_park_at_the_first_fresh_position() {
    let (relay, notifier) = relay().await;
    let count = || async { notifier.park_refreshes().await.len() };
    let now = NOW as u32;
    let park = |alert_seq, last_fix| {
        let parked = AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix,
            fuel_pct_x2: UNKNOWN_FUEL_X2,
            odometer_km: 0,
        };
        let parked = alert(alert_seq, 0, parked, TelemetrySnapshot::default());
        relay.receive(DEV, parked)
    };

    // After a relay restart there is no park to refresh for.
    report(&relay, parked_at(0)).await;
    assert_eq!(count().await, 0);

    park(1, None).await;
    // The seconds of the last one do not fit in 16 bits.
    for age_min in [4, 1093] {
        report(&relay, parked_at(age_min)).await;
        assert_eq!(count().await, 0, "a fix from {age_min} min ago");
    }
    report(&relay, parked_at(3)).await;
    report(&relay, parked_at(0)).await;
    assert_eq!(count().await, 1);

    // A new park, whose alert already has the position.
    park(2, Some(fix(180))).await;
    report(&relay, parked_at(0)).await;
    assert_eq!(count().await, 2);

    park(3, Some(fix(181))).await;
    assert_eq!(count().await, 2, "an old fix in the alert");

    // The trip record brings it first. One that ended long ago does not count.
    let trip = |trip_id, end_unix| TripRecord {
        trip_id,
        start_unix: end_unix - 600,
        end_unix,
        duration_s: 600,
        start_fix: None,
        end_fix: Some(fix(10)),
        odo_start_km: 0,
        odo_end_km: 0,
        distance_m: 1_000,
        distance_quality: DistanceQuality::Estimated,
        fuel_used_ml: 0,
        fuel_method: FuelMethod::Unknown,
        fuel_start_pct_x2: 0xFF,
        fuel_end_pct_x2: 0xFF,
        max_speed_kmh: 50,
    };
    let earlier = trip(1, now - 3_600);
    relay.receive(DEV, Packet::TripPush(earlier)).await;
    assert_eq!(relay.trips(DEV).await.len(), 1);
    assert_eq!(count().await, 2);
    relay.receive(DEV, Packet::TripPush(trip(2, now))).await;
    report(&relay, parked_at(0)).await;
    assert_eq!(count().await, 3);
    relay.shutdown().await;
}

#[tokio::test]
async fn the_route_takes_a_kind_and_old_bodies_mean_alert() {
    let (relay, _) = relay().await;
    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), "t".into())
        .await
        .unwrap();
    let url = format!(
        "http://{}/v1/devices/{}/push-token",
        http.local_addr(),
        encode_hex(&DEV)
    );
    let put = |body: Value| {
        reqwest::Client::new()
            .put(&url)
            .bearer_auth("t")
            .json(&body)
            .send()
    };
    for (n, kind) in [(1, None), (2, Some("alert")), (3, Some("live_activity"))]
        .into_iter()
        .chain([(4, Some("widgets")), (5, Some("controls"))])
    {
        let mut body = json!({ "token_hex": token(n) });
        if let Some(kind) = kind {
            body["kind"] = json!(kind);
        }
        assert_eq!(put(body).await.unwrap().status(), StatusCode::NO_CONTENT);
    }
    let res = put(json!({ "token_hex": token(6), "kind": "nonsense" }))
        .await
        .unwrap();
    assert!(res.status().is_client_error());
    let long = "a".repeat(512);
    let res = put(json!({ "token_hex": long, "kind": "live_activity" }))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let tokens = relay.push_tokens();
    assert_eq!(tokens.tokens(DEV, Alert), [token(1), token(2)]);
    assert_eq!(tokens.tokens(DEV, LiveActivity), [token(3), long]);
    assert_eq!(tokens.tokens(DEV, Widgets), [token(4)]);
    assert_eq!(tokens.tokens(DEV, Controls), [token(5)]);
    http.shutdown();
    relay.shutdown().await;
}

/// One request as APNs received it.
struct Call {
    token: String,
    headers: HeaderMap,
    body: Value,
}

impl Call {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }
}

type Calls = Arc<Mutex<Vec<Call>>>;

/// A notifier talking to a mock APNs that records each request. Token 66 is dead.
async fn mock_apns(tokens: PushTokens) -> (ApnsNotifier, Calls) {
    let calls = Calls::default();
    let app = Router::new()
        .route(
            "/3/device/{token}",
            post(
                |State(calls): State<Calls>,
                 Path(t): Path<String>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let status = if t == token(0x66) {
                        StatusCode::GONE
                    } else {
                        StatusCode::OK
                    };
                    calls.lock().await.push(Call {
                        token: t,
                        headers,
                        body,
                    });
                    status
                },
            ),
        )
        .with_state(calls.clone());
    (notifier_for(app, tokens).await, calls)
}

/// A notifier that sends to `app` instead of APNs.
async fn notifier_for(app: Router, tokens: PushTokens) -> ApnsNotifier {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let pem = P256SigningKey::from_slice(&[0x46u8; 32])
        .unwrap()
        .to_pkcs8_pem(p256::pkcs8::LineEnding::LF)
        .unwrap();
    let cfg = ApnsConfig {
        endpoint_override: Some(format!("http://{addr}")),
        sandbox: true,
        team_id: "TEAM123456".into(),
        key_id: "KEY1234567".into(),
        p8_pem_path: String::new(),
        bundle_id: "com.example.RemoteStart".into(),
        apns_timeout_secs: 10,
        jwt_cache_ttl_secs: 3000,
        device_tokens: vec![token(9)],
    };
    ApnsNotifier::from_pem(cfg, &pem)
        .unwrap()
        .with_push_tokens(tokens)
}

#[tokio::test]
async fn live_activity_headers_and_payloads() {
    let tokens = PushTokens::memory();
    tokens.add(DEV, LiveActivity, &token(0x66)).unwrap();
    let (notifier, calls) = mock_apns(tokens.clone()).await;
    let mut tracker = RunTracker::default();
    let cranking = state(VehicleState::Cranking { attempt: 1 });
    let cooldown = state(VehicleState::FaultCooldown { remaining_s: 60 });
    let starting = tracker.observe(&cranking, None, NOW, NOW).remove(0);
    let started = tracker.observe(&running(900), None, NOW, NOW).remove(0);
    let mut failing = RunTracker::default();
    failing.observe(&cranking, None, NOW, NOW);
    let failed = failing.observe(&cooldown, None, NOW + 8, NOW + 8).remove(0);
    let to = vec![token(1)];
    for push in [starting, started, failed] {
        notifier
            .send_live_activity(DEV, to.clone(), push)
            .await
            .unwrap();
    }

    let calls = calls.lock().await;
    for call in calls.iter() {
        assert_eq!(call.token, token(1), "no config token");
        assert_eq!(call.header("apns-push-type"), Some("liveactivity"));
        assert_eq!(
            call.header("apns-topic"),
            Some("com.example.RemoteStart.push-type.liveactivity")
        );
        assert_eq!(call.header("apns-priority"), Some("10"));
        assert_eq!(call.header("apns-collapse-id"), None);
    }
    let expirations: Vec<_> = calls.iter().map(|c| c.header("apns-expiration")).collect();
    let [starting_ends, running_ends, failed_ends] = [NOW + 30, NOW + 960, NOW + 908];
    assert_eq!(
        expirations,
        [starting_ends, running_ends, failed_ends]
            .map(|t| Some(t.to_string()))
            .each_ref()
            .map(|s| s.as_deref())
    );
    assert_eq!(
        calls[1].body,
        json!({ "aps": {
            "timestamp": NOW,
            "event": "update",
            "stale-date": running_ends,
            "content-state": {
                "phase": { "running": {} },
                "endsAt": NOW + 900 - 978_307_200,
                "totalDuration": 900,
                "stopStatus": "none",
                "extendStatus": "none",
            },
        }})
    );
    assert_eq!(calls[0].body["aps"]["stale-date"], starting_ends);
    assert_eq!(
        calls[2].body,
        json!({ "aps": {
            "timestamp": NOW + 8,
            "event": "end",
            "dismissal-date": failed_ends,
            "content-state": {
                "phase": { "ended": { "_0": "failedToStart" } },
                "totalDuration": 1800,
                "stopStatus": "none",
                "extendStatus": "none",
            },
        }})
    );
}

#[tokio::test]
async fn reload_and_park_refresh_headers_go_to_their_own_tokens() {
    let tokens = PushTokens::memory();
    tokens.add(DEV, Alert, &token(1)).unwrap();
    tokens.add(DEV, Widgets, &token(2)).unwrap();
    tokens.add(DEV, Controls, &token(3)).unwrap();
    tokens.add(DEV, Controls, &token(0x66)).unwrap();
    let (notifier, calls) = mock_apns(tokens.clone()).await;

    notifier.send_reload(DEV, Surface::Widgets).await.unwrap();
    notifier
        .send_reload(DEV, Surface::Controls)
        .await
        .unwrap_err();
    assert_eq!(tokens.tokens(DEV, Controls), [token(3)], "dead one pruned");
    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    notifier.send_park_refresh(DEV).await.unwrap();

    let calls = calls.lock().await;
    let sent: Vec<&str> = calls.iter().map(|c| c.token.as_str()).collect();
    let expect = [token(2), token(3), token(0x66), token(9), token(1)];
    assert_eq!(sent, expect);
    let headers = |call: &Call| {
        [
            "apns-push-type",
            "apns-topic",
            "apns-priority",
            "apns-expiration",
            "apns-collapse-id",
        ]
        .map(|h| call.header(h).map(str::to_owned))
    };
    let some = |s: &str| Some(s.to_owned());
    let reload = json!({ "aps": { "content-changed": true } });
    assert_eq!(
        headers(&calls[0]),
        [
            some("widgets"),
            some("com.example.RemoteStart.push-type.widgets"),
            some("10"),
            None,
            None,
        ]
    );
    assert_eq!(calls[0].body, reload);
    assert_eq!(
        headers(&calls[1]),
        [
            some("controls"),
            some("com.example.RemoteStart.push-type.controls"),
            some("10"),
            some("0"),
            None,
        ]
    );
    assert_eq!(calls[1].body, reload);
    for call in &calls[3..] {
        let [push_type, topic, priority, expiration, collapse] = headers(call);
        assert_eq!(push_type, some("background"));
        assert_eq!(topic, some("com.example.RemoteStart"));
        assert_eq!(priority, some("5"));
        assert_eq!(collapse, None);
        let expiry: u64 = expiration.unwrap().parse().unwrap();
        assert!((before + 300..=before + 302).contains(&expiry));
        assert_eq!(
            call.body,
            json!({ "aps": { "content-available": 1 }, "refresh": "parked" })
        );
    }
}

#[tokio::test]
async fn alerts_go_only_to_alert_and_config_tokens() {
    let tokens = PushTokens::memory();
    for (n, kind) in [(1, Alert), (2, LiveActivity), (3, Widgets), (4, Controls)] {
        tokens.add(DEV, kind, &token(n)).unwrap();
    }
    let (notifier, calls) = mock_apns(tokens).await;
    notifier
        .send_alert(
            DEV,
            rstart_proto::AlertEvent::RemoteStartExpired,
            TelemetrySnapshot::default(),
        )
        .await
        .unwrap();
    let sent: Vec<String> = calls.lock().await.iter().map(|c| c.token.clone()).collect();
    assert_eq!(sent, [token(9), token(1)]);
}

/// A phone that was off for days must not offer a start for the battery of back then.
#[tokio::test]
async fn an_offer_to_start_the_car_expires_and_other_alerts_do_not() {
    let (notifier, calls) = mock_apns(PushTokens::memory()).await;
    let low = |vbat_mv| AlertEvent::LowBatteryWarning { vbat_mv };
    let can_start = TelemetrySnapshot {
        flags: ValidityFlags::FUEL_VALID,
        fuel_pct_x2: 100,
        ..Default::default()
    };
    let locked_out = TelemetrySnapshot {
        vehicle_state: VehicleState::LowBatteryLockout,
        ..can_start
    };
    let unix_s = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let before_s = unix_s().as_secs();
    for (vbat_mv, snapshot) in [
        (12_300, can_start),
        (12_200, can_start),
        (12_199, can_start),
        (12_100, locked_out),
        (11_800, locked_out),
    ] {
        let sent = notifier.send_alert(DEV, low(vbat_mv), snapshot);
        sent.await.unwrap();
    }

    let calls = calls.lock().await;
    // A day for the daily reminder. The module switches off an hour after its last notice.
    let hour_s = 60 * 60;
    for (call, lifetime_s) in calls.iter().zip([24 * hour_s, 24 * hour_s, hour_s]) {
        let category = &call.body["aps"]["category"];
        assert_eq!(category, "rstart.category.batteryLow");
        let expiry_s: u64 = call.header("apns-expiration").unwrap().parse().unwrap();
        let expected = before_s + lifetime_s..=unix_s().as_secs() + lifetime_s;
        assert!(expected.contains(&expiry_s));
    }
    for call in &calls[3..] {
        assert_eq!(call.header("apns-expiration"), None);
    }
}

/// Each run has a token of its own, so the end of the last one must not give way to the next.
#[tokio::test]
async fn an_end_apns_was_too_busy_for_is_sent_again_although_a_new_run_has_begun() {
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let answer = {
        let sent = sent.clone();
        move |Path(token): Path<String>| async move {
            let mut sent = sent.lock().await;
            sent.push(token);
            if sent.len() == 1 {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            }
        }
    };
    let app = Router::new().route("/3/device/{token}", post(answer));
    let notifier = notifier_for(app, PushTokens::memory()).await;
    let cranking = state(VehicleState::Cranking { attempt: 1 });
    let mut run = RunTracker::default();
    let start = run.observe(&cranking, None, NOW, NOW).remove(0);
    let parked = state(VehicleState::Parked);
    let end = run.observe(&parked, None, NOW + 5, NOW + 5).remove(0);

    notifier.on_live_activity(DEV, vec![token(1)], end);
    while sent.lock().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let to = vec![token(2)];
    notifier.send_live_activity(DEV, to, start).await.unwrap();
    notifier.idle().await;
    assert_eq!(*sent.lock().await, [token(1), token(2), token(1)]);
}
