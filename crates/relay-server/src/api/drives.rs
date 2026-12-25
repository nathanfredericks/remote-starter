//! Trips, fill-ups, fuel and prices.

use axum::extract::{Path, Query, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{
    edit_err, parse_device_id, registered_device, ApiError, ApiState, ErrorBody, FuelPricesDto,
};
use crate::fuel::InventoryResponse;
use crate::inventory::BalanceEntry;
use crate::records::{RefuelView, TripEntry};
use crate::refuels::ManualRequest;
use crate::runs::IdleSession;

/// Query string of `GET /v1/devices/{device_id}/trips`.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TripsQuery {
    /// Inclusive lower bound, Unix seconds.
    pub from: Option<i64>,
    /// Inclusive upper bound, Unix seconds.
    pub to: Option<i64>,
}

/// Response of `GET /v1/devices/{device_id}/trips`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct TripsResponse {
    /// Trips ordered by start time, oldest first.
    pub trips: Vec<TripEntry>,
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/trips",
    operation_id = "getTrips",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits"), TripsQuery),
    responses((status = 200, description = "Trips, oldest first", body = TripsResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_trips(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Query(q): Query<TripsQuery>,
) -> Result<Json<TripsResponse>, ApiError> {
    let device_id = registered_device(&state, &device_id_hex).await?;
    Ok(Json(TripsResponse {
        trips: state.relay.trip_entries(device_id, q.from, q.to).await,
    }))
}

/// Distance for a single completed trip.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DistanceSample {
    pub trip_id: u32,
    /// Effective start in Unix seconds.
    pub start_unix: i64,
    pub distance_m: u32,
    /// legacy, odometer, estimated, incomplete or unavailable.
    pub distance_quality: String,
}

/// Per-device distances ordered by effective start and trip id.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct DistanceHistoryResponse {
    pub trips: Vec<DistanceSample>,
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/distance-history",
    operation_id = "getDistanceHistory",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits"), TripsQuery),
    responses((status = 200, description = "Trips, oldest first", body = DistanceHistoryResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_distance_history(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Query(q): Query<TripsQuery>,
) -> Result<Json<DistanceHistoryResponse>, ApiError> {
    let device_id = registered_device(&state, &device_id_hex).await?;
    let trips = state.relay.trip_entries(device_id, q.from, q.to).await;
    let trips = trips
        .into_iter()
        .map(|t| DistanceSample {
            trip_id: t.trip_id,
            start_unix: t.sort_key(),
            distance_m: t.distance_m,
            distance_quality: t.distance_quality,
        })
        .collect();
    Ok(Json(DistanceHistoryResponse { trips }))
}

/// Response of `GET /v1/devices/{device_id}/refuels`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RefuelsResponse {
    /// Fill-ups, oldest first.
    pub refuels: Vec<RefuelView>,
    /// Median actual/estimated litres ratio over corrected fill-ups (1.0 until corrected).
    pub calibration_factor: f64,
    /// Number of corrections behind `calibration_factor`.
    pub calibration_samples: usize,
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/refuels",
    operation_id = "getRefuels",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Fill-ups and calibration", body = RefuelsResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_refuels(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<RefuelsResponse>, ApiError> {
    let device_id = registered_device(&state, &device_id_hex).await?;
    let (refuels, calibration_factor, calibration_samples) =
        state.relay.refuel_views(device_id).await;
    Ok(Json(RefuelsResponse {
        refuels,
        calibration_factor,
        calibration_samples,
    }))
}

/// Request body of `PATCH /v1/devices/{device_id}/refuels/{refuel_id}`.
///
/// With `replace` false (the default) each field omitted keeps the earlier correction, `null`
/// clears it, and a number sets it. With `replace` true both fields are replaced: omitted or
/// `null` clears, a number sets (for clients that cannot send an explicit `null`).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct PatchRefuelRequest {
    /// Actual litres pumped, in millilitres (1 to 300000).
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<u32>)]
    pub actual_litres_ml: Option<Option<u32>>,
    /// Actual total paid, in millicents (1/1000 cent; `$48.10` is `4_810_000`; 1 to 100000000).
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub actual_total_millicents: Option<Option<i64>>,
    /// Replace both fields instead of patching them.
    #[serde(default)]
    pub replace: bool,
}

/// Marks a field that appears in the JSON (even as `null`) as `Some`, so `null` can mean "clear".
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[utoipa::path(
    delete,
    path = "/v1/devices/{device_id}/refuels/{refuel_id}",
    operation_id = "deleteRefuel",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits"),
        ("refuel_id" = u64, Path, description = "Fill-up id")),
    responses((status = 200, description = "Purchase removed", body = bool), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device or fill-up", body = ErrorBody), (status = 500, description = "Storage error", body = ErrorBody))
)]
pub(super) async fn delete_refuel(
    State(state): State<ApiState>,
    Path((device_id_hex, refuel_id)): Path<(String, u64)>,
) -> Result<Json<bool>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    state
        .relay
        .remove_refuel(device_id, refuel_id)
        .await
        .map(|()| Json(true))
        .map_err(edit_err)
}

