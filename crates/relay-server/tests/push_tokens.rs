//! Push-token route, APNs fan-out with dead-token pruning, firmware name enums, and the
//! `raised_unix` field on WebSocket alert frames.

mod common;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use common::{data_dir, Car};
use p256::ecdsa::SigningKey as P256SigningKey;
use p256::pkcs8::EncodePrivateKey;
use relay_server::api::{
    spawn_http_api, FaultCodeName, ParkSourceName, PushTokenRequest, RefusalReasonName,
};
use relay_server::apns::ApnsNotifier;
use relay_server::config::{encode_hex, ApnsConfig};
use relay_server::notification_copy::NotificationLevel;
use relay_server::push_tokens::PushTokenKind::Alert;
use relay_server::push_tokens::{PushTokens, MAX_TOKENS_PER_DEVICE};
use relay_server::{spawn_relay, AlertNotifier, PushNotification, RelayConfig};
use rstart_proto::{
    x25519_public_from_secret, AlertEvent, FaultCode, Packet, ParkSource, RefusalReason,
    TelemetrySnapshot,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

fn token(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

/// Serves `app` in place of APNs and returns a notifier that sends to it.
async fn notifier_for(app: Router, device_tokens: Vec<String>) -> ApnsNotifier {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let pem = P256SigningKey::from_slice(&[0x45u8; 32])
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
        apns_timeout_secs: 1,
        jwt_cache_ttl_secs: 3000,
        device_tokens,
    };
    ApnsNotifier::from_pem(cfg, &pem).unwrap()
}

fn test_push() -> PushNotification {
    PushNotification {
        title: "t".into(),
        body: "b".into(),
        category: None,
        level: NotificationLevel::Passive,
        kind: "test",
        data: serde_json::json!({ "type": "Test" }),
    }
}

#[tokio::test]
async fn push_token_route_validates_dedupes_and_caps() {
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), RelayConfig::new([0x12; 32]))
        .await
        .unwrap();
    let bearer = "push-token-test";
    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), bearer.into())
        .await
        .unwrap();
    let client = reqwest::Client::new();
    // An unregistered device: tokens are stored regardless.
    let device_id = [9u8; 8];
    let url = format!(
        "http://{}/v1/devices/{}/push-token",
        http.local_addr(),
        encode_hex(&device_id)
    );
    let put = |body: serde_json::Value, auth: bool| {
        let mut req = client.put(&url).json(&body);
        if auth {
            req = req.bearer_auth(bearer);
        }
        req.send()
    };

    let res = put(serde_json::json!({ "token_hex": token(1) }), false)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    for bad in [
        "",
        "abcd",
        &"g".repeat(64),
        &"a".repeat(63),
        &"a".repeat(513),
    ] {
        let res = put(serde_json::json!({ "token_hex": bad }), true)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "token {bad:?}");
        let body: serde_json::Value = res.json().await.unwrap();
        assert!(body["error"].is_string());
    }
    let res = put(serde_json::json!({ "token": token(1) }), true)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let bad_id = format!("http://{}/v1/devices/xyz/push-token", http.local_addr());
    let res = client
        .put(bad_id)
        .bearer_auth(bearer)
        .json(&PushTokenRequest {
            token_hex: token(1),
            kind: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    // Valid tokens (upper case accepted, stored lower case); a repeat moves to newest.
    for t in [token(1).to_uppercase(), token(2), token(1), "b".repeat(512)] {
        let res = put(serde_json::json!({ "token_hex": t }), true)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
    }
    let tokens = relay.push_tokens();
    assert_eq!(
        tokens.tokens(device_id, Alert),
        vec![token(2), token(1), "b".repeat(512)]
    );

    // Newest eight are kept.
    for n in 3..=10 {
        put(serde_json::json!({ "token_hex": token(n) }), true)
            .await
            .unwrap();
    }
    let list = tokens.tokens(device_id, Alert);
    assert_eq!(list.len(), MAX_TOKENS_PER_DEVICE);
    assert_eq!(list, (3..=10).map(token).collect::<Vec<_>>());
    assert!(tokens.tokens([8u8; 8], Alert).is_empty());

    http.shutdown();
    relay.shutdown().await;
}

#[tokio::test]
async fn push_tokens_persist_across_restart() {
    let dir = data_dir("push-route");
    let device_id = [3u8; 8];
    {
        let relay = spawn_relay(
            "127.0.0.1:0".parse().unwrap(),
            RelayConfig::new([0x13; 32]).with_data_dir(&dir),
        )
        .await
        .unwrap();
        let tokens = relay.push_tokens();
        tokens.add(device_id, Alert, &token(7)).unwrap();
        relay.shutdown().await;
    }
    let relay = spawn_relay(
        "127.0.0.1:0".parse().unwrap(),
        RelayConfig::new([0x13; 32]).with_data_dir(&dir),
    )
    .await
    .unwrap();
    assert_eq!(relay.push_tokens().tokens(device_id, Alert), vec![token(7)]);
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Mock APNs answers per token: 410 for token 1, `BadDeviceToken` for token 2,
/// `Unregistered` (400 body) for token 3, `BadTopic` for token 4, 200 otherwise.
#[tokio::test]
async fn apns_sends_to_registered_tokens_and_prunes_dead_ones() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let app = Router::new()
        .route(
            "/3/device/{token}",
            post(
                |State(calls): State<Arc<Mutex<Vec<String>>>>, Path(t): Path<String>| async move {
                    calls.lock().await.push(t.clone());
                    let reason = |r: &str| serde_json::json!({ "reason": r });
                    if t == token(1) {
                        (StatusCode::GONE, Json(reason("Unregistered")))
                    } else if t == token(2) {
                        (StatusCode::BAD_REQUEST, Json(reason("BadDeviceToken")))
                    } else if t == token(3) {
                        (StatusCode::BAD_REQUEST, Json(reason("Unregistered")))
                    } else if t == token(4) {
                        (StatusCode::BAD_REQUEST, Json(reason("BadTopic")))
                    } else {
                        (StatusCode::OK, Json(serde_json::json!({})))
                    }
                },
            ),
        )
        .with_state(calls.clone());
    let dev = [1u8; 8];
    let other = [2u8; 8];
    let tokens = PushTokens::memory();
    for n in 1..=5 {
        tokens.add(dev, Alert, &token(n)).unwrap();
    }
    tokens.add(other, Alert, &token(6)).unwrap();
    let notifier = notifier_for(app, vec![token(9)])
        .await
        .with_push_tokens(tokens.clone());

    let err = notifier.send_push(dev, test_push()).await.unwrap_err();
    assert!(err.contains("APNs HTTP"), "{err}");
    let mut sent = calls.lock().await.clone();
    sent.sort();
    let mut expect: Vec<String> = [9, 1, 2, 3, 4, 5].into_iter().map(token).collect();
    expect.sort();
    assert_eq!(
        sent, expect,
        "config token plus this device's tokens, not the other device's"
    );
    assert_eq!(tokens.tokens(dev, Alert), vec![token(4), token(5)]);
    assert_eq!(tokens.tokens(other, Alert), vec![token(6)]);

    // Raw alerts use the same fan-out.
    calls.lock().await.clear();
    notifier
        .send_alert(
            dev,
            AlertEvent::Fault(FaultCode::StartStuck),
            TelemetrySnapshot::default(),
        )
        .await
        .unwrap_err();
    let mut sent = calls.lock().await.clone();
    sent.sort();
    assert_eq!(sent, vec![token(4), token(5), token(9)]);

    // A device with only config tokens still gets pushes; config tokens are never pruned.
    calls.lock().await.clear();
    notifier.send_push([7u8; 8], test_push()).await.unwrap();
    assert_eq!(*calls.lock().await, vec![token(9)]);
}

/// Mock APNs is busy for the first push to token 1, does not answer the first to token 2, and
/// refuses the relay's own token with the first to tokens 3 and 4 (signed with a wrong clock).
#[tokio::test]
async fn a_push_that_apns_could_not_take_is_sent_again() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let answer = {
        let calls = calls.clone();
        move |Path(t): Path<String>| async move {
            let first = !calls.lock().await.contains(&t);
            calls.lock().await.push(t.clone());
            let reason = |r: &str| Json(serde_json::json!({ "reason": r }));
            if first && t == token(1) {
                return (StatusCode::SERVICE_UNAVAILABLE, reason("Shutdown"));
            }
            if first && t == token(2) {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            if first && t == token(3) {
                return (StatusCode::FORBIDDEN, reason("ExpiredProviderToken"));
            }
            if first && t == token(4) {
                return (StatusCode::FORBIDDEN, reason("InvalidProviderToken"));
            }
            (StatusCode::OK, Json(serde_json::json!({})))
        }
    };
    let app = Router::new().route("/3/device/{token}", post(answer));
    let notifier = notifier_for(app, (1..=5).map(token).collect()).await;

    assert!(notifier.on_push([1; 8], test_push()));
    // A stop of the relay waits like this, so it must cover the second try.
    notifier.idle().await;
    let mut sent = calls.lock().await.clone();
    sent.sort();
    assert_eq!(sent, [1, 1, 2, 2, 3, 3, 4, 4, 5].map(token));
}

/// Both have the same collapse id, so the phone shows the one that arrives last.
#[tokio::test]
async fn an_older_push_that_waits_for_another_try_does_not_replace_a_newer_one() {
    let taken = Arc::new(Mutex::new(Vec::<String>::new()));
    let answer = {
        let taken = taken.clone();
        move |Json(body): Json<serde_json::Value>| async move {
            let mut taken = taken.lock().await;
            taken.push(body["aps"]["alert"]["title"].as_str().unwrap().to_owned());
            if taken.len() == 1 {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            }
        }
    };
    let app = Router::new().route("/3/device/{token}", post(answer));
    let notifier = notifier_for(app, vec![token(1)]).await;
    let push = |title: &str, kind| PushNotification {
        title: title.into(),
        kind,
        ..test_push()
    };

    assert!(notifier.on_push([1; 8], push("old", "test")));
    while taken.lock().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Another car, and another kind, are other notifications.
    notifier
        .send_push([2; 8], push("other car", "test"))
        .await
        .unwrap();
    notifier
        .send_push([1; 8], push("other kind", "other"))
        .await
        .unwrap();
    notifier
        .send_push([1; 8], push("new", "test"))
        .await
        .unwrap();
    notifier.idle().await;
    let taken = taken.lock().await.clone();
    assert_eq!(taken, ["old", "other car", "other kind", "new"]);
}

#[tokio::test]
async fn a_push_of_another_kind_does_not_end_the_tries_of_a_waiting_one() {
    let taken = Arc::new(Mutex::new(Vec::<String>::new()));
    let answer = {
        let taken = taken.clone();
        move |Json(body): Json<serde_json::Value>| async move {
            let mut taken = taken.lock().await;
            taken.push(body["aps"]["alert"]["title"].as_str().unwrap().to_owned());
            if taken.len() == 1 {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            }
        }
    };
    let app = Router::new().route("/3/device/{token}", post(answer));
    let notifier = notifier_for(app, vec![token(1)]).await;
    let push = |title: &str, kind| PushNotification {
        title: title.into(),
        kind,
        ..test_push()
    };

    assert!(notifier.on_push([1; 8], push("waiting", "test")));
    while taken.lock().await.is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    notifier
        .send_push([1; 8], push("other kind", "other"))
        .await
        .unwrap();
    notifier.idle().await;
    assert_eq!(*taken.lock().await, ["waiting", "other kind", "waiting"]);
}

#[test]
fn name_enums_match_firmware_debug_names() {
    let json = |v: serde_json::Value| v.as_str().unwrap().to_string();
    // Reserved numbers leave gaps, so walk the whole byte range.
    let mut n = 0;
    for r in (0..=u8::MAX).filter_map(|b| RefusalReason::from_u8(b).ok()) {
        let name = RefusalReasonName::from(r);
        assert_eq!(name.as_str(), format!("{r:?}"));
        assert_eq!(json(serde_json::to_value(name).unwrap()), format!("{r:?}"));
        n += 1;
    }
    assert_eq!(n, 19, "RefusalReason: 0..=19 without the reserved 11");
    assert_eq!(
        RefusalReasonName::from(RefusalReason::Busy).as_str(),
        "Busy"
    );
    let mut n = 0;
    for f in (0..=u8::MAX).filter_map(|b| FaultCode::from_u8(b).ok()) {
        let name = FaultCodeName::from(f);
        assert_eq!(name.as_str(), format!("{f:?}"));
        assert_eq!(json(serde_json::to_value(name).unwrap()), format!("{f:?}"));
        n += 1;
    }
    assert_eq!(
        n, 14,
        "FaultCode: 0..=19 without the reserved 3, 6, 12, 13, 15 and 19"
    );
    for s in [ParkSource::KeyOff, ParkSource::GearPark] {
        assert_eq!(ParkSourceName::from(s).as_str(), format!("{s:?}"));
    }
}

#[tokio::test]
async fn websocket_alert_frame_carries_raised_unix() {
    let server_priv = [0x71u8; 32];
    let device_priv = [0x72u8; 32];
    let device_id = [0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38];
    let device_id_hex = encode_hex(&device_id);
    let bearer = "raised-unix-token";
    let cfg = RelayConfig::new(server_priv);
    let server_pub = cfg.server_static_pub();
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&device_priv))
        .await;
    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), bearer.into())
        .await
        .unwrap();

    let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;

    let mut ws = TcpStream::connect(http.local_addr()).await.unwrap();
    let upgrade = format!(
        "GET /v1/devices/{device_id_hex}/ws HTTP/1.1\r\nHost: {}\r\n\
         Authorization: Bearer {bearer}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        http.local_addr()
    );
    ws.write_all(upgrade.as_bytes()).await.unwrap();
    let mut hdr = Vec::new();
    let mut byte = [0u8; 1];
    while !hdr.ends_with(b"\r\n\r\n") {
        ws.read_exact(&mut byte).await.unwrap();
        hdr.push(byte[0]);
    }
    assert!(String::from_utf8(hdr).unwrap().starts_with("HTTP/1.1 101"));

    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    car.send(&Packet::AlertPush {
        alert_seq: 1,
        boot_id: 1,
        age_s: 0,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    })
    .await;

    // One unmasked text frame (short payloads only in this test).
    let frame = tokio::time::timeout(Duration::from_secs(2), async {
        let mut h = [0u8; 2];
        ws.read_exact(&mut h).await.unwrap();
        let len = match h[1] & 0x7f {
            126 => {
                let mut e = [0u8; 2];
                ws.read_exact(&mut e).await.unwrap();
                usize::from(u16::from_be_bytes(e))
            }
            l => usize::from(l),
        };
        let mut payload = vec![0u8; len];
        ws.read_exact(&mut payload).await.unwrap();
        String::from_utf8(payload).unwrap()
    })
    .await
    .unwrap();
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let ev: serde_json::Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(ev["type"], "alert");
    assert_eq!(ev["alert"]["kind"], "remote_start_expired");
    let raised = ev["raised_unix"].as_u64().expect("raised_unix is a number");
    assert!(
        (before..=after).contains(&raised),
        "{before} <= {raised} <= {after}"
    );

    http.shutdown();
    relay.shutdown().await;
}
