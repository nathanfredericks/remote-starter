//! Requests with a value that cannot be right: 400 with a reason, as API.md says, and no change.
//! For a car that is not registered: 404.

use relay_server::api::spawn_http_api;
use relay_server::config::encode_hex;
use relay_server::{spawn_relay, RelayConfig, RelayHandle};
use reqwest::header::CONTENT_TYPE;
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{json, Value};

const CAR: [u8; 8] = [0x33; 8];
const TOKEN: &str = "token";

/// A relay with one car, and what a request to one of the car's routes starts with.
async fn start() -> (RelayHandle, impl Fn(Method, &str) -> RequestBuilder) {
    start_for(encode_hex(&CAR)).await
}

/// As [`start`], with requests that name the car `id`.
async fn start_for(id: String) -> (RelayHandle, impl Fn(Method, &str) -> RequestBuilder) {
    let any = "127.0.0.1:0".parse().unwrap();
    let relay = spawn_relay(any, RelayConfig::new([0x11; 32]))
        .await
        .unwrap();
    relay.register_device(CAR, [0x22; 32]).await;
    let http = spawn_http_api(any, relay.clone(), TOKEN.into())
        .await
        .unwrap();
    let base = format!("http://{}/v1/devices/{id}", http.local_addr());
    let client = Client::new();
    let request = move |method, path: &str| {
        // The API runs as long as its handle.
        let _http = &http;
        client
            .request(method, format!("{base}/{path}"))
            .bearer_auth(TOKEN)
    };
    (relay, request)
}

/// Sends `request` and returns the reason in the answer, which must be a documented `status`.
async fn refusal(status: u16, request: RequestBuilder) -> String {
    let response = request.send().await.unwrap();
    let (url, given) = (response.url().clone(), response.status());
    let body = response.text().await.unwrap();
    assert_eq!(given, status, "{url}: {body}");
    let body: Value = serde_json::from_str(&body).unwrap_or_else(|_| panic!("{url}: {body}"));
    body["error"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_request_that_does_not_fit_the_route_gets_the_documented_answer() {
    let (_relay, request) = start().await;
    let json = |method, path, body: &str| {
        request(method, path)
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string())
    };
    let too_large = " ".repeat(2 * 1024 * 1024 + 1);
    for (bad, reason) in [
        (
            json(Method::PUT, "settings", r#"{"unlocked_reminder_min": 300}"#),
            "300",
        ),
        (
            json(Method::PATCH, "refuels/1", r#"{"actual_litres_ml": -1}"#),
            "-1",
        ),
        (json(Method::POST, "command", "{}"), "req_id"),
        (json(Method::PUT, "push-token", "{"), "JSON"),
        (json(Method::PUT, "settings", &too_large), "length limit"),
        (request(Method::PUT, "settings").body("{}"), "Content-Type"),
        (request(Method::GET, "trips?from=abc"), "from"),
        (request(Method::GET, "distance-history?to=abc"), "to"),
        (request(Method::DELETE, "refuels/abc"), "abc"),
    ] {
        let given = refusal(400, bad).await;
        assert!(given.contains(reason), "{given}");
    }
}

#[tokio::test]
async fn an_oil_change_that_would_break_the_reminder_is_refused() {
    let (relay, request) = start().await;
    let log = |body: Value| request(Method::POST, "maintenance/log-oil-change").json(&body);
    let before = relay.maintenance(CAR).await;
    for (bad, field) in [
        (
            json!({"odometer_km": 150_000, "interval_km": 0}),
            "interval_km",
        ),
        (
            json!({"odometer_km": 150_000, "interval_km": 100_001}),
            "interval_km",
        ),
        (json!({"odometer_km": 2_000_001}), "odometer_km"),
    ] {
        assert!(
            refusal(400, log(bad.clone())).await.contains(field),
            "{bad}"
        );
    }
    assert_eq!(relay.maintenance(CAR).await, before);
    for good in [
        json!({"odometer_km": 0, "interval_km": 1}),
        json!({"odometer_km": 2_000_000, "interval_km": 100_000}),
    ] {
        assert_eq!(log(good).send().await.unwrap().status(), 200);
    }
}

#[tokio::test]
async fn every_question_about_an_unknown_car_is_refused() {
    for (id, status, reason) in [
        ("4444444444444444", 404, "device not found"),
        ("zz", 400, "invalid device_id"),
    ] {
        let (_relay, request) = start_for(id.to_string()).await;
        for path in [
            "status",
            "maintenance",
            "settings",
            "trips",
            "distance-history",
            "refuels",
            "fuel-prices",
            "fuel-inventory",
            "fuel-inventory/history",
            "idle-sessions",
        ] {
            let given = refusal(status, request(Method::GET, path)).await;
            assert!(given.starts_with(reason), "{path}: {given}");
        }
    }
}
