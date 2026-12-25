//! Status, commands, updates, maintenance, settings and push tokens.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use rstart_proto::AuthenticatedCommand;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    api_err, edit_err, not_found_device, parse_device_id, timeout_unknown, ApiError, ApiState,
    CommandOutcomeDto, DeviceShadowDto, ErrorBody, MaintenanceDto, TelemetrySnapshotDto,
};
use crate::config::{decode_hex, encode_hex};
use crate::ota::OTA_SLOT_BYTES;
use crate::push_tokens::PushTokenKind;
use crate::settings::Settings;
use crate::RelayCommandResult;

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/status",
    operation_id = "getStatus",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Shadow state", body = DeviceShadowDto), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_device_status(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<DeviceShadowDto>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    let shadow = state
        .relay
        .shadow_state(device_id)
        .await
        .ok_or_else(not_found_device)?;
    Ok(Json(DeviceShadowDto::from_shadow(
        &shadow,
        maintenance(&state, device_id).await?,
        state.relay.online_window(),
    )))
}

/// Response body returned by `POST /v1/devices/{device_id}/challenge`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ChallengeResponse {
    /// Correlation ID to echo in [`CommandRequest::req_id`].
    pub req_id: u32,
    /// Hex-encoded 16-byte single-use challenge nonce from the vehicle controller.
    pub nonce_hex: String,
}

#[utoipa::path(
    post,
    path = "/v1/devices/{device_id}/challenge",
    operation_id = "postChallenge",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Fresh single-use nonce", body = ChallengeResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 504, description = "The car did not answer in time (`timeout_unknown`)", body = ErrorBody))
)]
pub(super) async fn post_challenge(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<ChallengeResponse>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    let Some((req_id, nonce)) = state.relay.request_challenge(device_id).await else {
        return Err(timeout_unknown());
    };
    Ok(Json(ChallengeResponse {
        req_id,
        nonce_hex: encode_hex(&nonce),
    }))
}

/// Request body for `POST /v1/devices/{device_id}/command`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CommandRequest {
    /// Correlation ID returned by `POST /v1/devices/{device_id}/challenge`.
    pub req_id: u32,
    /// Hex-encoded [`AuthenticatedCommand`] in canonical `rstart-proto` wire format.
    pub authenticated_command_hex: String,
}

/// Response body returned by `POST /v1/devices/{device_id}/command`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CommandResponse {
    /// Command execution outcome reported by the vehicle controller.
    pub outcome: CommandOutcomeDto,
    /// Fresh telemetry snapshot returned alongside the command result.
    pub snapshot: TelemetrySnapshotDto,
}

#[utoipa::path(
    post,
    path = "/v1/devices/{device_id}/command",
    operation_id = "postCommand",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    request_body = CommandRequest,
    responses((status = 200, description = "Outcome and snapshot", body = CommandResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 504, description = "The car did not answer in time (`timeout_unknown`)", body = ErrorBody))
)]
pub(super) async fn post_command(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Json(body): Json<CommandRequest>,
) -> Result<Json<CommandResponse>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    let cmd_bytes = decode_hex(&body.authenticated_command_hex).map_err(|e| {
        let message = format!("invalid authenticated_command_hex: {e}");
        api_err(StatusCode::BAD_REQUEST, message)
    })?;
    let cmd = decode_authenticated_command(&cmd_bytes).map_err(|e| {
        let message = format!("malformed authenticated command: {e}");
        api_err(StatusCode::BAD_REQUEST, message)
    })?;

    match state
        .relay
        .execute_signed_command(device_id, body.req_id, cmd)
        .await
    {
        RelayCommandResult::Completed { outcome, snapshot } => Ok(Json(CommandResponse {
            outcome: CommandOutcomeDto::from(outcome),
            snapshot: TelemetrySnapshotDto::from(snapshot),
        })),
        RelayCommandResult::TimeoutUnknown => Err(timeout_unknown()),
    }
}

/// Request body for `POST /v1/devices/{device_id}/ota`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OtaUploadRequest {
    /// Monotonic firmware version number served to `OtaChunkReq` requests.
    pub version: u32,
    /// Standard base64-encoded raw firmware binary image.
    pub image_base64: String,
}

#[utoipa::path(
    post,
    path = "/v1/devices/{device_id}/ota",
    operation_id = "postOta",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    request_body = OtaUploadRequest,
    responses((status = 200, description = "Image registered", body = OtaUploadResponse), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody))
)]
pub(super) async fn post_ota(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Json(body): Json<OtaUploadRequest>,
) -> Result<Json<OtaUploadResponse>, ApiError> {
    let _device_id = parse_device_id(&device_id_hex)?;
    let image = BASE64_STANDARD.decode(&body.image_base64).map_err(|e| {
        let message = format!("invalid image_base64: {e}");
        api_err(StatusCode::BAD_REQUEST, message)
    })?;
    if image.is_empty() || image.len() > OTA_SLOT_BYTES {
        let message = format!("the image must have 1 to {OTA_SLOT_BYTES} bytes");
        return Err(api_err(StatusCode::BAD_REQUEST, message));
    }
    let size = image.len() as u64;
    state.relay.register_ota_image(body.version, image).await;
    Ok(Json(OtaUploadResponse {
        status: "registered".to_string(),
        version: body.version,
        size,
    }))
}

