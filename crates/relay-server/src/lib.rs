//! `relay-server`: Tokio raw-UDP relay server terminating Noise-IK sessions from
//! remote-start vehicle controllers.
//!
//! # Architecture & Security Properties
//! - Follows a car when its mobile network gives it another address: only a frame that the car
//!   itself has encrypted moves its session there (see `link.rs`).
//! - Enforces a strict configurable command TTL (default `15 s`) with 1-RTT challenge-response;
//!   never queues stale actuation commands for offline vehicles. Only the challenge step waits
//!   (up to `challenge_hold`, default `90 s`) for a car that is briefly off LTE.
//! - Sends the car the current time (`TimeSync`) after each handshake and in answer to each
//!   keepalive. Unanswered keepalives tell the car that this process has lost its session.
//! - Deduplicates `TelemetryPush` batches using bounded FIFO windows and `AlertPush` events
//!   durably (see `alerts.rs`), updates device shadow state, and invokes a pluggable
//!   [`AlertNotifier`].
//! - Stores the device offline log (`LogPush`) durably and acks it with a cursor.
//! - Serves signed OTA binary chunks (`<= 512 B`) on `OtaChunkReq`.
//! - Never holds the client Ed25519 command-signing key; commands are signed end-to-end by
//!   the client against the vehicle's single-use challenge nonce.

/// Authenticated HTTP and WebSocket client API adapter.
pub mod api;
/// Apple Push Notification service (APNs) ES256 alert notifier.
pub mod apns;
/// Park-time climate reminder decision.
pub mod climate;
/// JSON/environment configuration loading, validation, and hex utilities.
pub mod config;
/// Durable ingest of the device offline log (`LogPush`).
pub mod device_log;
/// When widgets and controls should reload.
pub mod glance_push;
/// Local clock time.
pub mod local_time;
/// The app's notification wording and identifiers, mirrored for APNs pushes.
pub mod notification_copy;
/// NSERB price parsing, price book, and cost math.
pub mod prices;
/// APNs device tokens registered by the app.
pub mod push_tokens;
/// Persisted record types (trips, fill-ups, calibration).
pub mod records;
/// The remote run shown by the Live Activity.
pub mod run_activity;
/// Per-device settings and oil changes.
pub mod settings;
/// Append-only JSON-lines persistence.
pub mod store;
/// Environment Canada forecast lookup.
pub mod weather;

mod alerts;
mod cars;
mod clock;
mod commands;
mod edit_error;
mod effect;
mod fuel;
mod inventory;
mod link;
mod lock_screen;
mod notify;
mod ota;
mod parks;
mod refuels;
mod relay;
mod requests;
mod runs;
mod state;
mod tasks;
mod trips;
mod zones;

pub use cars::DeviceShadow;
pub use commands::RelayCommandResult;
pub use config::RelayConfig;
pub use effect::RelayEvent;
pub use notify::{
    AlertNotifier, PushNotification, RecordingAlertNotifier, CATEGORY_WALK_AWAY_UNLOCKED,
};
pub use relay::{spawn_relay, RelayHandle};

#[cfg(test)]
mod purchase_tests;
#[cfg(test)]
mod test_support;
