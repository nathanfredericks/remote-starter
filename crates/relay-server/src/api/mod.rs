//! Authenticated HTTP & WebSocket API for iOS and web clients talking to `relay-server`.
//!
//! # Security Properties
//! - All `/v1/*` endpoints require `Authorization: Bearer <token>`.
//! - How long the comparison of the token takes tells nothing about it (see
//!   `require_bearer_auth`).
//! - Commands are end-to-end signed by the client with Ed25519 against a single-use vehicle
//!   challenge nonce obtained from `POST /v1/devices/{device_id}/challenge`.

mod control;
mod drives;
mod dto;
/// OpenAPI document for these routes and the WebSocket frames (`crates/relay-server/openapi.json`).
pub mod openapi;
mod ws;

use std::net::SocketAddr;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::watch;
use utoipa::ToSchema;

use crate::config::decode_hex_array;
use crate::edit_error::EditError;
use crate::RelayHandle;

// `openapi.rs` names every handler `super::name`, and that path is part of the document.
pub use control::*;
pub use drives::*;
pub use dto::*;

#[derive(Clone)]
struct ApiState {
    relay: RelayHandle,
    /// SHA-256 of the configured bearer token.
    expected_token_hash: [u8; 32],
}

/// Handle to a running HTTP/WebSocket API server.
pub struct HttpApiHandle {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<()>,
    /// Closed when the server task ends.
    running: watch::Receiver<()>,
}

impl HttpApiHandle {
    /// Returns the bound local TCP socket address of the HTTP/WS API server.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Triggers graceful shutdown of the HTTP/WS API server.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }

    /// Returns when the server task has ended: after [`Self::shutdown`], or because it panicked.
    pub async fn stopped(&self) {
        let _ = self.running.clone().changed().await;
    }
}

/// Builds the Axum [`Router`] for the relay HTTP/WS API.
pub(crate) fn router(relay: RelayHandle, ios_bearer_token: String) -> Router {
    let expected_token_hash: [u8; 32] = Sha256::digest(ios_bearer_token.as_bytes()).into();
    let state = ApiState {
        relay,
        expected_token_hash,
    };

    let v1 = Router::new()
        .route("/devices/{device_id}/status", get(get_device_status))
        .route("/devices/{device_id}/challenge", post(post_challenge))
        .route("/devices/{device_id}/command", post(post_command))
        // A full 1.5 MiB slot image is just over axum's 2 MiB default once base64-encoded.
        .route(
            "/devices/{device_id}/ota",
            post(post_ota).layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route(
            "/devices/{device_id}/maintenance/log-oil-change",
            post(post_log_oil_change),
        )
        .route("/devices/{device_id}/maintenance", get(get_maintenance))
        .route("/devices/{device_id}/fuel-inventory", get(get_inventory))
        .route(
            "/devices/{device_id}/fuel-inventory/history",
            get(get_inventory_history),
        )
        .route("/devices/{device_id}/idle-sessions", get(get_idle_sessions))
        .route("/devices/{device_id}/trips", get(get_trips))
        .route(
            "/devices/{device_id}/distance-history",
            get(get_distance_history),
        )
        .route(
            "/devices/{device_id}/refuels",
            get(get_refuels).post(post_refuel),
        )
        .route(
            "/devices/{device_id}/refuels/{refuel_id}",
            patch(patch_refuel).delete(delete_refuel),
        )
        .route("/devices/{device_id}/fuel-prices", get(get_fuel_prices))
        .route(
            "/devices/{device_id}/settings",
            get(get_settings).put(put_settings),
        )
        .route("/devices/{device_id}/push-token", put(put_push_token))
        .route("/devices/{device_id}/ws", get(ws::ws_device_events))
        .layer(middleware::map_response(document_rejection))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer_auth,
        ));

    Router::new()
        .route("/healthz", get(healthz))
        .nest("/v1", v1)
        .with_state(state)
}

/// Spawns the Axum HTTP/WebSocket API server on `bind_addr`.
pub async fn spawn_http_api(
    bind_addr: SocketAddr,
    relay: RelayHandle,
    ios_bearer_token: String,
) -> Result<HttpApiHandle, std::io::Error> {
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    let app = router(relay, ios_bearer_token);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(());
    let (running_tx, running) = watch::channel(());

    tokio::spawn(async move {
        let _running = running_tx;
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.changed().await;
            })
            .await;
    });

    Ok(HttpApiHandle {
        local_addr,
        shutdown_tx,
        running,
    })
}

async fn healthz() -> StatusCode {
    StatusCode::OK
}

/// Middleware enforcing `Authorization: Bearer <token>` on `/v1/*` routes.
///
/// Both the incoming bearer token and the expected token are SHA-256 hashed prior to
/// [`ConstantTimeEq::ct_eq`] so that comparing fixed 32-byte digests never leaks the
/// expected token's length via early-return timing.
async fn require_bearer_auth(State(state): State<ApiState>, req: Request, next: Next) -> Response {
    let authorized = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|provided| {
            let provided_hash: [u8; 32] = Sha256::digest(provided.as_bytes()).into();
            bool::from(provided_hash.ct_eq(&state.expected_token_hash))
        })
        .unwrap_or(false);

    if !authorized {
        return api_err(StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    next.run(req).await
}

/// axum refuses a request that does not fit a route (a value of the wrong type, a body that is too
/// large) with one of several codes and plain text. The documented answer is 400 with [`ErrorBody`].
async fn document_rejection(response: Response) -> Response {
    let content_type = response.headers().get(header::CONTENT_TYPE);
    let is_text = content_type.is_some_and(|t| t.as_bytes().starts_with(b"text/plain"));
    if !(response.status().is_client_error() && is_text) {
        return response;
    }
    let reason = to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    api_err(StatusCode::BAD_REQUEST, String::from_utf8_lossy(&reason)).into_response()
}

fn parse_device_id(hex_id: &str) -> Result<[u8; 8], ApiError> {
    decode_hex_array::<8>(hex_id).map_err(|e| {
        let message = format!("invalid device_id: {e}");
        api_err(StatusCode::BAD_REQUEST, message)
    })
}

/// As [`parse_device_id`], for a route that needs a registered car.
async fn registered_device(state: &ApiState, hex_id: &str) -> Result<[u8; 8], ApiError> {
    let device_id = parse_device_id(hex_id)?;
    let shadow = state.relay.shadow_state(device_id).await;
    shadow.map(|_| device_id).ok_or_else(not_found_device)
}

type ApiError = (StatusCode, Json<serde_json::Value>);

/// Body of every error response: `{"error": "message"}`.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ErrorBody {
    /// Human-readable reason (`"timeout_unknown"` for 504).
    pub error: String,
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> ApiError {
    (status, Json(serde_json::json!({ "error": msg.into() })))
}

fn timeout_unknown() -> ApiError {
    api_err(StatusCode::GATEWAY_TIMEOUT, "timeout_unknown")
}

fn not_found_device() -> ApiError {
    api_err(StatusCode::NOT_FOUND, "device not found")
}

fn edit_err(e: EditError) -> ApiError {
    match e {
        EditError::Storage => api_err(StatusCode::INTERNAL_SERVER_ERROR, "Storage failed"),
        EditError::UnknownDevice => not_found_device(),
        EditError::UnknownRefuel => api_err(StatusCode::NOT_FOUND, "refuel not found"),
        EditError::Invalid(m) => api_err(StatusCode::BAD_REQUEST, m),
    }
}
