//! End-to-end checks for trips, fill-ups, prices, settings, maintenance and the new WebSocket
//! events, driven through real UDP (Noise-IK) and HTTP/WebSocket. Offline: prices come from the
//! saved NSERB fixture.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{alert, data_dir, start, telemetry, Car, CAR};
use relay_server::api::{spawn_http_api, FuelPricesDto, RefuelsResponse, TripsResponse};
use relay_server::config::encode_hex;
use relay_server::prices::{date_to_unix, parse_nserb};
use relay_server::records::RefuelView;
use relay_server::settings::Settings;
use relay_server::weather::Weather;
use relay_server::{spawn_relay, RecordingAlertNotifier, RelayConfig};
use rstart_proto::{
    x25519_public_from_secret, AlertEvent, FuelMethod, GpsFix, Packet, ParkSource,
    TelemetrySnapshot, TripRecord, UNKNOWN_FUEL_X2,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const NSERB_HTML: &str = include_str!("fixtures/nserb-sample.html");
const TOKEN: &str = "feature-test-token";

async fn read_ws_json(stream: &mut TcpStream) -> serde_json::Value {
    let mut hdr = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut hdr))
        .await
        .expect("ws frame")
        .unwrap();
    assert_eq!(hdr[0] & 0x0f, 0x01, "expected text frame");
    let len = match hdr[1] & 0x7f {
        126 => {
            let mut e = [0u8; 2];
            stream.read_exact(&mut e).await.unwrap();
            usize::from(u16::from_be_bytes(e))
        }
        127 => {
            let mut e = [0u8; 8];
            stream.read_exact(&mut e).await.unwrap();
            u64::from_be_bytes(e) as usize
        }
        n => usize::from(n),
    };
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.unwrap();
    serde_json::from_slice(&payload).unwrap()
}

async fn ws_next_of_type(stream: &mut TcpStream, ty: &str) -> serde_json::Value {
    for _ in 0..10 {
        let v = read_ws_json(stream).await;
        if v["type"] == ty {
            return v;
        }
    }
    panic!("no {ty} event");
}

fn fix(lat_e7: i32, lon_e7: i32, age_s: u16) -> GpsFix {
    GpsFix {
        lat_e7,
        lon_e7,
        accuracy_m: 5,
        age_s,
    }
}

/// The fuel gauge rises now. The car reports it with this alert number.
fn fill_up(alert_seq: u32, pct_before_x2: u8, pct_after_x2: u8) -> Packet {
    let filled = AlertEvent::RefuelDetected {
        pct_before_x2,
        pct_after_x2,
        location: None,
    };
    alert(alert_seq, 0, filled, TelemetrySnapshot::default())
}

fn gauge_at(fuel_pct_x2: u8) -> TelemetrySnapshot {
    TelemetrySnapshot {
        fuel_pct_x2,
        ..Default::default()
    }
}

