//! Configuration loading, validation, and hexadecimal encoding helpers for `relay-server`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rstart_proto::x25519_public_from_secret;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::local_time::{LocalTime, HALIFAX};
use crate::notify::{AlertNotifier, NoopAlertNotifier};
use crate::push_tokens::PushTokens;

/// Default strict command TTL in seconds (`15 s`).
const DEFAULT_COMMAND_TTL_SECS: u64 = 15;
/// Default challenge hold in seconds (`90 s`): how long a challenge request waits for a car
/// that is off LTE (modem power-on plus the parked GNSS window).
const DEFAULT_CHALLENGE_HOLD_SECS: u64 = 90;
/// Default vehicle online liveness window in seconds (`1300 s`): over twice the car's longest
/// keepalive interval (600 s with a weak battery or over the data cap, else 180 s), so one lost
/// keepalive doesn't show a parked car as offline.
const DEFAULT_ONLINE_WINDOW_SECS: u64 = 1300;
/// Default oil-change service interval in kilometers (`8_000 km`).
const DEFAULT_OIL_INTERVAL_KM: u32 = 8_000;
/// Default number of `TelemetryPush` batch numbers remembered per vehicle.
const DEFAULT_MAX_DEDUP_WINDOW: usize = 1024;
/// Default size of the fuel tank in litres.
const DEFAULT_TANK_LITRES: f64 = 51.1;
/// Default litres that the full range of the fuel gauge stands for.
const DEFAULT_GAUGE_FULL_LITRES: f64 = 53.3;
/// Accepted tank sizes and gauge ranges in litres.
const TANK_LITRES: std::ops::RangeInclusive<f64> = 1.0..=1000.0;
/// Accepted standard time offsets from UTC in minutes.
const UTC_OFFSET_MINUTES: std::ops::RangeInclusive<i32> = -720..=840;
/// Default HTTP request timeout for APNs delivery in seconds (`10 s`).
const DEFAULT_APNS_TIMEOUT_SECS: u64 = 10;
/// Default ES256 APNs JWT cache TTL in seconds (`3000 s` = 50 minutes; Apple allows 60 minutes).
const DEFAULT_JWT_CACHE_TTL_SECS: u64 = 3000;

/// Default data directory for the JSON-lines store.
const DEFAULT_DATA_DIR: &str = "./relay-data";
/// Default interval for the price and weather refresh tasks (one hour).
const DEFAULT_FETCH_INTERVAL_SECS: u64 = 3600;

/// Insecure development default bearer token rejected when `require_prod_secrets` is enabled.
const DEV_INSECURE_BEARER_TOKEN: &str = "dev-insecure-token";
/// The token in `relay.example.json`, which anyone can read. Rejected like the development one.
const EXAMPLE_BEARER_TOKEN: &str = "replace-with-strong-random-bearer-token";

fn default_command_ttl_secs() -> u64 {
    DEFAULT_COMMAND_TTL_SECS
}

fn default_challenge_hold_secs() -> u64 {
    DEFAULT_CHALLENGE_HOLD_SECS
}

fn default_online_window_secs() -> u64 {
    DEFAULT_ONLINE_WINDOW_SECS
}

fn default_oil_interval_km() -> u32 {
    DEFAULT_OIL_INTERVAL_KM
}

fn default_max_dedup_window() -> usize {
    DEFAULT_MAX_DEDUP_WINDOW
}

fn default_tank_litres() -> f64 {
    DEFAULT_TANK_LITRES
}

fn default_gauge_full_litres() -> f64 {
    DEFAULT_GAUGE_FULL_LITRES
}

fn millilitres(litres: f64) -> u64 {
    (litres * 1000.0).round() as u64
}

fn default_data_dir() -> String {
    DEFAULT_DATA_DIR.to_string()
}

fn default_zones_path() -> String {
    crate::zones::DEFAULT_ZONES_PATH.to_string()
}

fn default_nserb_url() -> String {
    crate::prices::NSERB_URL.to_string()
}

fn default_weather_url() -> String {
    crate::weather::GEOMET_URL.to_string()
}

fn default_fetch_interval_secs() -> u64 {
    DEFAULT_FETCH_INTERVAL_SECS
}

fn default_true() -> bool {
    true
}

fn default_utc_offset_minutes() -> i32 {
    HALIFAX.utc_offset_minutes
}

