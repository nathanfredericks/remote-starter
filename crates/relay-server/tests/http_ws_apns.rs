mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use common::Car;
use ed25519_dalek::SigningKey as Ed25519SigningKey;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{
    Signature as P256Signature, SigningKey as P256SigningKey, VerifyingKey as P256VerifyingKey,
};
use p256::pkcs8::EncodePrivateKey;
use relay_server::api::{
    encode_authenticated_command, spawn_http_api, ChallengeResponse, CommandOutcomeDto,
    CommandRequest, CommandResponse, DeviceShadowDto, LogOilChangeRequest, MaintenanceDto,
    OtaUploadRequest, WsEventDto,
};
use relay_server::apns::ApnsNotifier;
use relay_server::config::{decode_hex_array, encode_hex, ApnsConfig};
use relay_server::{spawn_relay, RelayConfig};
use rstart_proto::{
    sign_command, verify_command, x25519_public_from_secret, AlertEvent, Command, CommandOutcome,
    DoorMask, FaultCode, Packet, SignedCommandPayload, TelemetryBatch, TelemetrySnapshot,
    ValidityFlags, ValidityFlags2,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

/// Reads a single unmasked server->client WebSocket text frame from `stream`.
async fn read_ws_text_frame(stream: &mut TcpStream) -> String {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr[0] & 0x0f, 0x01, "expected text frame");
    let len_byte = hdr[1] & 0x7f;
    let payload_len: usize = match len_byte {
        0..=125 => usize::from(len_byte),
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).await.unwrap();
            usize::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).await.unwrap();
            u64::from_be_bytes(ext) as usize
        }
        _ => unreachable!(),
    };
    let mut payload = vec![0u8; payload_len];
    stream.read_exact(&mut payload).await.unwrap();
    String::from_utf8(payload).unwrap()
}

/// The paths that the router serves under `/v1`, read from its source: one that is missing from
/// `openapi.json`, as the WebSocket's is, counts too.
fn served_paths() -> Vec<String> {
    let router = include_str!("../src/api/mod.rs");
    let after = router.split(".route(").skip(1);
    let paths = after.map(|route| route.split('"').nth(1).expect("a path"));
    let v1 = paths.filter(|path| *path != "/healthz");
    v1.map(|path| format!("/v1{path}")).collect()
}

#[tokio::test]
async fn every_route_refuses_a_request_without_the_right_token() {
    let paths = served_paths();
    let documented = relay_server::api::openapi::document();
    for path in documented["paths"].as_object().unwrap().keys() {
        assert!(paths.contains(path), "{path}");
    }
    assert!(paths.iter().any(|path| path.ends_with("/ws")));

    let any = "127.0.0.1:0".parse().unwrap();
    let relay = spawn_relay(any, RelayConfig::new([0x11; 32]))
        .await
        .unwrap();
    let http = spawn_http_api(any, relay.clone(), "right".into())
        .await
        .unwrap();
    let client = reqwest::Client::new();
    for path in paths {
        let path = path.replace("{device_id}", "0102030405060708");
        let url = format!(
            "http://{}{}",
            http.local_addr(),
            path.replace("{refuel_id}", "1")
        );
        for method in [
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            let request = || client.request(method.clone(), &url);
            for request in [request(), request().bearer_auth("wrong")] {
                let status = request.send().await.unwrap().status();
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {url}");
            }
        }
    }
    relay.shutdown().await;
}