#[utoipa::path(
    patch,
    path = "/v1/devices/{device_id}/refuels/{refuel_id}",
    operation_id = "patchRefuel",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits"),
        ("refuel_id" = u64, Path, description = "Fill-up id")),
    request_body = PatchRefuelRequest,
    responses((status = 200, description = "The updated fill-up", body = RefuelView), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device or fill-up", body = ErrorBody), (status = 500, description = "Storage error", body = ErrorBody))
)]
pub(super) async fn patch_refuel(
    State(state): State<ApiState>,
    Path((device_id_hex, refuel_id)): Path<(String, u64)>,
    Json(body): Json<PatchRefuelRequest>,
) -> Result<Json<RefuelView>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    let (litres, total) = if body.replace {
        (
            Some(body.actual_litres_ml.flatten()),
            Some(body.actual_total_millicents.flatten()),
        )
    } else {
        (body.actual_litres_ml, body.actual_total_millicents)
    };
    state
        .relay
        .edit_refuel(device_id, refuel_id, litres, total)
        .await
        .map(Json)
        .map_err(edit_err)
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/fuel-prices",
    operation_id = "getFuelPrices",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Current prices and history", body = FuelPricesDto), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_fuel_prices(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<FuelPricesDto>, ApiError> {
    registered_device(&state, &device_id_hex).await?;
    Ok(Json(FuelPricesDto::from_snapshot(
        state.relay.price_snapshot().await,
        true,
    )))
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/fuel-inventory",
    operation_id = "getFuelInventory",
    params(("device_id"=String,Path)),
    responses(
        (status = 200, description = "Fuel record data", body = InventoryResponse),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 401, description = "Unauthorized", body = ErrorBody),
        (status = 404, description = "Unknown device", body = ErrorBody)
    )
)]
pub(super) async fn get_inventory(
    State(state): State<ApiState>,
    Path(hex): Path<String>,
) -> Result<Json<InventoryResponse>, ApiError> {
    let d = registered_device(&state, &hex).await?;
    Ok(Json(state.relay.fuel_inventory(d).await))
}

#[derive(Serialize, ToSchema)]
pub struct HistoryResponse {
    pub entries: Vec<BalanceEntry>,
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/fuel-inventory/history",
    operation_id = "getFuelHistory",
    params(("device_id"=String,Path)),
    responses(
        (status = 200, description = "Fuel record data", body = HistoryResponse),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 401, description = "Unauthorized", body = ErrorBody),
        (status = 404, description = "Unknown device", body = ErrorBody)
    )
)]
pub(super) async fn get_inventory_history(
    State(state): State<ApiState>,
    Path(hex): Path<String>,
) -> Result<Json<HistoryResponse>, ApiError> {
    let d = registered_device(&state, &hex).await?;
    Ok(Json(HistoryResponse {
        entries: state.relay.fuel_history(d).await,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct SessionsResponse {
    pub sessions: Vec<IdleSession>,
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/idle-sessions",
    operation_id = "getIdleSessions",
    params(("device_id"=String,Path)),
    responses(
        (status = 200, description = "Fuel record data", body = SessionsResponse),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 401, description = "Unauthorized", body = ErrorBody),
        (status = 404, description = "Unknown device", body = ErrorBody)
    )
)]
pub(super) async fn get_idle_sessions(
    State(state): State<ApiState>,
    Path(hex): Path<String>,
) -> Result<Json<SessionsResponse>, ApiError> {
    let d = registered_device(&state, &hex).await?;
    Ok(Json(SessionsResponse {
        sessions: state.relay.idle_sessions(d).await,
    }))
}

#[utoipa::path(
    post,
    path = "/v1/devices/{device_id}/refuels",
    operation_id = "postRefuel",
    params(("device_id"=String,Path)),
    request_body = ManualRequest,
    responses(
        (status = 200, description = "Fuel record data", body = RefuelView),
        (status = 400, description = "Invalid request", body = ErrorBody),
        (status = 401, description = "Unauthorized", body = ErrorBody),
        (status = 404, description = "Unknown device", body = ErrorBody),
        (status = 500, description = "Storage error", body = ErrorBody)
    )
)]
pub(super) async fn post_refuel(
    State(state): State<ApiState>,
    Path(hex): Path<String>,
    Json(req): Json<ManualRequest>,
) -> Result<Json<RefuelView>, ApiError> {
    let d = parse_device_id(&hex)?;
    let refuel = state.relay.add_refuel(d, req).await;
    refuel.map(Json).map_err(edit_err)
}
