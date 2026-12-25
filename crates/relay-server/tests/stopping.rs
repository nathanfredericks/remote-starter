//! How the relay ends: when one of its servers dies, and when it is asked to stop.

mod common;

use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::routing::post;
use axum::Router;
use common::program::{Relay, CAR_ID, CAR_KEY, LIMIT, RELAY_KEY};
use common::{data_dir, Car};
use p256::ecdsa::SigningKey;
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use relay_server::api::{
    encode_authenticated_command, CommandOutcomeDto, CommandRequest, CommandResponse,
};
use relay_server::config::encode_hex;
use relay_server::{spawn_relay, AlertNotifier, RelayConfig};
use rstart_proto::{
    x25519_public_from_secret, AlertEvent, AuthenticatedCommand, Command, CommandOutcome, Packet,
    SignedCommandPayload, TelemetrySnapshot,
};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::timeout;

async fn connect(relay: SocketAddr) -> Car {
    let relay_key = x25519_public_from_secret(&RELAY_KEY);
    Car::connect(relay, relay_key, CAR_ID, CAR_KEY).await
}

fn alert() -> Packet {
    Packet::AlertPush {
        alert_seq: 1,
        boot_id: 0,
        age_s: 0,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    }
}

struct PanickingNotifier;

impl AlertNotifier for PanickingNotifier {
    fn on_alert(&self, _: [u8; 8], _: AlertEvent, _: TelemetrySnapshot) {
        panic!("a bug in the code that handles a datagram");
    }
}

#[tokio::test]
async fn a_panic_while_handling_a_datagram_is_noticed() {
    let cfg = RelayConfig::new(RELAY_KEY).with_alert_notifier(Arc::new(PanickingNotifier));
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(CAR_ID, x25519_public_from_secret(&CAR_KEY))
        .await;
    let mut car = connect(relay.local_addr()).await;
    assert!(timeout(Duration::from_millis(50), relay.stopped())
        .await
        .is_err());
    car.send(&alert()).await;
    timeout(LIMIT, relay.stopped())
        .await
        .expect("the end of the UDP task is not noticed");
}

/// APNs is slow to answer when the program is told to stop.
#[tokio::test]
async fn sigterm_lets_a_push_in_progress_finish() {
    let (asked, answered) = (Arc::new(Notify::new()), Arc::new(AtomicBool::new(false)));
    let push = {
        let (asked, answered) = (asked.clone(), answered.clone());
        move || async move {
            asked.notify_one();
            tokio::time::sleep(Duration::from_millis(500)).await;
            // Not reached when the relay hangs up first.
            answered.store(true, Ordering::SeqCst);
        }
    };
    let apns = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let apns_url = format!("http://{}", apns.local_addr().unwrap());
    let app = Router::new().route("/3/device/{token}", post(push));
    tokio::spawn(async move { axum::serve(apns, app).await });

    let dir = data_dir("push-in-progress");
    let apns_key = SigningKey::from_slice(&[0x55; 32]).unwrap();
    std::fs::write(
        dir.join("key.p8"),
        apns_key.to_pkcs8_pem(LineEnding::LF).unwrap(),
    )
    .unwrap();
    let apns = json!({
        "endpoint_override": apns_url,
        "sandbox": true,
        "team_id": "TEAM123456",
        "key_id": "KEY1234567",
        "p8_pem_path": dir.join("key.p8"),
        "bundle_id": "com.example.RemoteStart",
        "device_tokens": ["ab".repeat(32)],
    });
    let relay = Relay::start(&dir, apns, Stdio::inherit()).await;
    connect(relay.udp).await.send(&alert()).await;
    timeout(LIMIT, asked.notified()).await.expect("no push");

    relay.terminate().await;
    let status = relay.ended().await;
    assert!(status.success(), "{status}");
    assert!(answered.load(Ordering::SeqCst), "the push was cut off");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The car has the command, but has not answered yet, when the program is told to stop.
#[tokio::test]
async fn sigterm_lets_a_command_in_progress_finish() {
    let dir = data_dir("command-in-progress");
    let relay = Relay::start(&dir, Value::Null, Stdio::inherit()).await;
    let mut car = connect(relay.udp).await;
    let command = AuthenticatedCommand {
        payload: SignedCommandPayload {
            device_id: CAR_ID,
            challenge_nonce: [0; 16],
            monotonic_counter: 1,
            command: Command::Lock,
        },
        signature: [0; 64],
    };
    let request = reqwest::Client::new()
        .post(format!(
            "http://{}/v1/devices/{}/command",
            relay.http,
            encode_hex(&CAR_ID)
        ))
        .bearer_auth("token")
        .json(&CommandRequest {
            req_id: 1,
            authenticated_command_hex: encode_hex(&encode_authenticated_command(&command)),
        });
    let response = tokio::spawn(request.send());
    let Some(Packet::CommandExec { req_id, .. }) = car.recv(LIMIT).await else {
        panic!("no command");
    };

    relay.terminate().await;
    let stopping = async {
        while TcpStream::connect(relay.http).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(LIMIT, stopping)
        .await
        .expect("still taking requests");
    car.send(&Packet::CommandResult {
        req_id,
        outcome: CommandOutcome::Confirmed,
        snapshot: TelemetrySnapshot::default(),
    })
    .await;

    let response = response.await.unwrap().expect("the command was cut off");
    let result: CommandResponse = response.error_for_status().unwrap().json().await.unwrap();
    assert!(matches!(result.outcome, CommandOutcomeDto::Confirmed));
    let status = relay.ended().await;
    assert!(status.success(), "{status}");
    std::fs::remove_dir_all(dir).unwrap();
}