#[tokio::test]
async fn http_auth_healthz_challenge_command_ota_and_ws() {
    let server_priv = [0x11u8; 32];
    let device_priv = [0x22u8; 32];
    let device_id = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
    let device_id_hex = encode_hex(&device_id);
    let bearer = "super-secret-ios-token-1234";

    let ios_signing_key = Ed25519SigningKey::from_bytes(&[0x99u8; 32]);
    let ios_verifying_key = ios_signing_key.verifying_key();

    let cfg = RelayConfig::new(server_priv).with_command_ttl(Duration::from_secs(5));
    let server_pub = cfg.server_static_pub();
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&device_priv))
        .await;

    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        bearer.to_string(),
    )
    .await
    .unwrap();
    let base = format!("http://{}", http.local_addr());
    let client = reqwest::Client::new();

    // 1. /healthz -> 200 OK without auth
    let res = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 2. Missing or bad bearer token -> 401 Unauthorized
    let res = client
        .get(format!("{base}/v1/devices/{device_id_hex}/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    let res = client
        .get(format!("{base}/v1/devices/{device_id_hex}/status"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // 3. Connect simulated vehicle over UDP Noise-IK
    let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;

    // 4. Open WebSocket to /v1/devices/{id}/ws
    let mut ws_stream = TcpStream::connect(http.local_addr()).await.unwrap();
    let upgrade_req = format!(
        "GET /v1/devices/{device_id_hex}/ws HTTP/1.1\r\n\
         Host: {}\r\n\
         Authorization: Bearer {bearer}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n",
        http.local_addr()
    );
    ws_stream.write_all(upgrade_req.as_bytes()).await.unwrap();
    let mut resp_buf = Vec::new();
    let mut byte = [0u8; 1];
    while !resp_buf.ends_with(b"\r\n\r\n") {
        ws_stream.read_exact(&mut byte).await.unwrap();
        resp_buf.push(byte[0]);
    }
    let resp_hdr = String::from_utf8(resp_buf).unwrap();
    assert!(
        resp_hdr.starts_with("HTTP/1.1 101"),
        "expected 101 upgrade, got: {resp_hdr}"
    );

    // 5. Vehicle pushes TelemetryPush + AlertPush -> WS receives both live JSON events
    let mut batch = TelemetryBatch::new(1);
    batch.push(TelemetrySnapshot {
        vbat_mv: 12_640,
        ..Default::default()
    });
    car.send(&Packet::TelemetryPush(batch)).await;
    let ack = car.recv(Duration::from_secs(2)).await;
    assert_eq!(ack, Some(Packet::BatchAck { batch_seq: 1 }));

    let ws_msg1 = tokio::time::timeout(Duration::from_secs(2), read_ws_text_frame(&mut ws_stream))
        .await
        .unwrap();
    let ev1: WsEventDto = serde_json::from_str(&ws_msg1).unwrap();
    match ev1 {
        WsEventDto::Telemetry {
            device_id: ev_dev,
            snapshot,
        } => {
            assert_eq!(ev_dev, device_id_hex);
            assert_eq!(snapshot.vbat_mv, 12_640);
        }
        other => panic!("expected telemetry ws event, got {other:?}"),
    }

    car.send(&Packet::AlertPush {
        alert_seq: 7,
        boot_id: 1,
        age_s: 0,
        alert: AlertEvent::LowBatteryWarning { vbat_mv: 11_750 },
        snapshot: TelemetrySnapshot {
            vbat_mv: 11_750,
            ..Default::default()
        },
    })
    .await;
    let alert_ack = car.recv(Duration::from_secs(2)).await;
    assert_eq!(alert_ack, Some(Packet::AlertAck { alert_seq: 7 }));

    let ws_msg2 = tokio::time::timeout(Duration::from_secs(2), read_ws_text_frame(&mut ws_stream))
        .await
        .unwrap();
    let ev2: WsEventDto = serde_json::from_str(&ws_msg2).unwrap();
    match ev2 {
        WsEventDto::Alert {
            device_id: ev_dev,
            snapshot,
            ..
        } => {
            assert_eq!(ev_dev, device_id_hex);
            assert_eq!(snapshot.vbat_mv, 11_750);
        }
        other => panic!("expected alert ws event, got {other:?}"),
    }

    // 6. GET /v1/devices/{id}/status
    let status: DeviceShadowDto = client
        .get(format!("{base}/v1/devices/{device_id_hex}/status"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(status.online);
    assert!(status.last_seen_ms_ago.is_some());
    assert_eq!(status.latest_snapshot.unwrap().vbat_mv, 11_750);

    // 7. POST /v1/devices/{id}/challenge + POST /v1/devices/{id}/command (TrunkRelease)
    let vehicle_task = tokio::spawn(async move {
        // Expect ChallengeReq
        let req_id = match car.recv(Duration::from_secs(2)).await {
            Some(Packet::ChallengeReq { req_id }) => req_id,
            other => panic!("expected ChallengeReq, got {other:?}"),
        };
        let nonce = [0xABu8; 16];
        car.send(&Packet::ChallengeResp { req_id, nonce }).await;

        // Expect CommandExec with TrunkRelease signed by iOS
        let (cmd_req_id, auth_cmd) = match car.recv(Duration::from_secs(2)).await {
            Some(Packet::CommandExec { req_id, cmd }) => (req_id, cmd),
            other => panic!("expected CommandExec, got {other:?}"),
        };
        assert_eq!(cmd_req_id, req_id);
        assert_eq!(auth_cmd.payload.challenge_nonce, nonce);
        assert_eq!(auth_cmd.payload.command, Command::TrunkRelease);
        verify_command(&auth_cmd, &ios_verifying_key).unwrap();

        car.send(&Packet::CommandResult {
            req_id: cmd_req_id,
            outcome: CommandOutcome::Confirmed,
            snapshot: TelemetrySnapshot {
                vbat_mv: 12_500,
                ..Default::default()
            },
        })
        .await;
    });

    let challenge: ChallengeResponse = client
        .post(format!("{base}/v1/devices/{device_id_hex}/challenge"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let nonce = decode_hex_array::<16>(&challenge.nonce_hex).unwrap();

    // iOS client signs Command::TrunkRelease locally
    let signed_cmd = sign_command(
        SignedCommandPayload {
            device_id,
            challenge_nonce: nonce,
            monotonic_counter: 1,
            command: Command::TrunkRelease,
        },
        &ios_signing_key,
    );
    let cmd_hex = encode_hex(&encode_authenticated_command(&signed_cmd));

    let cmd_resp: CommandResponse = client
        .post(format!("{base}/v1/devices/{device_id_hex}/command"))
        .bearer_auth(bearer)
        .json(&CommandRequest {
            req_id: challenge.req_id,
            authenticated_command_hex: cmd_hex,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert!(matches!(cmd_resp.outcome, CommandOutcomeDto::Confirmed));
    assert_eq!(cmd_resp.snapshot.vbat_mv, 12_500);
    vehicle_task.await.unwrap();

    // 8. POST /v1/devices/{id}/ota
    let slot = 0x18_0000;
    for (size, status) in [
        (0, StatusCode::BAD_REQUEST),
        (slot, StatusCode::OK),
        (slot + 1, StatusCode::BAD_REQUEST),
    ] {
        let ota_res = client
            .post(format!("{base}/v1/devices/{device_id_hex}/ota"))
            .bearer_auth(bearer)
            .json(&OtaUploadRequest {
                version: 5,
                image_base64: BASE64_STANDARD.encode(vec![0xE9; size]),
            })
            .send()
            .await
            .unwrap();
        assert_eq!(ota_res.status(), status, "{size} bytes");
    }

    http.shutdown();
    relay.shutdown().await;
}

#[derive(Clone, Default)]
struct CapturedApns {
    token: String,
    authorization: String,
    topic: String,
    push_type: String,
    priority: String,
    body: serde_json::Value,
}

#[tokio::test]
async fn apns_notifier_generates_valid_es256_jwt_and_delivers_payload() {
    // Generate a fresh P-256 keypair in PKCS#8 PEM format.
    let sk = P256SigningKey::from_slice(&[0x44u8; 32]).unwrap();
    let vk: P256VerifyingKey = *sk.verifying_key();
    let pem = sk.to_pkcs8_pem(p256::pkcs8::LineEnding::LF).unwrap();

    let captured = Arc::new(Mutex::new(Vec::<CapturedApns>::new()));
    let app = Router::new()
        .route(
            "/3/device/{token}",
            post(
                |State(store): State<Arc<Mutex<Vec<CapturedApns>>>>,
                 Path(token): Path<String>,
                 headers: HeaderMap,
                 Json(body): Json<serde_json::Value>| async move {
                    let hdr = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string()
                    };
                    store.lock().await.push(CapturedApns {
                        token,
                        authorization: hdr("authorization"),
                        topic: hdr("apns-topic"),
                        push_type: hdr("apns-push-type"),
                        priority: hdr("apns-priority"),
                        body,
                    });
                    StatusCode::OK
                },
            ),
        )
        .with_state(captured.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = ApnsConfig {
        endpoint_override: Some(format!("http://{mock_addr}")),
        sandbox: true,
        team_id: "TEAM123456".to_string(),
        key_id: "KEY1234567".to_string(),
        p8_pem_path: String::new(),
        bundle_id: "com.example.RemoteStart".to_string(),
        apns_timeout_secs: 10,
        jwt_cache_ttl_secs: 3000,
        device_tokens: vec!["deadbeef00112233".to_string()],
    };

    let notifier = ApnsNotifier::from_pem(cfg, &pem).unwrap();
    notifier
        .send_alert(
            [1, 2, 3, 4, 5, 6, 7, 8],
            AlertEvent::Fault(FaultCode::MidRunStall),
            TelemetrySnapshot {
                vbat_mv: 12_100,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let calls = captured.lock().await;
    assert_eq!(calls.len(), 1);
    let req = &calls[0];
    assert_eq!(req.token, "deadbeef00112233");
    assert_eq!(req.topic, "com.example.RemoteStart");
    assert_eq!(req.push_type, "alert");
    assert_eq!(req.priority, "10");
    assert!(req.body["aps"]["alert"]["title"].is_string());
    assert_eq!(req.body["aps"]["sound"], "default");
    assert_eq!(req.body["alert"]["type"], "Fault");

    // Verify the ES256 JWT signature and claims.
    let jwt = req
        .authorization
        .strip_prefix("bearer ")
        .expect("bearer prefix");
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);

    let header_json: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header_json["alg"], "ES256");
    assert_eq!(header_json["kid"], "KEY1234567");

    let claims_json: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims_json["iss"], "TEAM123456");
    assert!(claims_json["iat"].as_u64().unwrap() > 0);

    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let sig = P256Signature::from_slice(&sig_bytes).unwrap();
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    vk.verify(signing_input.as_bytes(), &sig).unwrap();
    drop(calls);

    // WarmupReady alert
    notifier
        .send_alert(
            [1, 2, 3, 4, 5, 6, 7, 8],
            AlertEvent::WarmupReady { coolant_c: 72 },
            TelemetrySnapshot {
                vbat_mv: 14_100,
                coolant_c: 72,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let calls = captured.lock().await;
    assert_eq!(calls.len(), 2);

    let warmup = &calls[1];
    assert_eq!(warmup.body["aps"]["alert"]["title"], "Ready to go");
    assert_eq!(
        warmup.body["aps"]["alert"]["body"],
        "The engine is warm at 72\u{a0}°C."
    );
    assert_eq!(warmup.body["alert"]["type"], "WarmupReady");
    assert_eq!(warmup.body["alert"]["coolant_c"], 72);

    server.abort();
}

#[tokio::test]
async fn maintenance_oil_change_and_extended_telemetry_fields() {
    let server_priv = [0x33u8; 32];
    let device_priv = [0x44u8; 32];
    let device_id = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
    let device_id_hex = encode_hex(&device_id);
    let bearer = "maintenance-test-token";

    let cfg = RelayConfig::new(server_priv);
    let server_pub = cfg.server_static_pub();
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&device_priv))
        .await;

    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        bearer.to_string(),
    )
    .await
    .unwrap();
    let base = format!("http://{}", http.local_addr());
    let client = reqwest::Client::new();

    // Unauthorized log-oil-change -> 401
    let res = client
        .post(format!(
            "{base}/v1/devices/{device_id_hex}/maintenance/log-oil-change"
        ))
        .json(&LogOilChangeRequest {
            odometer_km: 150_000,
            interval_km: None,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

    // Connect vehicle and push extended telemetry snapshot
    let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;

    let mut batch = TelemetryBatch::new(1);
    batch.push(TelemetrySnapshot {
        vbat_mv: 12_700,
        doors_ajar_mask: DoorMask::DRIVER | DoorMask::TRUNK_AJAR,
        flags: ValidityFlags::RANGE_ESTIMATED,
        cabin_c_x10: 215,
        flags2: ValidityFlags2::CABIN_VALID,
        range_km: 345,
        odometer_km: 158_500,
        coolant_c: 68,
        ..Default::default()
    });
    car.send(&Packet::TelemetryPush(batch)).await;
    let ack = car.recv(Duration::from_secs(2)).await;
    assert_eq!(ack, Some(Packet::BatchAck { batch_seq: 1 }));

    // The car may be a little further than its last report, but 185_500 is a typing mistake.
    for (odometer_km, status) in [
        (159_500, StatusCode::OK),
        (159_501, StatusCode::BAD_REQUEST),
        (185_500, StatusCode::BAD_REQUEST),
    ] {
        let res = client
            .post(format!(
                "{base}/v1/devices/{device_id_hex}/maintenance/log-oil-change"
            ))
            .bearer_auth(bearer)
            .json(&LogOilChangeRequest {
                odometer_km,
                interval_km: None,
            })
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "{odometer_km} km");
    }

    // Log oil change at 150_000 km with default 8_000 km interval -> due at 158_500 km
    let maint: MaintenanceDto = client
        .post(format!(
            "{base}/v1/devices/{device_id_hex}/maintenance/log-oil-change"
        ))
        .bearer_auth(bearer)
        .json(&LogOilChangeRequest {
            odometer_km: 150_000,
            interval_km: None,
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(maint.last_oil_change_km, Some(150_000));
    assert_eq!(maint.oil_interval_km, 8_000);
    assert_eq!(maint.km_since_oil_change, Some(8_500));
    assert!(maint.oil_change_due);

    // Verify /status includes extended telemetry and maintenance fields
    let status: DeviceShadowDto = client
        .get(format!("{base}/v1/devices/{device_id_hex}/status"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status.maintenance, maint);
    let snap = status.latest_snapshot.expect("snapshot present");
    assert_eq!(snap.range_km, Some(345));
    assert!(snap.range_estimated);
    assert_eq!(snap.odometer_km, Some(158_500));
    assert_eq!(snap.coolant_c, Some(68));
    assert_eq!(snap.cabin_c_x10, Some(215));
    assert!(snap.doors.driver);
    assert!(!snap.doors.passenger);
    assert!(!snap.doors.rear_left);
    assert!(!snap.doors.rear_right);
    assert!(snap.doors.trunk_ajar);
    assert!(!snap.needs_repair);

    // Log oil change at 158_500 km with custom 10_000 km interval -> not due
    let maint2: MaintenanceDto = client
        .post(format!(
            "{base}/v1/devices/{device_id_hex}/maintenance/log-oil-change"
        ))
        .bearer_auth(bearer)
        .json(&LogOilChangeRequest {
            odometer_km: 158_500,
            interval_km: Some(10_000),
        })
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(maint2.last_oil_change_km, Some(158_500));
    assert_eq!(maint2.oil_interval_km, 10_000);
    assert_eq!(maint2.km_since_oil_change, Some(0));
    assert!(!maint2.oil_change_due);

    http.shutdown();
    relay.shutdown().await;
}

#[tokio::test]
async fn fault_needs_repair_and_held_challenge_over_http() {
    let server_priv = [0x55u8; 32];
    let device_priv = [0x66u8; 32];
    let device_id = [0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28];
    let device_id_hex = encode_hex(&device_id);
    let bearer = "fault-test-token";

    let notifier = Arc::new(relay_server::RecordingAlertNotifier::new());
    let hold = Duration::from_millis(400);
    let cfg = RelayConfig::new(server_priv)
        .with_command_ttl(Duration::from_millis(150))
        .with_challenge_hold(hold)
        .with_alert_notifier(notifier.clone());
    let server_pub = cfg.server_static_pub();
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&device_priv))
        .await;
    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        bearer.to_string(),
    )
    .await
    .unwrap();
    let base = format!("http://{}", http.local_addr());
    let client = reqwest::Client::new();

    // The car is offline: the challenge waits out the hold, then 504 timeout_unknown.
    let started = std::time::Instant::now();
    let res = client
        .post(format!("{base}/v1/devices/{device_id_hex}/challenge"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(started.elapsed() >= hold);
    let body: serde_json::Value = res.json().await.unwrap();
    assert_eq!(body["error"], "timeout_unknown");

    let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;

    let mut ws_stream = TcpStream::connect(http.local_addr()).await.unwrap();
    let upgrade_req = format!(
        "GET /v1/devices/{device_id_hex}/ws HTTP/1.1\r\n\
         Host: {}\r\n\
         Authorization: Bearer {bearer}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n",
        http.local_addr()
    );
    ws_stream.write_all(upgrade_req.as_bytes()).await.unwrap();
    let mut resp_buf = Vec::new();
    let mut byte = [0u8; 1];
    while !resp_buf.ends_with(b"\r\n\r\n") {
        ws_stream.read_exact(&mut byte).await.unwrap();
        resp_buf.push(byte[0]);
    }
    assert!(String::from_utf8(resp_buf)
        .unwrap()
        .starts_with("HTTP/1.1 101"));

    // A latched fault: StartStuck (code 10).
    let snapshot = TelemetrySnapshot {
        vbat_mv: 12_400,
        flags2: ValidityFlags2::FAULT_LATCHED,
        ..Default::default()
    };
    car.send(&Packet::AlertPush {
        alert_seq: 1,
        boot_id: 1,
        age_s: 0,
        alert: AlertEvent::Fault(FaultCode::StartStuck),
        snapshot,
    })
    .await;
    let ack = car.recv(Duration::from_secs(2)).await;
    assert_eq!(ack, Some(Packet::AlertAck { alert_seq: 1 }));

    let recorded = notifier.snapshot().await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].1, AlertEvent::Fault(FaultCode::StartStuck));

    let ws_msg = tokio::time::timeout(Duration::from_secs(2), read_ws_text_frame(&mut ws_stream))
        .await
        .unwrap();
    let ev: serde_json::Value = serde_json::from_str(&ws_msg).unwrap();
    assert_eq!(ev["type"], "alert");
    assert_eq!(ev["alert"]["kind"], "fault");
    assert_eq!(ev["alert"]["fault"], "StartStuck");
    assert_eq!(ev["snapshot"]["needs_repair"], true);
    assert!(ev["snapshot"].get("panic_active").is_none());
    assert!(ev["snapshot"].get("cabin_rh_pct").is_none());

    let status: DeviceShadowDto = client
        .get(format!("{base}/v1/devices/{device_id_hex}/status"))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let snap = status.latest_snapshot.expect("snapshot present");
    assert!(snap.needs_repair);

    // A command aborted by a fault serializes the same name.
    let outcome = CommandOutcomeDto::from(CommandOutcome::FaultAborted(FaultCode::StartStuck));
    assert_eq!(
        serde_json::to_value(&outcome).unwrap(),
        serde_json::json!({ "status": "fault_aborted", "fault": "StartStuck" })
    );

    http.shutdown();
    relay.shutdown().await;
}

/// Device offline log ingest (`LogPush`/`LogAck`) and durable alert dedup over the real UDP path.
mod device_log_ingest {
    use super::*;
    use crate::common::{data_dir, start, telemetry, CAR as DEV};
    use relay_server::device_log::TimeSource;
    use relay_server::RecordingAlertNotifier;
    use rstart_proto::{GpsFix, LogAck, LogBody, LogChunk, LogEvent, LogRecord, LogStream};

    const SERVER_PRIV: [u8; 32] = [0x11; 32];
    const ANCHOR_UTC: u32 = 1_700_000_000;

    fn now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    impl Car {
        /// Sends `chunk` and returns the `LogAck`.
        async fn push(&mut self, chunk: LogChunk) -> LogAck {
            self.send(&Packet::LogPush(chunk)).await;
            match self.recv(Duration::from_secs(2)).await {
                Some(Packet::LogAck(ack)) => ack,
                other => panic!("expected LogAck, got {other:?}"),
            }
        }
    }

    fn rec(seq: u32, boot_id: u16, mono_s: u32, body: LogBody) -> LogRecord {
        LogRecord {
            seq,
            boot_id,
            mono_s,
            body,
        }
    }

    fn telem(vbat_mv: u16) -> LogBody {
        LogBody::Telem(TelemetrySnapshot {
            vbat_mv,
            ..Default::default()
        })
    }

    fn chunk(boot_id: u16, mono_now_s: u32, prev: u32, recs: &[LogRecord]) -> LogChunk {
        let mut c = LogChunk::new(boot_id, mono_now_s, prev);
        for r in recs {
            c.push(r).unwrap();
        }
        c
    }

    fn ack(acked: u32, gap: bool) -> LogAck {
        LogAck {
            stream: LogStream::Records,
            acked_through_seq: acked,
            gap_hint: gap,
        }
    }

    fn alert_push(alert_seq: u32, age_s: u32, vbat_mv: u16) -> Packet {
        Packet::AlertPush {
            alert_seq,
            boot_id: (alert_seq >> 16) as u16,
            age_s,
            alert: AlertEvent::LowBatteryWarning { vbat_mv },
            snapshot: TelemetrySnapshot {
                vbat_mv,
                ..Default::default()
            },
        }
    }

    /// The car's telemetry arrives in log chunks: fresh records move the Lock Screen, a backlog
    /// uploaded late does not.
    #[tokio::test]
    async fn only_live_log_records_drive_the_live_activity() {
        let notifier = std::sync::Arc::new(relay_server::RecordingAlertNotifier::new());
        let cfg = RelayConfig::new([0x11; 32]).with_alert_notifier(notifier.clone());
        let (relay, mut car) = start(cfg).await;
        relay
            .register_push_token(
                DEV,
                relay_server::push_tokens::PushTokenKind::LiveActivity,
                &"ab".repeat(32),
            )
            .await
            .unwrap();
        let running = LogBody::Telem(TelemetrySnapshot {
            vehicle_state: rstart_proto::VehicleState::RemoteRunning { remaining_s: 900 },
            ..Default::default()
        });
        // Taken an hour before the upload.
        car.push(chunk(1, 4_000, 0, &[rec(1, 1, 400, running)]))
            .await;
        assert!(notifier.live_activities().await.is_empty());
        car.push(chunk(1, 4_100, 1, &[rec(2, 1, 4_095, running)]))
            .await;
        assert_eq!(notifier.live_activities().await.len(), 1);
        relay.shutdown().await;
    }

    /// A stalled engine reports itself parked; only the alert says what happened.
    #[tokio::test]
    async fn a_stall_alert_names_the_live_activitys_end() {
        let notifier = std::sync::Arc::new(relay_server::RecordingAlertNotifier::new());
        let cfg = RelayConfig::new([0x11; 32]).with_alert_notifier(notifier.clone());
        let (relay, mut car) = start(cfg).await;
        relay
            .register_push_token(
                DEV,
                relay_server::push_tokens::PushTokenKind::LiveActivity,
                &"ab".repeat(32),
            )
            .await
            .unwrap();
        let running = TelemetrySnapshot {
            vehicle_state: rstart_proto::VehicleState::RemoteRunning { remaining_s: 900 },
            ..Default::default()
        };
        relay.receive(DEV, telemetry(1, running)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::BatchAck { batch_seq: 1 })
        );
        car.send(&Packet::AlertPush {
            alert_seq: 1,
            boot_id: 1,
            age_s: 0,
            alert: AlertEvent::Fault(FaultCode::MidRunStall),
            snapshot: TelemetrySnapshot::default(),
        })
        .await;
        assert!(matches!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { .. })
        ));
        let pushes = notifier.live_activities().await;
        let end = serde_json::to_value(&pushes.last().unwrap().2.content_state).unwrap();
        assert_eq!(end["phase"]["ended"]["_0"], "stalled");
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn log_push_cursor_rules_gaps_probe_and_time_placement() {
        let (relay, mut car) = start(RelayConfig::new(SERVER_PRIV)).await;

        // Empty chunk is a cursor probe.
        assert_eq!(car.push(chunk(3, 1000, 0, &[])).await, ack(0, false));

        // In order, with a seq gap (3, 4 evicted on the device). Same-boot record placed by
        // receipt, other boot without anchor unsynced, anchor at its own UTC.
        let a = chunk(
            3,
            1000,
            0,
            &[
                rec(1, 3, 900, telem(12_345)),
                rec(2, 2, 50, LogBody::Event(LogEvent::IgnitionOn)),
                rec(
                    5,
                    1,
                    10,
                    LogBody::Event(LogEvent::Anchor {
                        utc_unix: ANCHOR_UTC,
                    }),
                ),
            ],
        );
        let t0 = now();
        assert_eq!(car.push(a).await, ack(5, false));
        assert_eq!(relay.log_cursor(DEV).await, 5);
        let e = relay.log_entries(DEV).await;
        assert_eq!(e.iter().map(|x| x.seq).collect::<Vec<_>>(), vec![1, 2, 5]);
        assert_eq!(e[0].time_source, TimeSource::Receipt);
        let u = e[0].unix.unwrap();
        assert!(
            (t0 - 100 - 2..=t0 - 100 + 2).contains(&u),
            "receipt placement {u} vs {t0}"
        );
        assert_eq!(e[1].time_source, TimeSource::Unsynced);
        assert_eq!(e[1].unix, None);
        assert_eq!(e[1].event.as_deref(), Some("ignition_on"));
        assert_eq!(e[2].unix, Some(i64::from(ANCHOR_UTC)));
        assert_eq!(e[0].record().unwrap().body, telem(12_345));
        // The log's telemetry became the current snapshot (none was held).
        let shadow = relay.shadow_state(DEV).await.unwrap();
        assert_eq!(shadow.latest_snapshot.unwrap().vbat_mv, 12_345);

        // Duplicate chunk: re-acked, nothing stored twice.
        assert_eq!(car.push(a).await, ack(5, false));
        assert_eq!(relay.log_entries(DEV).await.len(), 3);

        // prev_last_seq below the cursor: records above the cursor are not accepted either.
        let stale = chunk(
            3,
            1000,
            3,
            &[rec(4, 3, 950, telem(1)), rec(6, 3, 960, telem(1))],
        );
        assert_eq!(car.push(stale).await, ack(5, false));
        assert_eq!(relay.log_entries(DEV).await.len(), 3);

        // Next chunk: old-boot record placed through the stored anchor; a same-boot record
        // claiming a mono time after the chunk's is unsynced (boot 3 has no anchor).
        let c = chunk(
            3,
            1000,
            5,
            &[
                rec(
                    6,
                    1,
                    110,
                    LogBody::Fix(GpsFix {
                        lat_e7: 446_476_000,
                        lon_e7: -635_806_000,
                        accuracy_m: 5,
                        age_s: 0,
                    }),
                ),
                rec(7, 3, 2000, telem(2)),
            ],
        );
        assert_eq!(car.push(c).await, ack(7, false));
        let e = relay.log_entries(DEV).await;
        assert_eq!(e[3].seq, 6);
        assert_eq!(e[3].time_source, TimeSource::Anchor);
        assert_eq!(e[3].unix, Some(i64::from(ANCHOR_UTC) + 100));
        assert_eq!(e[4].time_source, TimeSource::Unsynced);

        // A live snapshot is newer than an older log record, which must not replace it.
        let mut batch = TelemetryBatch::new(9);
        batch.push(TelemetrySnapshot {
            vbat_mv: 12_600,
            ..Default::default()
        });
        car.send(&Packet::TelemetryPush(batch)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::BatchAck { batch_seq: 9 })
        );
        assert_eq!(
            car.push(chunk(3, 1000, 7, &[rec(8, 3, 500, telem(11_000))]))
                .await,
            ack(8, false)
        );
        let shadow = relay.shadow_state(DEV).await.unwrap();
        assert_eq!(shadow.latest_snapshot.unwrap().vbat_mv, 12_600);

        // prev_last_seq above the cursor: the relay lost data; accept with gap_hint.
        assert_eq!(
            car.push(chunk(3, 1000, 20, &[rec(21, 3, 990, telem(3))]))
                .await,
            ack(21, true)
        );
        assert_eq!(relay.log_entries(DEV).await.last().unwrap().seq, 21);
        assert_eq!(car.push(chunk(3, 1000, 21, &[])).await, ack(21, false));

        relay.shutdown().await;
    }

    #[tokio::test]
    async fn restart_keeps_cursor_anchors_and_alert_dedup() {
        let dir = data_dir("devlog-restart");
        let alert_seq = (4u32 << 16) | 1;
        {
            let notifier = Arc::new(RecordingAlertNotifier::new());
            let cfg = RelayConfig::new(SERVER_PRIV)
                .with_data_dir(&dir)
                .with_alert_notifier(notifier.clone());
            let (relay, mut car) = start(cfg).await;
            let a = chunk(
                4,
                100,
                0,
                &[
                    rec(
                        1,
                        4,
                        10,
                        LogBody::Event(LogEvent::Anchor {
                            utc_unix: ANCHOR_UTC,
                        }),
                    ),
                    rec(2, 4, 20, telem(12_000)),
                    rec(3, 4, 30, LogBody::Event(LogEvent::IgnitionOff)),
                ],
            );
            assert_eq!(car.push(a).await, ack(3, false));
            car.send(&alert_push(alert_seq, 0, 11_900)).await;
            assert_eq!(
                car.recv(Duration::from_secs(2)).await,
                Some(Packet::AlertAck { alert_seq })
            );
            assert_eq!(notifier.snapshot().await.len(), 1);
            relay.shutdown().await;
        }

        let notifier = Arc::new(RecordingAlertNotifier::new());
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_data_dir(&dir)
            .with_alert_notifier(notifier.clone());
        let (relay, mut car) = start(cfg).await;
        assert_eq!(relay.log_cursor(DEV).await, 3);
        assert_eq!(relay.log_entries(DEV).await.len(), 3);
        assert_eq!(relay.log_alerts(DEV).await.len(), 1);
        assert_eq!(car.push(chunk(5, 5, 0, &[])).await, ack(3, false));

        // The device re-sends the alert it never saw acked: acked, not notified again.
        car.send(&alert_push(alert_seq, 7200, 11_900)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq })
        );
        assert!(notifier.snapshot().await.is_empty());
        assert_eq!(relay.log_alerts(DEV).await.len(), 1);

        // A record of the previous boot (4) is placed through the persisted anchor.
        assert_eq!(
            car.push(chunk(5, 5, 3, &[rec(4, 4, 70, telem(1))])).await,
            ack(4, false)
        );
        let last = relay.log_entries(DEV).await.pop().unwrap();
        assert_eq!(last.unix, Some(i64::from(ANCHOR_UTC) + 60));
        assert_eq!(last.time_source, TimeSource::Anchor);

        // A new alert is still notified.
        let next = (5u32 << 16) | 1;
        car.send(&alert_push(next, 0, 11_800)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq: next })
        );
        assert_eq!(notifier.snapshot().await.len(), 1);

        relay.shutdown().await;
        // One cursor line per accepted chunk; probes and stale chunks write nothing.
        drop(relay);
        let cursors = std::fs::read_to_string(dir.join("log_cursors.jsonl")).unwrap();
        assert_eq!(cursors.lines().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_failure_sends_no_ack() {
        let dir = data_dir("devlog-wfail");
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_data_dir(&dir)
            .with_alert_notifier(notifier.clone());
        let (relay, mut car) = start(cfg).await;
        // A directory where the file should be makes every append fail.
        std::fs::create_dir_all(dir.join("log_records.jsonl")).unwrap();
        std::fs::create_dir_all(dir.join("log_alerts.jsonl")).unwrap();

        let a = chunk(1, 100, 0, &[rec(1, 1, 50, telem(12_000))]);
        car.send(&Packet::LogPush(a)).await;
        assert_eq!(car.recv(Duration::from_millis(400)).await, None);
        assert_eq!(relay.log_cursor(DEV).await, 0);
        let alert_seq = (1u32 << 16) | 1;
        car.send(&alert_push(alert_seq, 0, 11_900)).await;
        assert_eq!(car.recv(Duration::from_millis(400)).await, None);
        assert!(notifier.snapshot().await.is_empty());

        // Storage recovers: the retries are stored, acked and notified once.
        std::fs::remove_dir(dir.join("log_records.jsonl")).unwrap();
        std::fs::remove_dir(dir.join("log_alerts.jsonl")).unwrap();
        assert_eq!(car.push(a).await, ack(1, false));
        car.send(&alert_push(alert_seq, 0, 11_900)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq })
        );
        assert_eq!(notifier.snapshot().await.len(), 1);

        relay.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn late_alert_raised_unix_on_websocket() {
        let bearer = "devlog-test-token-1234";
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let (relay, mut car) =
            start(RelayConfig::new(SERVER_PRIV).with_alert_notifier(notifier.clone())).await;
        let http = spawn_http_api(
            "127.0.0.1:0".parse().unwrap(),
            relay.clone(),
            bearer.to_string(),
        )
        .await
        .unwrap();
        let hex = encode_hex(&DEV);
        let mut ws = TcpStream::connect(http.local_addr()).await.unwrap();
        let req = format!(
            "GET /v1/devices/{hex}/ws HTTP/1.1\r\n\
             Host: {}\r\n\
             Authorization: Bearer {bearer}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n",
            http.local_addr()
        );
        ws.write_all(req.as_bytes()).await.unwrap();
        let mut hdr = Vec::new();
        let mut b = [0u8; 1];
        while !hdr.ends_with(b"\r\n\r\n") {
            ws.read_exact(&mut b).await.unwrap();
            hdr.push(b[0]);
        }
        assert!(String::from_utf8(hdr).unwrap().starts_with("HTTP/1.1 101"));

        async fn next_alert(ws: &mut TcpStream) -> Option<u64> {
            let text = tokio::time::timeout(Duration::from_secs(2), read_ws_text_frame(ws))
                .await
                .expect("ws frame");
            match serde_json::from_str::<WsEventDto>(&text).unwrap() {
                WsEventDto::Alert { raised_unix, .. } => raised_unix,
                other => panic!("expected alert, got {other:?}"),
            }
        }

        // Raised an hour ago, replayed now.
        let t0 = now() as u64;
        let s1 = (2u32 << 16) | 1;
        car.send(&alert_push(s1, 3600, 11_700)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq: s1 })
        );
        let r = next_alert(&mut ws).await.expect("placed");
        assert!(
            (t0 - 3600 - 2..=t0 - 3600 + 2).contains(&r),
            "raised {r} vs {t0}"
        );

        // Unknown age.
        let s2 = (2u32 << 16) | 2;
        car.send(&alert_push(s2, u32::MAX, 11_600)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq: s2 })
        );
        assert_eq!(next_alert(&mut ws).await, None);

        // Live.
        let s3 = (2u32 << 16) | 3;
        car.send(&alert_push(s3, 0, 11_500)).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq: s3 })
        );
        let r = next_alert(&mut ws).await.expect("placed");
        assert!(r.abs_diff(now() as u64) <= 2);
        // Only the live alert is pushed; the hour-old and unknown-age replays reached the
        // WebSocket above but not APNs.
        let pushed = notifier.snapshot().await;
        assert_eq!(pushed.len(), 1);
        assert_eq!(
            pushed[0].1,
            AlertEvent::LowBatteryWarning { vbat_mv: 11_500 }
        );
        assert_eq!(relay.log_alerts(DEV).await.len(), 3);

        // The old replayed alert did not displace newer state; the live one did.
        let shadow = relay.shadow_state(DEV).await.unwrap();
        assert_eq!(shadow.latest_snapshot.unwrap().vbat_mv, 11_500);

        http.shutdown();
        relay.shutdown().await;
    }

    fn refuel(alert_seq: u32, age_s: u32) -> Packet {
        Packet::AlertPush {
            alert_seq,
            boot_id: (alert_seq >> 16) as u16,
            age_s,
            alert: AlertEvent::RefuelDetected {
                pct_before_x2: 40,
                pct_after_x2: 160,
                location: None,
            },
            snapshot: TelemetrySnapshot::default(),
        }
    }

    async fn send_acked(car: &mut Car, pkt: Packet) {
        let Packet::AlertPush { alert_seq, .. } = pkt else {
            unreachable!()
        };
        car.send(&pkt).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq })
        );
    }

    #[tokio::test]
    async fn replayed_refuel_is_stamped_with_raised_time() {
        let (relay, mut car) = start(RelayConfig::new(SERVER_PRIV)).await;
        let t0 = now();
        send_acked(&mut car, refuel((6 << 16) | 1, 7200)).await;
        // Same gauge change raised now: two hours apart, so a separate fill-up.
        send_acked(&mut car, refuel((6 << 16) | 2, 0)).await;
        // Unknown age falls back to receipt time, which is a near-duplicate of the live one.
        send_acked(&mut car, refuel((6 << 16) | 3, u32::MAX)).await;
        let (views, _, _) = relay.refuel_views(DEV).await;
        assert_eq!(views.len(), 2);
        let d0 = views[0].entry.detected_unix;
        assert!(
            (t0 - 7200 - 2..=t0 - 7200 + 2).contains(&d0),
            "detected {d0} vs {t0}"
        );
        assert!((views[1].entry.detected_unix - t0).abs() <= 2);
        relay.shutdown().await;
    }
}
