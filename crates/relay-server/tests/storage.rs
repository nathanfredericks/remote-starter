//! What the relay does when its data files cannot be written or read.

mod common;

use std::fs::File;

use common::program::{Relay, CAR_ID};
use common::{data_dir, CAR};
use relay_server::api::spawn_http_api;
use relay_server::config::encode_hex;
use relay_server::push_tokens::PushTokenKind;
use relay_server::{spawn_relay, RelayConfig};
use serde_json::{json, Value};

const TOKEN: &str = "storage-test";

#[tokio::test]
async fn a_change_that_cannot_be_written_is_refused_and_not_kept() {
    let dir = data_dir("refused");
    let cfg = RelayConfig::new([0x11; 32]).with_data_dir(&dir);
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay.register_device(CAR, [0x22; 32]).await;
    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), TOKEN.into())
        .await
        .unwrap();
    let base = format!(
        "http://{}/v1/devices/{}",
        http.local_addr(),
        encode_hex(&CAR)
    );
    let client = reqwest::Client::new();
    let settings_before = relay.settings(CAR).await;
    let maintenance_before = relay.maintenance(CAR).await;

    // A directory in the file's place makes every append fail.
    for file in ["settings", "maintenance", "push_tokens"] {
        std::fs::create_dir(dir.join(format!("{file}.jsonl"))).unwrap();
    }
    for request in [
        client
            .put(format!("{base}/settings"))
            .json(&json!({"unlocked_reminder_min": 10})),
        client
            .post(format!("{base}/maintenance/log-oil-change"))
            .json(&json!({"odometer_km": 123_456, "interval_km": 6_000})),
        client
            .put(format!("{base}/push-token"))
            .json(&json!({"token_hex": "ab".repeat(32)})),
    ] {
        let response = request.bearer_auth(TOKEN).send().await.unwrap();
        let path = response.url().path().to_string();
        assert_eq!(response.status(), 500, "{path}");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body, json!({"error": "Storage failed"}), "{path}");
    }

    assert_eq!(relay.settings(CAR).await, settings_before);
    assert_eq!(relay.maintenance(CAR).await, maintenance_before);
    assert!(relay
        .push_tokens()
        .tokens(CAR, PushTokenKind::Alert)
        .is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The app only says that it did not work, so the log must say which file and why.
#[tokio::test]
async fn a_change_to_a_fill_up_that_cannot_be_written_is_logged() {
    let dir = data_dir("fill-up-log");
    let log = File::create(dir.join("log")).unwrap();
    let relay = Relay::start(&dir, Value::Null, log.into()).await;
    let base = format!(
        "http://{}/v1/devices/{}/refuels",
        relay.http,
        encode_hex(&CAR_ID)
    );
    let client = reqwest::Client::new();
    let enter = |id: u8| {
        client.post(&base).json(&json!({
            "detected_unix": 1_700_000_000,
            "actual_litres_ml": 10_300,
            "request_id": format!("671fb0dd-477d-4459-b0f2-{id:012}"),
        }))
    };
    let entered = enter(1).bearer_auth("token").send().await.unwrap();
    let entered: Value = entered.error_for_status().unwrap().json().await.unwrap();
    let fill_up = format!("{base}/{}", entered["refuel_id"]);

    let correction = json!({"actual_litres_ml": 10_400});
    for (file, request) in [
        ("manual_refuels.jsonl", enter(2)),
        (
            "refuel_edits.jsonl",
            client.patch(&fill_up).json(&correction),
        ),
        ("removed_refuels.jsonl", client.delete(&fill_up)),
    ] {
        // A directory in the file's place makes every append fail.
        let path = dir.join("data").join(file);
        let _ = std::fs::remove_file(&path);
        std::fs::create_dir(&path).unwrap();
        let response = request.bearer_auth("token").send().await.unwrap();
        assert_eq!(response.status(), 500, "{file}");
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        assert_eq!(log.matches(file).count(), 1, "{file} in {log:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn the_relay_does_not_start_with_a_data_file_it_cannot_read() {
    for file in ["refuels", "idle", "log_alerts", "push_tokens", "handshakes"] {
        let dir = data_dir(&format!("unreadable-{file}"));
        std::fs::create_dir(dir.join(format!("{file}.jsonl"))).unwrap();
        let cfg = RelayConfig::new([0x11; 32]).with_data_dir(&dir);
        let error = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .err()
            .unwrap_or_else(|| panic!("started without {file}.jsonl"))
            .to_string();
        assert!(error.contains(&format!("{file}.jsonl")), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
