//! OpenAPI document for the `/v1` HTTP routes and the WebSocket frames.
//!
//! utoipa 5 writes OpenAPI 3.1. [`document`] then rewrites three constructs that Apple's
//! swift-openapi-generator reads badly, without changing what the JSON on the wire means:
//! - `oneOf: [{"type": "null"}, X]` (an optional `$ref`) becomes `X`. The property is still
//!   absent from `required`, so the generated Swift property stays optional. Left as is, the
//!   generator drops such fields silently.
//! - A serde internally tagged enum (an inline `oneOf` of objects that each pin the tag to one
//!   string) becomes a `oneOf` of component refs named `<Enum><PascalTag>`, with a
//!   `discriminator` and `mapping`, so Swift gets an enum with one case per tag.
//! - `allOf` from `#[serde(flatten)]` is merged into one flat object, so Swift gets `trip.zone`
//!   rather than a nested `value1.zone`.
//!
//! The committed copy is `crates/relay-server/openapi.json`; `tests/openapi.rs` fails when it
//! is stale and rewrites it with `UPDATE_OPENAPI=1`.

use serde_json::{json, Map, Value};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use super::{
    ErrorBody, FaultCodeName, LockStateName, ParkSourceName, RefusalReasonName, WsEventDto,
};

/// Adds the `bearer` HTTP security scheme used by every route.
struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, api: &mut utoipa::openapi::OpenApi) {
        api.components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "bearer",
                SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
            );
    }
}

/// The utoipa document before the Swift post-processing.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Remote Starter relay",
        version = "1",
        license(name = "MIT"),
        description = "HTTP API of the relay. Every route needs `Authorization: Bearer <token>`. \
            WebSocket frames on `/v1/devices/{device_id}/ws` are `WsEventDto` objects."
    ),
    paths(
        super::get_device_status,
        super::post_challenge,
        super::post_command,
        super::post_ota,
        super::get_maintenance,
        super::post_log_oil_change,
        super::get_inventory,
        super::get_inventory_history,
        super::get_idle_sessions,
        super::post_refuel,
        super::get_trips,
        super::get_distance_history,
        super::delete_refuel,
        super::get_refuels,
        super::patch_refuel,
        super::get_fuel_prices,
        super::get_settings,
        super::put_settings,
        super::put_push_token,
    ),
    components(schemas(
        WsEventDto,
        ErrorBody,
        RefusalReasonName,
        FaultCodeName,
        ParkSourceName,
        LockStateName,
    )),
    modifiers(&BearerAuth),
    security(("bearer" = []))
)]
struct ApiDoc;

/// The post-processed document, as committed in `openapi.json`.
pub fn document() -> Value {
    let mut doc = serde_json::to_value(ApiDoc::openapi()).expect("OpenAPI document serializes");
    swiftify(&mut doc);
    doc
}

fn swiftify(doc: &mut Value) {
    fix_nullable_refs(doc);
    let Some(schemas) = doc["components"]["schemas"].as_object_mut() else {
        return;
    };
    let names: Vec<String> = schemas.keys().cloned().collect();
    for name in &names {
        discriminate(schemas, name);
    }
    let names: Vec<String> = schemas.keys().cloned().collect();
    for name in &names {
        let merged = flatten_all_of(schemas, &schemas[name.as_str()]);
        schemas.insert(name.clone(), merged);
    }
}

/// `oneOf: [{"type": "null"}, X]` becomes `X` (keeping sibling keys such as `description`).
fn fix_nullable_refs(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let null = json!({ "type": "null" });
            if let Some(Value::Array(alts)) = m.get("oneOf") {
                if alts.len() == 2 && alts.contains(&null) {
                    let other = alts.iter().find(|a| **a != null).cloned();
                    m.remove("oneOf");
                    if let Some(Value::Object(o)) = other {
                        m.extend(o);
                    }
                }
            }
            m.values_mut().for_each(fix_nullable_refs);
        }
        Value::Array(a) => a.iter_mut().for_each(fix_nullable_refs),
        _ => {}
    }
}

/// Hoists each variant of an internally tagged enum into its own component and adds a
/// `discriminator` with a `mapping` from tag value to component.
fn discriminate(schemas: &mut Map<String, Value>, name: &str) {
    let Some(Value::Array(alts)) = schemas[name].get("oneOf").cloned() else {
        return;
    };
    // The tag of a variant: the one property pinned to a single string value.
    let tag_of = |alt: &Value| -> Option<(String, String)> {
        alt["properties"].as_object()?.iter().find_map(|(k, p)| {
            let values = p.get("enum")?.as_array()?;
            (values.len() == 1 && p["type"] == "string")
                .then(|| (k.clone(), values[0].as_str().unwrap_or_default().to_owned()))
        })
    };
    let Some(tags) = alts.iter().map(tag_of).collect::<Option<Vec<_>>>() else {
        return;
    };
    let property = tags[0].0.clone();
    if tags.iter().any(|(p, _)| *p != property) {
        return;
    }
    let mut refs = Vec::new();
    let mut mapping = Map::new();
    for (alt, (_, value)) in alts.into_iter().zip(&tags) {
        let pascal: String = value
            .split('_')
            .map(|w| {
                let mut c = w.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect::<String>())
                    .unwrap_or_default()
            })
            .collect();
        let variant = format!("{name}{pascal}");
        let reference = format!("#/components/schemas/{variant}");
        schemas.insert(variant, alt);
        refs.push(json!({ "$ref": reference }));
        mapping.insert(value.clone(), Value::String(reference));
    }
    let mut schema = json!({
        "oneOf": refs,
        "discriminator": { "propertyName": property, "mapping": mapping },
    });
    if let Some(d) = schemas[name].get("description") {
        schema["description"] = d.clone();
    }
    schemas.insert(name.to_owned(), schema);
}

/// Merges `allOf: [{$ref}, {object}]` (from `#[serde(flatten)]`) into one flat object.
fn flatten_all_of(schemas: &Map<String, Value>, s: &Value) -> Value {
    let Some(Value::Array(parts)) = s.get("allOf") else {
        return s.clone();
    };
    let mut properties = Map::new();
    let mut required = Vec::<Value>::new();
    for part in parts {
        let part = match part.get("$ref").and_then(Value::as_str) {
            Some(r) => flatten_all_of(schemas, &schemas[r.rsplit('/').next().unwrap_or(r)]),
            None => part.clone(),
        };
        if let Some(p) = part["properties"].as_object() {
            properties.extend(p.clone());
        }
        if let Some(r) = part["required"].as_array() {
            required.extend(r.iter().cloned());
        }
    }
    let mut out = json!({ "type": "object", "required": required, "properties": properties });
    if let Some(d) = s.get("description") {
        out["description"] = d.clone();
    }
    out
}
