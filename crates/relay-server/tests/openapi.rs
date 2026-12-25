//! The committed `openapi.json` matches the code, and contains only constructs the Swift
//! generator reads correctly. Run with `UPDATE_OPENAPI=1` to rewrite the file.

use relay_server::api::openapi::document;
use serde_json::{json, Value};

const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/openapi.json");

#[test]
fn openapi_json_is_current() {
    let mut text = serde_json::to_string_pretty(&document()).unwrap();
    text.push('\n');
    assert_eq!(
        text,
        serde_json::to_string_pretty(&document()).unwrap() + "\n",
        "deterministic"
    );
    if std::env::var_os("UPDATE_OPENAPI").is_some() {
        std::fs::write(PATH, &text).unwrap();
        return;
    }
    let committed =
        std::fs::read_to_string(PATH).expect("openapi.json missing; run with UPDATE_OPENAPI=1");
    assert_eq!(
        committed, text,
        "openapi.json is stale; rerun with UPDATE_OPENAPI=1"
    );
}

/// Walks every schema object, calling `f` on each.
fn walk(v: &Value, f: &mut impl FnMut(&Value)) {
    match v {
        Value::Object(m) => {
            f(v);
            m.values().for_each(|x| walk(x, f));
        }
        Value::Array(a) => a.iter().for_each(|x| walk(x, f)),
        _ => {}
    }
}

#[test]
fn only_swift_friendly_constructs() {
    let doc = document();
    walk(&doc, &mut |v| {
        assert_ne!(
            v,
            &json!({ "type": "null" }),
            "null schema left in the document"
        );
        assert!(v.get("allOf").is_none(), "allOf left: {v}");
        if let Some(Value::Array(alts)) = v.get("oneOf") {
            for alt in alts {
                let keys: Vec<&String> = alt.as_object().unwrap().keys().collect();
                assert_eq!(keys, ["$ref"], "inline oneOf child: {alt}");
            }
            assert!(
                v.get("discriminator").is_some(),
                "oneOf without discriminator: {v}"
            );
        }
    });
    // Every $ref resolves.
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    walk(&doc, &mut |v| {
        if let Some(r) = v.get("$ref").and_then(Value::as_str) {
            let name = r
                .strip_prefix("#/components/schemas/")
                .expect("component ref");
            assert!(schemas.contains_key(name), "dangling {r}");
        }
    });
}

#[test]
fn operations_frames_and_name_enums_are_published() {
    let doc = document();
    let mut ops = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            let codes: Vec<&String> = op["responses"].as_object().unwrap().keys().collect();
            ops.push(format!(
                "{} {method} {path} {codes:?}",
                op["operationId"].as_str().unwrap()
            ));
        }
    }
    ops.sort();
    let expected = [
        r#"deleteRefuel delete /v1/devices/{device_id}/refuels/{refuel_id} ["200", "400", "401", "404", "500"]"#,
        r#"getDistanceHistory get /v1/devices/{device_id}/distance-history ["200", "400", "401", "404"]"#,
        r#"getFuelHistory get /v1/devices/{device_id}/fuel-inventory/history ["200", "400", "401", "404"]"#,
        r#"getFuelInventory get /v1/devices/{device_id}/fuel-inventory ["200", "400", "401", "404"]"#,
        r#"getFuelPrices get /v1/devices/{device_id}/fuel-prices ["200", "400", "401", "404"]"#,
        r#"getIdleSessions get /v1/devices/{device_id}/idle-sessions ["200", "400", "401", "404"]"#,
        r#"getMaintenance get /v1/devices/{device_id}/maintenance ["200", "400", "401", "404"]"#,
        r#"getRefuels get /v1/devices/{device_id}/refuels ["200", "400", "401", "404"]"#,
        r#"getSettings get /v1/devices/{device_id}/settings ["200", "400", "401", "404"]"#,
        r#"getStatus get /v1/devices/{device_id}/status ["200", "400", "401", "404"]"#,
        r#"getTrips get /v1/devices/{device_id}/trips ["200", "400", "401", "404"]"#,
        r#"logOilChange post /v1/devices/{device_id}/maintenance/log-oil-change ["200", "400", "401", "404"]"#,
        r#"patchRefuel patch /v1/devices/{device_id}/refuels/{refuel_id} ["200", "400", "401", "404", "500"]"#,
        r#"postChallenge post /v1/devices/{device_id}/challenge ["200", "400", "401", "504"]"#,
        r#"postCommand post /v1/devices/{device_id}/command ["200", "400", "401", "504"]"#,
        r#"postOta post /v1/devices/{device_id}/ota ["200", "400", "401"]"#,
        r#"postRefuel post /v1/devices/{device_id}/refuels ["200", "400", "401", "404", "500"]"#,
        r#"putPushToken put /v1/devices/{device_id}/push-token ["204", "400", "401"]"#,
        r#"putSettings put /v1/devices/{device_id}/settings ["200", "400", "401", "404"]"#,
    ];
    assert_eq!(ops, expected);

    let schemas = doc["components"]["schemas"].as_object().unwrap();
    for name in [
        "WsEventDto",
        "WsEventDtoTelemetry",
        "WsEventDtoAlert",
        "WsEventDtoTripRecorded",
        "WsEventDtoRefuelDetected",
        "WsEventDtoPricesUpdated",
        "WsEventDtoOperatorAlert",
        "RefusalReasonName",
        "FaultCodeName",
        "ParkSourceName",
        "LockStateName",
        "ErrorBody",
    ] {
        assert!(schemas.contains_key(name), "missing schema {name}");
    }
    assert_eq!(
        schemas["WsEventDto"]["discriminator"]["mapping"]["prices_updated"],
        "#/components/schemas/WsEventDtoPricesUpdated"
    );
    assert!(schemas["WsEventDtoAlert"]["properties"]["raised_unix"].is_object());
    assert_eq!(
        schemas["FaultCodeName"]["enum"].as_array().unwrap().len(),
        14
    );
    let removed = &schemas["TelemetrySnapshotDto"]["properties"];
    assert!(removed.get("cabin_rh_pct").is_none() && removed.get("panic_active").is_none());
    assert!(schemas["RefusalReasonName"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("Busy")));
    assert_eq!(
        schemas["RefusalReasonName"]["enum"]
            .as_array()
            .unwrap()
            .len(),
        19
    );
    // Flattened cost fields sit directly on the trip and the refuel.
    for (s, field) in [
        ("TripEntry", "cost_millicents"),
        ("RefuelView", "refuel_id"),
        ("RefuelView", "zone"),
    ] {
        assert!(schemas[s]["properties"][field].is_object(), "{s}.{field}");
    }
    // The fields that stay strings for forward compatibility.
    let snap = &schemas["TelemetrySnapshotDto"]["properties"];
    assert_eq!(snap["lock_state"]["type"], "string");
    assert_eq!(
        schemas["CommandOutcomeDtoRefused"]["properties"]["reason"]["type"],
        "string"
    );
    // No unsigned 32- or 64-bit field may come out as int32.
    walk(&doc, &mut |v| {
        if v.get("format") == Some(&json!("int32")) {
            assert!(v.get("minimum").is_none(), "unsigned as int32: {v}");
        }
    });
}