fn default_apns_timeout_secs() -> u64 {
    DEFAULT_APNS_TIMEOUT_SECS
}

fn default_jwt_cache_ttl_secs() -> u64 {
    DEFAULT_JWT_CACHE_TTL_SECS
}

/// Top-level JSON configuration for the Remote Starter relay server.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerConfig {
    /// Socket address (`host:port`) for the UDP Noise-IK relay listener.
    pub udp_bind: String,
    /// Socket address (`host:port`) for the HTTP/WebSocket client API listener.
    pub http_bind: String,
    /// Hex-encoded 32-byte X25519 static private key for the relay's Noise-IK identity.
    pub server_static_priv_hex: String,
    /// Shared bearer token required on all `/v1/*` HTTP and WebSocket endpoints.
    pub ios_bearer_token: String,
    /// Strict command execution TTL in seconds (never queues stale actuation commands).
    #[serde(default = "default_command_ttl_secs")]
    pub command_ttl_secs: u64,
    /// Longest wait in seconds for a challenge when the car is off LTE. Signed commands are
    /// never held.
    #[serde(default = "default_challenge_hold_secs")]
    pub challenge_hold_secs: u64,
    /// Window in seconds within which a vehicle is considered online after its last authenticated datagram.
    #[serde(default = "default_online_window_secs")]
    pub online_window_secs: u64,
    /// Default oil-change service interval in kilometers for newly registered vehicles.
    #[serde(default = "default_oil_interval_km")]
    pub default_oil_interval_km: u32,
    /// How many `TelemetryPush` batch numbers are remembered per vehicle, to know a repeat.
    #[serde(default = "default_max_dedup_window")]
    pub max_dedup_window: usize,
    /// Size of the fuel tank in litres.
    #[serde(default = "default_tank_litres")]
    pub tank_litres: f64,
    /// Litres that the full range of the fuel gauge stands for. A rise of the gauge is taken as
    /// this much fuel until corrected fill-ups tell better.
    #[serde(default = "default_gauge_full_litres")]
    pub gauge_full_litres: f64,
    /// Minutes from UTC to local standard time, for the day and hour of the climate reminder.
    #[serde(default = "default_utc_offset_minutes")]
    pub utc_offset_minutes: i32,
    /// Whether local time has daylight saving, by the North American rules.
    #[serde(default = "default_true")]
    pub daylight_saving: bool,
    /// When `true`, startup validation rejects development default secrets (`"42..."` key and
    /// `"dev-insecure-token"`) whatever the listen addresses are.
    #[serde(default)]
    pub require_prod_secrets: bool,
    /// Lets the development secrets run on a non-loopback listen address. Off by default: with
    /// `udp_bind` or `http_bind` on anything but a loopback address, startup refuses the dev key
    /// and dev token unless this is `true`.
    #[serde(default)]
    pub allow_dev_secrets: bool,
    /// Pre-registered authorized vehicle controllers.
    #[serde(default)]
    pub devices: Vec<DeviceEntry>,
    /// Optional Apple Push Notification service (APNs) configuration.
    #[serde(default)]
    pub apns: Option<ApnsConfig>,
    /// Directory of the relay's data files.
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    /// Path of `ns-price-zones.geojson`; an embedded copy is used when it cannot be read.
    #[serde(default = "default_zones_path")]
    pub zones_path: String,
    /// NSERB zone price page URL. Empty switches the price download off.
    #[serde(default = "default_nserb_url")]
    pub nserb_url: String,
    /// Environment Canada GeoMet citypage items endpoint. Empty switches the forecast download off.
    #[serde(default = "default_weather_url")]
    pub weather_url: String,
    /// Seconds between price and weather refreshes (default 3600).
    #[serde(default = "default_fetch_interval_secs")]
    pub fetch_interval_secs: u64,
    /// Set to `false` to disable the price scraper and weather refresh entirely.
    #[serde(default = "default_true")]
    pub external_fetch_enabled: bool,
}

/// Authorized vehicle device registration entry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// Hex-encoded 8-byte unique vehicle controller identifier.
    pub device_id_hex: String,
    /// Hex-encoded 32-byte X25519 static public key of the vehicle controller.
    pub device_static_pub_hex: String,
}

