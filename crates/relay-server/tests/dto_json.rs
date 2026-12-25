//! Typed snapshot DTOs serialize exactly as the earlier hand-built JSON did, and the refuel
//! PATCH `replace` flag.

mod common;

use common::alert;
use relay_server::api::{spawn_http_api, LocationDto, TelemetrySnapshotDto, VehicleStateDto};
use relay_server::config::encode_hex;
use relay_server::records::RefuelView;
use relay_server::{spawn_relay, RelayConfig};
use rstart_proto::{
    x25519_public_from_secret, AlertEvent, LocationReport, LockState, TelemetrySnapshot,
    VehicleState,
};
use serde_json::{json, Value};

fn snapshot_json(s: TelemetrySnapshot) -> Value {
    serde_json::to_value(TelemetrySnapshotDto::from(s)).unwrap()
}

#[test]
fn vehicle_state_json_is_unchanged() {
    let cases = [
        (VehicleState::Parked, json!({ "type": "Parked" })),
        (
            VehicleState::Cranking { attempt: 2 },
            json!({ "type": "Cranking", "attempt": 2 }),
        ),
        (
            VehicleState::RemoteRunning { remaining_s: 840 },
            json!({ "type": "RemoteRunning", "remaining_s": 840 }),
        ),
        (
            VehicleState::DrivingHidden,
            json!({ "type": "DrivingHidden" }),
        ),
        (
            VehicleState::FaultCooldown { remaining_s: 30 },
            json!({ "type": "FaultCooldown", "remaining_s": 30 }),
        ),
        (
            VehicleState::LowBatteryLockout,
            json!({ "type": "LowBatteryLockout" }),
        ),
        (VehicleState::Hibernating, json!({ "type": "Hibernating" })),
    ];
    for (state, old) in cases {
        let v = snapshot_json(TelemetrySnapshot {
            vehicle_state: state,
            ..Default::default()
        });
        assert_eq!(v["vehicle_state"], old);
        let back: VehicleStateDto = serde_json::from_value(old).unwrap();
        assert_eq!(back, VehicleStateDto::from(state));
    }
}

#[test]
fn location_json_is_unchanged() {
    let fix = |t: &str| json!({ "type": t, "lat_e7": 446_476_000, "lon_e7": -635_806_000, "acc_m": 12, "age_min": 3 });
    let cases = [
        (
            LocationReport::MovingHidden,
            json!({ "type": "MovingHidden" }),
        ),
        (
            LocationReport::ParkedFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                acc_m: 12,
                age_min: 3,
            },
            fix("ParkedFix"),
        ),
        (
            LocationReport::StaleGarageFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                acc_m: 12,
                age_min: 3,
            },
            fix("StaleGarageFix"),
        ),
        (LocationReport::Unknown, json!({ "type": "Unknown" })),
    ];
    for (loc, old) in cases {
        let v = snapshot_json(TelemetrySnapshot {
            location: loc,
            ..Default::default()
        });
        assert_eq!(v["location"], old);
        let back: LocationDto = serde_json::from_value(old).unwrap();
        assert_eq!(back, LocationDto::from(loc));
    }
}

#[test]
fn lock_state_stays_a_string() {
    for (state, name) in [
        (LockState::Unknown, "Unknown"),
        (LockState::Locked, "Locked"),
        (LockState::Unlocked, "Unlocked"),
    ] {
        let v = snapshot_json(TelemetrySnapshot {
            lock_state: state,
            ..Default::default()
        });
        assert_eq!(v["lock_state"], name);
    }
    // An unknown future name still decodes.
    let mut v = snapshot_json(TelemetrySnapshot::default());
    v["lock_state"] = json!("Ajar");
    let dto: TelemetrySnapshotDto = serde_json::from_value(v).unwrap();
    assert_eq!(dto.lock_state, "Ajar");
}

#[tokio::test]
async fn refuel_patch_merge_and_replace_modes() {
    let device_id = [0x41u8; 8];
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), RelayConfig::new([0x42; 32]))
        .await
        .unwrap();
    relay
        .register_device(device_id, x25519_public_from_secret(&[0x43; 32]))
        .await;
    let filled = AlertEvent::RefuelDetected {
        pct_before_x2: 40,
        pct_after_x2: 160,
        location: None,
    };
    let filled = alert(1, 0, filled, TelemetrySnapshot::default());
    relay.receive(device_id, filled).await;
    let id = relay.refuel_views(device_id).await.0[0].entry.refuel_id;
    let http = spawn_http_api("127.0.0.1:0".parse().unwrap(), relay.clone(), "t".into())
        .await
        .unwrap();
    let url = format!(
        "http://{}/v1/devices/{}/refuels/{id}",
        http.local_addr(),
        encode_hex(&device_id)
    );
    let client = reqwest::Client::new();
    let patch = |body: Value| {
        let req = client.patch(&url).bearer_auth("t").json(&body);
        async move {
            let res = req.send().await.unwrap();
            assert!(res.status().is_success(), "{body}: {}", res.status());
            res.json::<RefuelView>().await.unwrap()
        }
    };

    // Merge (default): omitted keeps, null clears.
    let v =
        patch(json!({ "actual_litres_ml": 33_000, "actual_total_millicents": 5_100_000 })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (Some(33_000), Some(5_100_000))
    );
    let v = patch(json!({ "actual_litres_ml": 32_000 })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (Some(32_000), Some(5_100_000))
    );
    let v = patch(json!({ "actual_total_millicents": null, "replace": false })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (Some(32_000), None)
    );

    // Replace: an omitted field clears too.
    let v = patch(json!({ "actual_total_millicents": 4_000_000 })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (Some(32_000), Some(4_000_000))
    );
    let v = patch(json!({ "actual_litres_ml": 31_000, "replace": true })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (Some(31_000), None)
    );
    let v = patch(json!({ "replace": true })).await;
    assert_eq!(
        (v.actual_litres_ml, v.actual_total_millicents),
        (None, None)
    );
    assert!(v.estimated);

    // Merge with nothing to change is still a 400.
    let res = client
        .patch(&url)
        .bearer_auth("t")
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::BAD_REQUEST);

    http.shutdown();
    relay.shutdown().await;
}