/// Response body of `POST /v1/devices/{device_id}/ota`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OtaUploadResponse {
    /// Always `"registered"`.
    pub status: String,
    /// The registered firmware version.
    pub version: u32,
    /// Image size in bytes.
    pub size: u64,
}

/// Request body for `POST /v1/devices/{device_id}/maintenance/log-oil-change`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct LogOilChangeRequest {
    /// Vehicle odometer reading in kilometers at the time of service.
    pub odometer_km: u32,
    /// Optional updated oil-change interval in kilometers.
    pub interval_km: Option<u32>,
}

#[utoipa::path(
    post,
    path = "/v1/devices/{device_id}/maintenance/log-oil-change",
    operation_id = "logOilChange",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    request_body = LogOilChangeRequest,
    responses((status = 200, description = "Updated maintenance status", body = MaintenanceDto), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn post_log_oil_change(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Json(body): Json<LogOilChangeRequest>,
) -> Result<Json<MaintenanceDto>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    state
        .relay
        .log_oil_change(device_id, body.odometer_km, body.interval_km)
        .await
        .map_err(edit_err)?;
    maintenance(&state, device_id).await.map(Json)
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/maintenance",
    operation_id = "getMaintenance",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Maintenance status", body = MaintenanceDto), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_maintenance(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<MaintenanceDto>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    maintenance(&state, device_id).await.map(Json)
}

async fn maintenance(state: &ApiState, device_id: [u8; 8]) -> Result<MaintenanceDto, ApiError> {
    let (record, odometer_km) = state
        .relay
        .maintenance(device_id)
        .await
        .ok_or_else(not_found_device)?;
    Ok(MaintenanceDto::from_record(record, odometer_km))
}

#[utoipa::path(
    get,
    path = "/v1/devices/{device_id}/settings",
    operation_id = "getSettings",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    responses((status = 200, description = "Settings (defaults if never saved)", body = Settings), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn get_settings(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Json<Settings>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    state
        .relay
        .settings(device_id)
        .await
        .map(Json)
        .ok_or_else(not_found_device)
}

#[utoipa::path(
    put,
    path = "/v1/devices/{device_id}/settings",
    operation_id = "putSettings",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    request_body = Settings,
    responses((status = 200, description = "The stored settings", body = Settings), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody), (status = 404, description = "Unknown device", body = ErrorBody))
)]
pub(super) async fn put_settings(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Json(body): Json<Settings>,
) -> Result<Json<Settings>, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    state
        .relay
        .put_settings(device_id, body)
        .await
        .map(Json)
        .map_err(edit_err)
}

/// Request body of `PUT /v1/devices/{device_id}/push-token`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct PushTokenRequest {
    /// APNs token as 64 to 512 hex digits (any case).
    pub token_hex: String,
    /// What the token is for; `alert` when left out.
    pub kind: Option<PushTokenKind>,
}

/// Stores the phone's APNs token for the device. The device need not be registered yet.
/// Re-sending a token makes it the newest; the oldest is dropped beyond eight per device and kind.
#[utoipa::path(
    put,
    path = "/v1/devices/{device_id}/push-token",
    operation_id = "putPushToken",
    params(("device_id" = String, Path, description = "Device id, 16 hex digits")),
    request_body = PushTokenRequest,
    responses((status = 204, description = "Stored"), (status = 400, description = "Bad input", body = ErrorBody), (status = 401, description = "Missing or wrong bearer token", body = ErrorBody))
)]
pub(super) async fn put_push_token(
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
    Json(body): Json<PushTokenRequest>,
) -> Result<StatusCode, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    state
        .relay
        .register_push_token(device_id, body.kind.unwrap_or_default(), &body.token_hex)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(edit_err)
}

/// Maximum wire size of an [`AuthenticatedCommand`] (header + largest command variant `OtaBegin` + signature).
const MAX_AUTH_CMD_WIRE_LEN: usize = 256;

/// Encodes an [`AuthenticatedCommand`] using the canonical `rstart-proto` wire layout.
pub fn encode_authenticated_command(cmd: &AuthenticatedCommand) -> Vec<u8> {
    let mut buf = [0u8; MAX_AUTH_CMD_WIRE_LEN];
    let len = cmd
        .encode_wire(&mut buf)
        .expect("MAX_AUTH_CMD_WIRE_LEN fits any AuthenticatedCommand");
    buf[..len].to_vec()
}

/// Decodes an [`AuthenticatedCommand`] from the canonical `rstart-proto` wire layout.
pub fn decode_authenticated_command(bytes: &[u8]) -> Result<AuthenticatedCommand, String> {
    AuthenticatedCommand::decode_wire(bytes).map_err(|e| format!("{e:?}"))
}