/// Apple Push Notification service (APNs) configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApnsConfig {
    /// Optional HTTP base URL override (used in integration tests to point at a local mock server).
    #[serde(default)]
    pub endpoint_override: Option<String>,
    /// When `true`, targets Apple's sandbox APNs endpoint; otherwise targets production APNs.
    pub sandbox: bool,
    /// Apple Developer Team ID (`iss` claim in the ES256 JWT).
    pub team_id: String,
    /// APNs authentication key ID (`kid` header in the ES256 JWT).
    pub key_id: String,
    /// Filesystem path to the PKCS#8 PEM `.p8` P-256 private key downloaded from Apple Developer.
    pub p8_pem_path: String,
    /// iOS application bundle identifier (`apns-topic` HTTP header).
    pub bundle_id: String,
    /// HTTP request timeout in seconds for each APNs delivery attempt.
    #[serde(default = "default_apns_timeout_secs")]
    pub apns_timeout_secs: u64,
    /// ES256 JWT cache TTL in seconds. Apple rejects tokens older than 60 minutes, and ones that
    /// change more often than every 20 minutes.
    #[serde(default = "default_jwt_cache_ttl_secs")]
    pub jwt_cache_ttl_secs: u64,
    /// Hex-encoded APNs device tokens to notify on vehicle alerts.
    #[serde(default)]
    pub device_tokens: Vec<String>,
}

impl ApnsConfig {
    /// Rejects settings with which Apple refuses pushes or no push can be sent.
    fn validate(&self) -> Result<(), String> {
        for (name, value) in [
            ("team_id", &self.team_id),
            ("key_id", &self.key_id),
            ("bundle_id", &self.bundle_id),
        ] {
            if value.trim().is_empty() {
                return Err(format!("apns.{name} must not be empty"));
            }
        }
        if !(1200..=3600).contains(&self.jwt_cache_ttl_secs) {
            return Err("apns.jwt_cache_ttl_secs must be 1200 to 3600".to_string());
        }
        if self.apns_timeout_secs == 0 {
            return Err("apns.apns_timeout_secs must be at least 1".to_string());
        }
        Ok(())
    }
}