/// An omitted `unlocked_reminder_min` in a PUT means off, not the default of 5, since the app's client leaves out
/// nil values. A device that never saved still reads 5.
#[tokio::test]
async fn settings_put_without_the_reminder_turns_it_off() {
    let device_id = [0x0a, 0x0b, 0x0c, 0x0d, 0x05, 0x06, 0x07, 0x08];
    let dev_hex = encode_hex(&device_id);
    let dir = data_dir("settings-off");
    let cfg = RelayConfig::new([0x33u8; 32]).with_data_dir(&dir);
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&[0x44u8; 32]))
        .await;
    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        TOKEN.to_string(),
    )
    .await
    .unwrap();
    let url = format!("http://{}/v1/devices/{dev_hex}/settings", http.local_addr());
    let client = reqwest::Client::new();

    let s: Settings = client
        .get(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s.unlocked_reminder_min, Some(5));
    for body in [
        serde_json::json!({"unlocked_reminder_min": 10}),
        serde_json::json!({}),
    ] {
        let put = client
            .put(&url)
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(put.status(), 200);
    }
    let s: Settings = client
        .get(&url)
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s.unlocked_reminder_min, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn trips_refuels_prices_settings_maintenance_and_events() {
    let server_priv = [0x11u8; 32];
    let device_priv = [0x22u8; 32];
    let device_id = [0x0a, 0x0b, 0x0c, 0x0d, 0x01, 0x02, 0x03, 0x04];
    let dev_hex = encode_hex(&device_id);
    let dir = data_dir("api-features");

    let notifier = Arc::new(RecordingAlertNotifier::new());
    // Exercise the evening "Tomorrow" branch independently of the test runner's clock.
    let evening = date_to_unix("2026-12-06").unwrap() + 22 * 3600;
    let cfg = RelayConfig::new(server_priv)
        .with_alert_notifier(notifier.clone())
        .with_clock(move || evening)
        .with_data_dir(&dir);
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
        TOKEN.to_string(),
    )
    .await
    .unwrap();
    let base = format!("http://{}/v1/devices/{dev_hex}", http.local_addr());
    let client = reqwest::Client::new();
    let get = |path: &str| client.get(format!("{base}/{path}")).bearer_auth(TOKEN);

    // Auth and unknown devices.
    assert_eq!(
        client
            .get(format!("{base}/settings"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let other = format!(
        "http://{}/v1/devices/ffffffffffffffff/settings",
        http.local_addr()
    );
    assert_eq!(
        client
            .get(other)
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    // Settings: defaults, validation, round trip.
    let s: Settings = get("settings").send().await.unwrap().json().await.unwrap();
    assert_eq!(s.unlocked_reminder_min, Some(5));
    let bad = client
        .put(format!("{base}/settings"))
        .bearer_auth(TOKEN)
        .json(&serde_json::json!({"unlocked_reminder_min": 4}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    assert!(bad.json::<serde_json::Value>().await.unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("unlocked_reminder_min"));
    let put = client
        .put(format!("{base}/settings"))
        .bearer_auth(TOKEN)
        .json(&serde_json::json!({
            "climate": {"enabled": true, "home": {"lat": 44.6476, "lon": -63.5806}},
            "unlocked_reminder_min": null,
            "manual_price_tenths_cent": 1600
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put.status(), 200);
    let s: Settings = get("settings").send().await.unwrap().json().await.unwrap();
    assert_eq!(s.unlocked_reminder_min, None);
    assert_eq!(s.climate.heat_below_c, -5);
    assert_eq!(s.climate.home_radius_m, 150);

    // WebSocket.
    let mut ws = TcpStream::connect(http.local_addr()).await.unwrap();
    let upgrade = format!(
        "GET /v1/devices/{dev_hex}/ws HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {TOKEN}\r\n\
         Upgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        http.local_addr()
    );
    ws.write_all(upgrade.as_bytes()).await.unwrap();
    let mut hdr = Vec::new();
    let mut b = [0u8; 1];
    while !hdr.ends_with(b"\r\n\r\n") {
        ws.read_exact(&mut b).await.unwrap();
        hdr.push(b[0]);
    }
    assert!(String::from_utf8(hdr).unwrap().starts_with("HTTP/1.1 101"));

    // Prices: ingest the saved page; the event reaches the socket.
    let n = relay.ingest_prices(parse_nserb(NSERB_HTML).unwrap()).await;
    assert_eq!(n, 6);
    let ev = ws_next_of_type(&mut ws, "prices_updated").await;
    assert_eq!(ev["prices"]["current"].as_array().unwrap().len(), 6);
    let prices: FuelPricesDto = get("fuel-prices")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(prices.current.len(), 6);
    assert_eq!(prices.history.len(), 6);
    assert!(!prices.stale);
    assert_eq!(prices.current[0].zone, 1);
    assert_eq!(prices.current[0].min_tenths_cent, 1624);
    assert_eq!(prices.current[0].max_tenths_cent, 1645);
    assert_eq!(prices.current[0].effective_date, "2026-12-04");

    // Device handshake, then a trip and a fill-up arrive over UDP.
    let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;
    let start = date_to_unix("2026-12-05").unwrap() as u32;
    let trip = TripRecord {
        trip_id: 5,
        start_unix: start,
        end_unix: start + 900,
        duration_s: 900,
        start_fix: Some(fix(446_476_000, -635_806_000, 4)),
        end_fix: Some(fix(443_780_000, -645_190_000, 4)),
        odo_start_km: 1000,
        odo_end_km: 1012,
        distance_m: 11_800,
        distance_quality: rstart_proto::DistanceQuality::Estimated,
        fuel_used_ml: 1_000,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: 150,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 100,
    };
    car.send(&Packet::TripPush(trip)).await;
    assert_eq!(
        car.recv(Duration::from_secs(3)).await,
        Some(Packet::TripAck { trip_id: 5 })
    );
    let ev = ws_next_of_type(&mut ws, "trip_recorded").await;
    assert_eq!(ev["trip"]["trip_id"], 5);
    assert_eq!(ev["trip"]["distance_quality"], "estimated");
    assert_eq!(ev["trip"]["zone"], 1);
    assert_eq!(ev["trip"]["cost_millicents"], 162_400);
    let trips: TripsResponse = get("trips").send().await.unwrap().json().await.unwrap();
    assert_eq!(trips.trips.len(), 1);
    assert_eq!(trips.trips[0].cost.cost_millicents, Some(162_400));
    assert_eq!(trips.trips[0].cost.price_source.as_deref(), Some("zone"));
    let none: TripsResponse = get(&format!("trips?from={}", start + 1))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(none.trips.is_empty());
    let some: TripsResponse = get(&format!("trips?from={start}&to={start}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(some.trips.len(), 1);

    car.send(&Packet::AlertPush {
        alert_seq: 1,
        boot_id: 1,
        age_s: 0,
        alert: AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 160,
            location: Some(fix(446_476_000, -635_806_000, 30)),
        },
        snapshot: TelemetrySnapshot::default(),
    })
    .await;
    assert_eq!(
        car.recv(Duration::from_secs(3)).await,
        Some(Packet::AlertAck { alert_seq: 1 })
    );
    let ev = ws_next_of_type(&mut ws, "refuel_detected").await;
    assert_eq!(ev["refuel"]["refuel_id"], 1);
    assert_eq!(ev["refuel"]["est_litres_ml"], 31_980);
    let ev = read_ws_json(&mut ws).await;
    assert_eq!(
        (&ev["type"], &ev["alert"]["kind"]),
        (&"alert".into(), &"refuel_detected".into())
    );
    let pushes = notifier.pushes().await;
    assert_eq!(pushes.len(), 1);
    assert!(
        pushes[0].1.body.starts_with("About 32.0 L for $"),
        "{}",
        pushes[0].1.body
    );

    let r: RefuelsResponse = get("refuels").send().await.unwrap().json().await.unwrap();
    assert_eq!(r.refuels.len(), 1);
    assert!(r.refuels[0].estimated);
    assert_eq!(r.calibration_samples, 0);
    let patch = |id: u64, body: serde_json::Value| {
        client
            .patch(format!("{base}/refuels/{id}"))
            .bearer_auth(TOKEN)
            .json(&body)
            .send()
    };
    let v: RefuelView = patch(
        1,
        serde_json::json!({"actual_litres_ml": 33_000, "actual_total_millicents": 5_100_000}),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert!(!v.estimated);
    assert_eq!(v.litres_ml, 33_000);
    assert_eq!(v.total_millicents, Some(5_100_000));
    assert_eq!(patch(1, serde_json::json!({})).await.unwrap().status(), 400);
    assert_eq!(
        patch(1, serde_json::json!({"actual_litres_ml": 0}))
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        patch(42, serde_json::json!({"actual_litres_ml": 5}))
            .await
            .unwrap()
            .status(),
        404
    );
    let r: RefuelsResponse = get("refuels").send().await.unwrap().json().await.unwrap();
    assert_eq!(r.calibration_samples, 1);
    assert!((r.calibration_factor - 33_000.0 / 30_660.0).abs() < 1e-6);

    // Park at home with a fresh fix: the reminder goes out over the relay-composed push path.
    relay
        .set_weather(
            device_id,
            Weather {
                city: "Halifax".into(),
                city_lat: 44.65,
                city_lon: -63.57,
                target_lat_e7: 0,
                target_lon_e7: 0,
                low_c: Some(-12),
                high_c: Some(3),
                issued: None,
                fetched_unix: evening,
            },
        )
        .await;
    car.send(&Packet::AlertPush {
        alert_seq: 2,
        boot_id: 1,
        age_s: 0,
        alert: AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: Some(fix(446_476_000, -635_806_000, 10)),
            fuel_pct_x2: 150,
            odometer_km: 1012,
        },
        snapshot: TelemetrySnapshot::default(),
    })
    .await;
    assert_eq!(
        car.recv(Duration::from_secs(3)).await,
        Some(Packet::AlertAck { alert_seq: 2 })
    );
    let pushes = notifier.pushes().await;
    assert_eq!(pushes.len(), 2);
    assert!(
        pushes[1]
            .1
            .body
            .contains("Tomorrow\u{2019}s low is \u{2212}12"),
        "{}",
        pushes[1].1.body
    );

    // Maintenance is served and survives the oil-change endpoint.
    let m: serde_json::Value = get("maintenance")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(m["oil_interval_km"], 8000);
    assert_eq!(m["oil_change_due"], false);
    let _ = std::fs::remove_dir_all(&dir);
    relay.shutdown().await;
}

/// Only a zone's price can be corrected later. The owner's is what was paid that day.
#[tokio::test]
async fn a_trip_costed_at_the_owners_price_keeps_its_cost_when_that_price_changes() {
    let (relay, mut car) = start(RelayConfig::new([0x11; 32])).await;
    let owner_pays = async |tenths_cent| {
        let settings = Settings {
            manual_price_tenths_cent: Some(tenths_cent),
            ..Default::default()
        };
        relay.put_settings(CAR, settings).await.unwrap();
    };
    owner_pays(1500).await;
    let trip = TripRecord {
        trip_id: 5,
        start_unix: 1_700_000_000,
        end_unix: 1_700_000_900,
        duration_s: 900,
        start_fix: None,
        end_fix: None,
        odo_start_km: 1000,
        odo_end_km: 1012,
        distance_m: 11_800,
        distance_quality: rstart_proto::DistanceQuality::Estimated,
        fuel_used_ml: 1_000,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: UNKNOWN_FUEL_X2,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 100,
    };
    car.send(&Packet::TripPush(trip)).await;
    assert_eq!(
        car.recv(Duration::from_secs(3)).await,
        Some(Packet::TripAck { trip_id: 5 })
    );
    owner_pays(2000).await;

    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), TOKEN.into())
        .await
        .unwrap();
    let url = format!(
        "http://{}/v1/devices/{}/trips",
        http.local_addr(),
        encode_hex(&CAR)
    );
    let request = reqwest::Client::new().get(url).bearer_auth(TOKEN);
    let trips: TripsResponse = request.send().await.unwrap().json().await.unwrap();
    let cost = &trips.trips[0].cost;
    assert_eq!(cost.price_source.as_deref(), Some("manual"));
    assert_eq!(cost.cost_millicents, Some(150_000));
    relay.shutdown().await;
}

#[tokio::test]
async fn durable_fuel_inventory_and_idle_ack() {
    use rstart_proto::{IdleOutcome, IdleRecord};
    use serde_json::{json, Value};
    let dir = data_dir("fuel");
    let device_id = [6; 8];
    let device_priv = [0x22; 32];
    let cfg = || {
        RelayConfig::new([0x11; 32])
            .with_data_dir(&dir)
            .with_clock(|| 1700000000)
    };
    let server_pub = cfg().server_static_pub();
    let client = reqwest::Client::new();
    let request = json!({"detected_unix":1700000000,"actual_total_millicents":2000000,"request_id":"61522aaa-df5e-404b-b43d-93794f6ea420"});
    for restart in [false, true] {
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg())
            .await
            .unwrap();
        relay
            .register_device(device_id, x25519_public_from_secret(&device_priv))
            .await;
        let http = spawn_http_api(
            "127.0.0.1:0".parse().unwrap(),
            relay.clone(),
            TOKEN.to_string(),
        )
        .await
        .unwrap();
        let base = format!(
            "http://{}/v1/devices/{}",
            http.local_addr(),
            encode_hex(&device_id)
        );
        let get = |path: &str| client.get(format!("{base}/{path}")).bearer_auth(TOKEN);
        let post = |body: &Value| {
            client
                .post(format!("{base}/refuels"))
                .bearer_auth(TOKEN)
                .json(body)
        };
        assert_eq!(
            client
                .get(format!("{base}/fuel-inventory"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        if !restart {
            let mut settings = relay.settings(device_id).await.unwrap();
            settings.manual_price_tenths_cent = Some(1500);
            relay
                .put_settings(device_id, settings.clone())
                .await
                .unwrap();
            relay.receive(device_id, telemetry(1, gauge_at(40))).await;
            settings.manual_price_tenths_cent = Some(2000);
            relay.put_settings(device_id, settings).await.unwrap();
            relay.receive(device_id, telemetry(2, gauge_at(41))).await;
            let initial: Value = get("fuel-inventory")
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(initial["average_price_tenths_cent_per_l"], 1500);
            assert_eq!(initial["current_price_tenths_cent_per_l"], 2000);
            assert_eq!(initial["litres_ml"], 10220);
            let mut invalid = request.clone();
            invalid["request_id"] = json!("invalid");
            assert_eq!(post(&invalid).send().await.unwrap().status(), 400);
        }
        let v: RefuelView = post(&request)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        if !restart {
            assert_eq!(v.litres_ml, 10000);
            relay
                .edit_refuel(device_id, v.entry.refuel_id, Some(Some(9900)), None)
                .await
                .unwrap();
        } else {
            assert_eq!(v.litres_ml, 9900);
        }
        let new_alert = 1 + u32::from(restart);
        relay.receive(device_id, fill_up(new_alert, 40, 79)).await;
        assert_eq!(relay.refuel_views(device_id).await.0.len(), 1);
        let mut car = Car::connect(relay.local_addr(), server_pub, device_id, device_priv).await;
        let mut r = IdleRecord {
            session_id: 45,
            start_unix: 1700000001,
            duration_ms: 60000,
            fuel_used_ml: Some(100),
            coverage_pct: 100,
            fuel_start_pct_x2: Some(79),
            start_fix: None,
            outcome: IdleOutcome::Running,
        };
        car.send(&Packet::IdlePush(r)).await;
        if !restart {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let live: Value = get("fuel-inventory")
                        .send()
                        .await
                        .unwrap()
                        .json()
                        .await
                        .unwrap();
                    if !live["active"].is_null() {
                        assert_eq!(live["litres_ml"], 20120);
                        assert_eq!(live["active"]["cost_millicents"], 17560);
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        r.outcome = IdleOutcome::Takeover;
        for _ in 0..2 {
            car.send(&Packet::IdlePush(r)).await;
            assert!(matches!(
                car.recv(Duration::from_secs(3)).await,
                Some(Packet::IdleAck { session_id: 45 })
            ));
        }
        let sessions: Value = get("idle-sessions")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sessions["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(sessions["sessions"][0]["outcome"], "takeover");
        assert_eq!(sessions["sessions"][0]["cost_millicents"], 17560);
        let history: Value = get("fuel-inventory/history")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(history["entries"].as_array().unwrap().len(), 3);
        assert_eq!(history["entries"][0]["balance_millicents"], 1533000);
        assert_eq!(history["entries"][2]["balance_ml"], 20020);
        let final_state: Value = get("fuel-inventory")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(final_state["active"].is_null());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn automatic_purchase_matches_manual_by_time_and_volume() {
    let dir = data_dir("fuel-late");
    let cfg = RelayConfig::new([0x11; 32])
        .with_data_dir(&dir)
        .with_clock(|| 1700000000);
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    let d = [1; 8];
    relay.register_device(d, [2; 32]).await;
    relay.receive(d, telemetry(1, gauge_at(50))).await;
    let http = spawn_http_api(
        "127.0.0.1:0".parse().unwrap(),
        relay.clone(),
        TOKEN.to_string(),
    )
    .await
    .unwrap();
    let base = format!("http://{}/v1/devices/{}", http.local_addr(), encode_hex(&d));
    let client = reqwest::Client::new();
    let get = |path: &str| client.get(format!("{base}/{path}")).bearer_auth(TOKEN);
    relay.receive(d, fill_up(1, 40, 80)).await;
    let auto = relay.refuel_views(d).await.0.remove(0).entry;
    let manual:RefuelView=client.post(format!("{base}/refuels")).bearer_auth(TOKEN).json(&serde_json::json!({"detected_unix":1700000000,"actual_litres_ml":10220,"request_id":"671fb0dd-477d-4459-b0f2-c29d03370712"})).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    assert_eq!(auto.refuel_id, manual.entry.refuel_id);
    assert_eq!(relay.refuel_views(d).await.0.len(), 1);
    let history: serde_json::Value = get("fuel-inventory/history")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(history["entries"].as_array().unwrap().len(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn remove_refuels_scoped_and_durable() {
    let dir = data_dir("remove-refuels");
    let d = [1; 8];
    let client = reqwest::Client::new();
    let mut ids = Vec::new();
    for restart in [false, true] {
        let cfg = RelayConfig::new([0x11; 32])
            .with_data_dir(&dir)
            .with_clock(|| 1700010000);
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(d, [2; 32]).await;
        relay.register_device([3; 8], [4; 32]).await;
        let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), TOKEN.into())
            .await
            .unwrap();
        let base = |device: [u8; 8]| {
            format!(
                "http://{}/v1/devices/{}/refuels",
                http.local_addr(),
                encode_hex(&device)
            )
        };
        let post = || {
            client
                .post(base(d))
                .bearer_auth(TOKEN)
                .json(&serde_json::json!({
                    "detected_unix":1700000000,"actual_litres_ml":10000,
                    "request_id":"671fb0dd-477d-4459-b0f2-c29d03370712"
                }))
        };
        if !restart {
            let manual: RefuelView = post()
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            relay.receive(d, fill_up(1, 40, 80)).await;
            let auto = relay.refuel_views(d).await.0.remove(1).entry;
            relay
                .edit_refuel(d, auto.refuel_id, Some(Some(10220)), None)
                .await
                .unwrap();
            assert_eq!(relay.refuel_views(d).await.2, 1);
            let file = dir.join("removed_refuels.jsonl");
            std::fs::create_dir(&file).unwrap();
            let url = format!("{}/{}", base(d), auto.refuel_id);
            assert_eq!(
                client
                    .delete(url)
                    .bearer_auth(TOKEN)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                500
            );
            assert_eq!(relay.refuel_views(d).await.0.len(), 2);
            std::fs::remove_dir(file).unwrap();
            ids.extend([manual.entry.refuel_id, auto.refuel_id]);
        }
        for id in &ids {
            let url = format!("{}/{id}", base(d));
            assert_eq!(client.delete(&url).send().await.unwrap().status(), 401);
            let wrong = format!("{}/{id}", base([3; 8]));
            assert_eq!(
                client
                    .delete(wrong)
                    .bearer_auth(TOKEN)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404
            );
            assert_eq!(
                client
                    .delete(url)
                    .bearer_auth(TOKEN)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200
            );
        }
        let history: serde_json::Value = client
            .get(format!(
                "http://{}/v1/devices/{}/fuel-inventory/history",
                http.local_addr(),
                encode_hex(&d)
            ))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(history["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["kind"] != "refuel"));
        assert_eq!(post().send().await.unwrap().status(), 400);
        let (rows, _, samples) = relay.refuel_views(d).await;
        assert!(rows.is_empty());
        assert_eq!(samples, 0);
        assert_eq!(
            std::fs::read_to_string(dir.join("removed_refuels.jsonl"))
                .unwrap()
                .lines()
                .count(),
            2
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn distance_history_survives_restart_and_reads_legacy_rows() {
    use serde_json::{json, Value};
    let dir = data_dir("distance");
    let device_id = [6; 8];
    let device_priv = [0x22; 32];
    let cfg = || {
        RelayConfig::new([0x11; 32])
            .with_data_dir(&dir)
            .with_clock(|| 1700000000)
    };
    let client = reqwest::Client::new();
    let trip = TripRecord {
        trip_id: 5,
        start_unix: 0,
        end_unix: 1100,
        duration_s: 900,
        start_fix: Some(fix(446_476_000, -635_806_000, 4)),
        end_fix: Some(fix(443_780_000, -645_190_000, 4)),
        odo_start_km: 1000,
        odo_end_km: 1012,
        distance_m: 11_800,
        distance_quality: rstart_proto::DistanceQuality::Estimated,
        fuel_used_ml: 1_000,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: 150,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 100,
    };
    for restart in [false, true] {
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg())
            .await
            .unwrap();
        relay
            .register_device(device_id, x25519_public_from_secret(&device_priv))
            .await;
        let http = spawn_http_api(
            "127.0.0.1:0".parse().unwrap(),
            relay.clone(),
            TOKEN.to_string(),
        )
        .await
        .unwrap();
        let base = format!(
            "http://{}/v1/devices/{}",
            http.local_addr(),
            encode_hex(&device_id)
        );
        let get = |path: &str| client.get(format!("{base}/{path}")).bearer_auth(TOKEN);
        if !restart {
            for _copy in 0..2 {
                relay.receive(device_id, Packet::TripPush(trip)).await;
            }
        }
        let history = |query: &str| {
            let request = get(&format!("distance-history{query}"));
            async move {
                request
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        let estimated =
            json!({"trip_id":5,"start_unix":200,"distance_m":11800,"distance_quality":"estimated"});
        assert_eq!(
            history("?from=200&to=200").await,
            json!({"trips":[estimated]})
        );
        assert_eq!(history("?from=201").await, json!({"trips":[]}));
        if restart {
            let legacy = json!({"trip_id":6,"start_unix":100,"distance_m":11800,"distance_quality":"legacy"});
            assert_eq!(history("").await, json!({"trips":[legacy, estimated]}));
            assert_eq!(history("?to=100").await, json!({"trips":[legacy]}));
        } else {
            assert_eq!(history("").await, json!({"trips":[estimated]}));
        }
        drop(http);
        relay.shutdown().await;
        if !restart {
            let path = dir.join("trips.jsonl");
            let row = std::fs::read_to_string(&path).unwrap();
            let mut old: Value = serde_json::from_str(&row).unwrap();
            old.as_object_mut().unwrap().remove("distance_quality");
            old["trip_id"] = json!(6);
            old["start_unix"] = json!(0);
            old["end_unix"] = json!(100);
            std::fs::write(path, format!("{row}{old}\n{old}\n")).unwrap();
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