impl ServerConfig {
    /// Loads [`ServerConfig`] from a JSON file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|e| format!("failed to read config {}: {e}", path.as_ref().display()))?;
        serde_json::from_str(&raw).map_err(|e| format!("failed to parse config JSON: {e}"))
    }

    /// Builds a fallback [`ServerConfig`] from environment variables.
    ///
    /// Recognized variables:
    /// - `RELAY_BIND_ADDR` (default `127.0.0.1:4141`)
    /// - `RELAY_HTTP_BIND_ADDR` (default `127.0.0.1:8080`)
    /// - `RELAY_STATIC_PRIV_HEX` (default `"42"` repeated 32 times)
    /// - `RELAY_IOS_BEARER_TOKEN` (default `"dev-insecure-token"`)
    /// - `RELAY_DATA_DIR` (default `./relay-data`)
    /// - `RELAY_REQUIRE_PROD_SECRETS` (`"1"` or `"true"` to enforce production secrets on any
    ///   address)
    /// - `RELAY_ALLOW_DEV_SECRETS` (`"1"` or `"true"` to run the dev key and token on a
    ///   non-loopback address; never in production)
    pub fn from_env() -> Self {
        let udp_bind =
            std::env::var("RELAY_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:4141".to_string());
        let http_bind =
            std::env::var("RELAY_HTTP_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
        let server_static_priv_hex =
            std::env::var("RELAY_STATIC_PRIV_HEX").unwrap_or_else(|_| "42".repeat(32));
        let ios_bearer_token = std::env::var("RELAY_IOS_BEARER_TOKEN")
            .unwrap_or_else(|_| DEV_INSECURE_BEARER_TOKEN.to_string());
        let require_prod_secrets = std::env::var("RELAY_REQUIRE_PROD_SECRETS")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let allow_dev_secrets = std::env::var("RELAY_ALLOW_DEV_SECRETS")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        Self {
            udp_bind,
            http_bind,
            server_static_priv_hex,
            ios_bearer_token,
            command_ttl_secs: DEFAULT_COMMAND_TTL_SECS,
            challenge_hold_secs: DEFAULT_CHALLENGE_HOLD_SECS,
            online_window_secs: DEFAULT_ONLINE_WINDOW_SECS,
            default_oil_interval_km: DEFAULT_OIL_INTERVAL_KM,
            max_dedup_window: DEFAULT_MAX_DEDUP_WINDOW,
            tank_litres: DEFAULT_TANK_LITRES,
            gauge_full_litres: DEFAULT_GAUGE_FULL_LITRES,
            utc_offset_minutes: HALIFAX.utc_offset_minutes,
            daylight_saving: HALIFAX.daylight_saving,
            require_prod_secrets,
            allow_dev_secrets,
            devices: Vec::new(),
            apns: None,
            data_dir: std::env::var("RELAY_DATA_DIR").unwrap_or_else(|_| default_data_dir()),
            zones_path: default_zones_path(),
            nserb_url: default_nserb_url(),
            weather_url: default_weather_url(),
            fetch_interval_secs: DEFAULT_FETCH_INTERVAL_SECS,
            external_fetch_enabled: true,
        }
    }

    /// `true` when the dev key and dev token must be refused: `require_prod_secrets` is set, or
    /// a listen address is not loopback and `allow_dev_secrets` is not set. An address that does
    /// not parse counts as not loopback.
    fn enforces_prod_secrets(&self) -> bool {
        let loopback = |addr: &str| {
            addr.parse::<std::net::SocketAddr>()
                .is_ok_and(|a| a.ip().is_loopback())
        };
        self.require_prod_secrets
            || (!self.allow_dev_secrets && !(loopback(&self.udp_bind) && loopback(&self.http_bind)))
    }

    /// Validates configuration invariants and rejects insecure development default secrets when
    /// [`Self::enforces_prod_secrets`] says so.
    pub fn validate(&self) -> Result<(), String> {
        let _ = self.server_static_priv()?;
        if self.data_dir.trim().is_empty() {
            return Err("data_dir must not be empty".to_string());
        }
        if self.fetch_interval_secs < 60 {
            return Err("fetch_interval_secs must be at least 60".to_string());
        }
        for (name, litres) in [
            ("tank_litres", self.tank_litres),
            ("gauge_full_litres", self.gauge_full_litres),
        ] {
            if !TANK_LITRES.contains(&litres) {
                return Err(format!("{name} must be 1 to 1000"));
            }
        }
        if !UTC_OFFSET_MINUTES.contains(&self.utc_offset_minutes) {
            return Err("utc_offset_minutes must be -720 to 840".to_string());
        }
        if let Some(apns) = &self.apns {
            apns.validate()?;
        }
        if self.enforces_prod_secrets() {
            let dev_priv_hex = "42".repeat(32);
            if self
                .server_static_priv_hex
                .trim()
                .eq_ignore_ascii_case(&dev_priv_hex)
            {
                return Err(
                    "refusing the default development server_static_priv_hex (production secrets are required unless both listen addresses are loopback; set allow_dev_secrets only for a throwaway test)"
                        .to_string(),
                );
            }
            let token = self.ios_bearer_token.trim();
            if ["", DEV_INSECURE_BEARER_TOKEN, EXAMPLE_BEARER_TOKEN].contains(&token) {
                return Err(
                    "refusing the default, example or empty ios_bearer_token (production secrets are required unless both listen addresses are loopback; set allow_dev_secrets only for a throwaway test)"
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    /// Decodes the 32-byte server Noise-IK static private key.
    pub fn server_static_priv(&self) -> Result<[u8; 32], String> {
        decode_hex_array::<32>(&self.server_static_priv_hex)
    }
}

/// Runtime configuration for [`crate::spawn_relay`].
#[derive(Clone)]
pub struct RelayConfig {
    /// 32-byte X25519 static private key for the relay's Noise-IK identity.
    pub server_static_priv: [u8; 32],
    /// Strict command execution TTL (default `15 s`).
    pub command_ttl: Duration,
    /// Longest wait for a challenge when the car is off LTE (default `90 s`).
    pub challenge_hold: Duration,
    /// Window within which a vehicle is considered online after its last authenticated datagram.
    pub online_window: Duration,
    /// Default oil-change interval in kilometers for newly registered vehicles.
    pub default_oil_interval_km: u32,
    /// How many `TelemetryPush` batch numbers are remembered per vehicle, to know a repeat.
    pub max_dedup_window: usize,
    /// Size of the fuel tank in millilitres (default `51_100`).
    pub tank_ml: u64,
    /// Millilitres that the full range of the fuel gauge stands for (default `53_300`).
    pub gauge_full_ml: u64,
    /// Local time for the day and hour of the climate reminder (default Halifax).
    pub local_time: LocalTime,
    /// Alert notification sink invoked on newly deduplicated vehicle alerts.
    pub alert_notifier: Arc<dyn AlertNotifier>,
    /// APNs tokens registered by the app; `None` loads them from the store in [`crate::spawn_relay`].
    /// Pass the same set to the APNs notifier so pushes reach registered phones.
    pub push_tokens: Option<PushTokens>,
    /// Data directory for the JSON-lines store (`None` keeps everything in memory).
    pub data_dir: Option<PathBuf>,
    /// Path of the price zone GeoJSON (`None` or unreadable uses the embedded copy).
    pub zones_path: Option<PathBuf>,
    /// NSERB zone price page URL.
    pub price_url: String,
    /// GeoMet citypage items endpoint.
    pub weather_url: String,
    /// Time between two refreshes of the prices and the weather (default one hour).
    pub fetch_interval: Duration,
    /// Allow outbound price and weather fetches (off by default so tests and simulators never
    /// touch the network).
    pub external_fetch: bool,
    pub(crate) clock: Clock,
}

impl RelayConfig {
    /// Creates a [`RelayConfig`] with sensible production defaults for the given static private key.
    pub fn new(server_static_priv: [u8; 32]) -> Self {
        Self {
            server_static_priv,
            command_ttl: Duration::from_secs(DEFAULT_COMMAND_TTL_SECS),
            challenge_hold: Duration::from_secs(DEFAULT_CHALLENGE_HOLD_SECS),
            online_window: Duration::from_secs(DEFAULT_ONLINE_WINDOW_SECS),
            default_oil_interval_km: DEFAULT_OIL_INTERVAL_KM,
            max_dedup_window: DEFAULT_MAX_DEDUP_WINDOW,
            tank_ml: millilitres(DEFAULT_TANK_LITRES),
            gauge_full_ml: millilitres(DEFAULT_GAUGE_FULL_LITRES),
            local_time: HALIFAX,
            alert_notifier: Arc::new(NoopAlertNotifier),
            push_tokens: None,
            data_dir: None,
            zones_path: None,
            price_url: crate::prices::NSERB_URL.to_string(),
            weather_url: crate::weather::GEOMET_URL.to_string(),
            fetch_interval: Duration::from_secs(DEFAULT_FETCH_INTERVAL_SECS),
            external_fetch: false,
            clock: Clock::default(),
        }
    }

    /// The settings of a config file, without push notifications. Takes [`ServerConfig`] apart
    /// field by field, so that a new setting cannot be left out here.
    pub fn from_server(server: &ServerConfig) -> Result<Self, String> {
        let ServerConfig {
            server_static_priv_hex: _,
            command_ttl_secs,
            challenge_hold_secs,
            online_window_secs,
            default_oil_interval_km,
            max_dedup_window,
            tank_litres,
            gauge_full_litres,
            utc_offset_minutes,
            daylight_saving,
            data_dir,
            zones_path,
            nserb_url,
            weather_url,
            fetch_interval_secs,
            external_fetch_enabled,
            // Not for the UDP relay itself.
            udp_bind: _,
            http_bind: _,
            ios_bearer_token: _,
            require_prod_secrets: _,
            allow_dev_secrets: _,
            devices: _,
            apns: _,
        } = server;
        Ok(Self {
            server_static_priv: server.server_static_priv()?,
            command_ttl: Duration::from_secs(*command_ttl_secs),
            challenge_hold: Duration::from_secs(*challenge_hold_secs),
            online_window: Duration::from_secs(*online_window_secs),
            default_oil_interval_km: *default_oil_interval_km,
            max_dedup_window: (*max_dedup_window).max(1),
            tank_ml: millilitres(*tank_litres),
            gauge_full_ml: millilitres(*gauge_full_litres),
            local_time: LocalTime {
                utc_offset_minutes: *utc_offset_minutes,
                daylight_saving: *daylight_saving,
            },
            alert_notifier: Arc::new(NoopAlertNotifier),
            push_tokens: None,
            data_dir: Some(data_dir.into()),
            zones_path: Some(zones_path.into()),
            price_url: nserb_url.clone(),
            weather_url: weather_url.clone(),
            fetch_interval: Duration::from_secs(*fetch_interval_secs),
            external_fetch: *external_fetch_enabled,
            clock: Clock::default(),
        })
    }

    /// Replaces the system clock, in Unix seconds.
    pub fn with_clock(mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.clock = Clock::new(clock);
        self
    }

    /// Keeps the relay's data files in `dir`.
    pub fn with_data_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(dir.into());
        self
    }

    /// Overrides the NSERB page URL.
    pub fn with_price_url(mut self, url: impl Into<String>) -> Self {
        self.price_url = url.into();
        self
    }

    /// Overrides the GeoMet citypage endpoint.
    pub fn with_weather_url(mut self, url: impl Into<String>) -> Self {
        self.weather_url = url.into();
        self
    }

    /// Overrides the hourly refresh interval.
    pub fn with_fetch_interval(mut self, interval: Duration) -> Self {
        self.fetch_interval = interval;
        self
    }

    /// Enables or disables outbound price and weather fetches.
    pub fn with_external_fetch(mut self, enabled: bool) -> Self {
        self.external_fetch = enabled;
        self
    }

    /// Overrides the strict command execution TTL.
    pub fn with_command_ttl(mut self, ttl: Duration) -> Self {
        self.command_ttl = ttl;
        self
    }

    /// Overrides how long a challenge request waits for a car that is off LTE.
    pub fn with_challenge_hold(mut self, hold: Duration) -> Self {
        self.challenge_hold = hold;
        self
    }

    /// Sets the [`AlertNotifier`] invoked when new alerts arrive from vehicles.
    pub fn with_alert_notifier(mut self, notifier: Arc<dyn AlertNotifier>) -> Self {
        self.alert_notifier = notifier;
        self
    }

    /// Shares an APNs token set (normally the one also given to the APNs notifier).
    pub fn with_push_tokens(mut self, tokens: PushTokens) -> Self {
        self.push_tokens = Some(tokens);
        self
    }

    /// Derives the 32-byte X25519 static public key corresponding to [`Self::server_static_priv`].
    pub fn server_static_pub(&self) -> [u8; 32] {
        x25519_public_from_secret(&self.server_static_priv)
    }
}

/// Decodes a hex string into a fixed-size byte array of length `N`.
pub fn decode_hex_array<const N: usize>(hex: &str) -> Result<[u8; N], String> {
    let bytes = decode_hex(hex)?;
    if bytes.len() != N {
        return Err(format!(
            "expected {N} bytes ({} hex chars), got {} bytes",
            N * 2,
            bytes.len()
        ));
    }
    let mut out = [0u8; N];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// Decodes an even-length hexadecimal string into bytes.
pub fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err("hex string must have even length".to_string());
    }
    if let Some(i) = s.bytes().position(|b| !b.is_ascii_hexdigit()) {
        return Err(format!("invalid hex at offset {i}"));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        let b = u8::from_str_radix(&s[i..i + 2], 16)
            .map_err(|e| format!("invalid hex at offset {i}: {e}"))?;
        out.push(b);
    }
    Ok(out)
}

/// Encodes a byte slice as lowercase hexadecimal.
pub fn encode_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A loopback development config built without reading any `RELAY_*` variable.
    fn dev_config() -> ServerConfig {
        let mut cfg = ServerConfig::from_env();
        cfg.udp_bind = "127.0.0.1:4141".to_string();
        cfg.http_bind = "127.0.0.1:8080".to_string();
        cfg.server_static_priv_hex = "42".repeat(32);
        cfg.ios_bearer_token = DEV_INSECURE_BEARER_TOKEN.to_string();
        cfg.require_prod_secrets = false;
        cfg.allow_dev_secrets = false;
        cfg.data_dir = default_data_dir();
        cfg
    }

    /// With a weak battery, or over its data cap, the car is silent for longest.
    #[test]
    fn one_lost_keepalive_never_shows_the_car_as_offline() {
        let car = rstart_core::PowerGpsConfig::default_config();
        let silence_ms = 2 * car.low_batt_keepalive_ms;
        assert!(DEFAULT_ONLINE_WINDOW_SECS * 1000 > silence_ms);
    }

    #[test]
    fn decode_hex_rejects_non_hex_without_panicking() {
        assert_eq!(decode_hex("0aFF").unwrap(), vec![0x0a, 0xff]);
        // Two-byte character at an odd offset: byte slicing used to panic here.
        assert!(decode_hex("a\u{e9}aaaaaaaaaaaaa").is_err());
        // `from_str_radix` alone accepts a sign.
        assert!(decode_hex("+1+2").is_err());
    }

    #[test]
    fn require_prod_secrets_rejects_dev_defaults() {
        let mut cfg = dev_config();
        cfg.server_static_priv_hex = "42".repeat(32);
        cfg.ios_bearer_token = DEV_INSECURE_BEARER_TOKEN.to_string();
        cfg.require_prod_secrets = false;
        assert!(cfg.validate().is_ok());

        cfg.require_prod_secrets = true;
        assert!(cfg.validate().is_err());

        // Fixing only the static key should still fail on the dev bearer token.
        cfg.server_static_priv_hex = "11".repeat(32);
        assert!(cfg.validate().is_err());

        // Fixing both passes production validation.
        cfg.ios_bearer_token = "prod-strong-random-token".to_string();
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn dev_secrets_run_on_loopback_without_extra_configuration() {
        let cfg = dev_config();
        assert_eq!(cfg.server_static_priv_hex, "42".repeat(32));
        assert_eq!(cfg.ios_bearer_token, DEV_INSECURE_BEARER_TOKEN);
        assert!(!cfg.require_prod_secrets && !cfg.allow_dev_secrets);
        assert!(cfg.validate().is_ok());
        let mut v6 = cfg.clone();
        v6.udp_bind = "[::1]:4141".to_string();
        assert!(v6.validate().is_ok());
    }

    #[test]
    fn dev_secrets_are_refused_on_a_non_loopback_address_unless_allowed() {
        let mut cfg = dev_config();
        for (udp, http) in [
            ("0.0.0.0:4141", "127.0.0.1:8080"),
            ("127.0.0.1:4141", "0.0.0.0:8080"),
            ("192.168.1.5:4141", "192.168.1.5:8080"),
            ("[::]:4141", "[::1]:8080"),
        ] {
            cfg.udp_bind = udp.to_string();
            cfg.http_bind = http.to_string();
            cfg.allow_dev_secrets = false;
            assert!(cfg.validate().is_err(), "{udp} {http}");
            cfg.allow_dev_secrets = true;
            assert!(
                cfg.validate().is_ok(),
                "{udp} {http} with allow_dev_secrets"
            );
        }
        // Production secrets pass on any address without the escape hatch.
        cfg.allow_dev_secrets = false;
        cfg.udp_bind = "0.0.0.0:4141".to_string();
        cfg.server_static_priv_hex = "11".repeat(32);
        cfg.ios_bearer_token = "prod-strong-random-token".to_string();
        assert!(cfg.validate().is_ok());
        // `allow_dev_secrets` never overrides `require_prod_secrets`.
        let mut dev = dev_config();
        dev.allow_dev_secrets = true;
        dev.require_prod_secrets = true;
        assert!(dev.validate().is_err());
    }

    #[test]
    fn the_example_config_runs_only_with_a_new_key_and_token() {
        let mut cfg: ServerConfig =
            serde_json::from_str(include_str!("../relay.example.json")).unwrap();
        cfg.server_static_priv_hex = "11".repeat(32);
        assert!(cfg.validate().unwrap_err().contains("ios_bearer_token"));
        cfg.ios_bearer_token = "prod-strong-random-token".to_string();
        assert_eq!(cfg.validate(), Ok(()));
    }

    #[test]
    fn apns_settings_that_fail_every_push_are_refused() {
        let with = |field: &str, value: serde_json::Value| {
            let mut apns = serde_json::json!({
                "sandbox": false,
                "team_id": "TEAM123456",
                "key_id": "KEY1234567",
                "p8_pem_path": "key.p8",
                "bundle_id": "com.example.RemoteStart",
            });
            apns[field] = value;
            let mut cfg = dev_config();
            cfg.apns = Some(serde_json::from_value(apns).unwrap());
            cfg.validate()
        };
        for (field, good) in [
            ("sandbox", true.into()),
            ("jwt_cache_ttl_secs", 1200.into()),
            ("jwt_cache_ttl_secs", 3600.into()),
            ("apns_timeout_secs", 1.into()),
        ] {
            assert_eq!(with(field, good), Ok(()), "{field}");
        }
        for (field, bad) in [
            ("jwt_cache_ttl_secs", 1199.into()),
            ("jwt_cache_ttl_secs", 3601.into()),
            ("apns_timeout_secs", 0.into()),
            ("team_id", "".into()),
            ("key_id", " ".into()),
            ("bundle_id", "".into()),
        ] {
            assert!(with(field, bad).unwrap_err().contains(field), "{field}");
        }
    }

    #[test]
    fn tank_sizes_out_of_range_are_refused() {
        for bad in [0.0, -1.0, 1000.1, f64::NAN, f64::INFINITY] {
            let mut tank = dev_config();
            tank.tank_litres = bad;
            assert!(tank.validate().unwrap_err().contains("tank_litres"));
            let mut gauge = dev_config();
            gauge.gauge_full_litres = bad;
            assert!(gauge.validate().unwrap_err().contains("gauge_full_litres"));
        }
    }

    #[test]
    fn utc_offsets_out_of_range_are_refused() {
        let with = |utc_offset_minutes| {
            let mut cfg = dev_config();
            cfg.utc_offset_minutes = utc_offset_minutes;
            cfg.validate()
        };
        assert_eq!((with(-720), with(840)), (Ok(()), Ok(())));
        for bad in [-721, 841] {
            assert!(with(bad).unwrap_err().contains("utc_offset_minutes"));
        }
    }

    #[test]
    fn new_fields_default_when_absent() {
        let raw = r#"{"udp_bind":"0.0.0.0:1","http_bind":"127.0.0.1:2",
            "server_static_priv_hex":"11","ios_bearer_token":"t"}"#;
        let cfg: ServerConfig = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.data_dir, "./relay-data");
        assert_eq!(
            cfg.zones_path,
            "crates/relay-server/data/ns-price-zones.geojson"
        );
        assert_eq!(cfg.fetch_interval_secs, 3600);
        assert_eq!(cfg.command_ttl_secs, 15);
        assert_eq!(cfg.challenge_hold_secs, 90);
        assert!(cfg.external_fetch_enabled);
        assert_eq!((cfg.tank_litres, cfg.gauge_full_litres), (51.1, 53.3));
        let relay = RelayConfig::new([0x11; 32]);
        assert_eq!((relay.tank_ml, relay.gauge_full_ml), (51_100, 53_300));
        assert_eq!((cfg.utc_offset_minutes, cfg.daylight_saving), (-240, true));
        assert_eq!(relay.local_time, LocalTime::default());
        assert!(cfg.nserb_url.starts_with("https://nserbt.ca/"));
    }

    #[test]
    fn every_setting_of_the_relay_reaches_it() {
        let server = ServerConfig {
            server_static_priv_hex: "11".repeat(32),
            command_ttl_secs: 1,
            challenge_hold_secs: 2,
            online_window_secs: 3,
            default_oil_interval_km: 4,
            max_dedup_window: 5,
            tank_litres: 60.5,
            gauge_full_litres: 62.0,
            utc_offset_minutes: 330,
            daylight_saving: false,
            data_dir: "data".into(),
            zones_path: "zones".into(),
            nserb_url: "prices".into(),
            weather_url: "weather".into(),
            fetch_interval_secs: 6,
            external_fetch_enabled: true,
            ..dev_config()
        };
        let relay = RelayConfig::from_server(&server).unwrap();
        assert_eq!(relay.server_static_priv, [0x11; 32]);
        assert_eq!(relay.command_ttl, Duration::from_secs(1));
        assert_eq!(relay.challenge_hold, Duration::from_secs(2));
        assert_eq!(relay.online_window, Duration::from_secs(3));
        assert_eq!(relay.default_oil_interval_km, 4);
        assert_eq!(relay.max_dedup_window, 5);
        assert_eq!((relay.tank_ml, relay.gauge_full_ml), (60_500, 62_000));
        assert_eq!(
            relay.local_time,
            LocalTime {
                utc_offset_minutes: 330,
                daylight_saving: false,
            }
        );
        assert_eq!(relay.data_dir, Some("data".into()));
        assert_eq!(relay.zones_path, Some("zones".into()));
        assert_eq!(relay.price_url, "prices");
        assert_eq!(relay.weather_url, "weather");
        assert_eq!(relay.fetch_interval, Duration::from_secs(6));
        assert!(relay.external_fetch);

        let without_window = ServerConfig {
            max_dedup_window: 0,
            ..server
        };
        let relay = RelayConfig::from_server(&without_window).unwrap();
        assert_eq!(relay.max_dedup_window, 1, "a repeat is always known");
    }
}
