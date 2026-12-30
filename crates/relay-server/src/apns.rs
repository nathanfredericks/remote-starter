//! Apple Push Notification service (APNs) alert notifier using RFC 7515 ES256 JWT authentication.
//!
//! # Security & Token Lifecycle (RFC 7515 / Apple APNs)
//! - APNs provider authentication uses a JSON Web Token (JWT) signed with ECDSA over NIST P-256
//!   and SHA-256 (`"alg": "ES256"`).
//! - Per RFC 7515 §3.4 / RFC 7518 §3.4, the JWS signature component is the raw 64-byte big-endian
//!   concatenation `R || S` (not ASN.1 DER), base64url-encoded without padding.
//! - Apple enforces that provider tokens be refreshed no more than once every 20 minutes and
//!   rejects tokens older than 60 minutes. Tokens are cached in memory for
//!   [`ApnsConfig::jwt_cache_ttl_secs`] (default `3000 s` = 50 minutes) before re-signing.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;
use reqwest::StatusCode;
use rstart_proto::{AlertEvent, TelemetrySnapshot};
use serde_json::json;
use tokio::sync::watch;

use crate::api::FaultCodeName;
use crate::clock::system_unix;
use crate::config::{encode_hex, ApnsConfig};
use crate::glance_push::Surface;
use crate::notification_copy::{
    self, alert_copy, is_last_notice, notification_id, thread_id, NotificationLevel,
};
use crate::push_tokens::{PushTokenKind, PushTokens};
use crate::run_activity::LiveActivityPush;
use crate::{AlertNotifier, PushNotification};

/// Pauses before a push that APNs could not take is tried again.
const RETRY_PAUSES: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(4),
    Duration::from_secs(15),
    Duration::from_secs(40),
];

/// Apple refuses provider tokens that change more often than this (seconds).
const MIN_JWT_AGE_SECS: u64 = 1200;

/// A park refresh is no use once the app's auto-lock moment has passed.
const PARK_REFRESH_EXPIRY_S: i64 = 5 * 60;

/// An offer to start the car says nothing about the car a day later. The app counts its own limit
/// (`startOfferLifetime`) only from the delivery.
const START_OFFER_EXPIRY_S: i64 = 24 * 60 * 60;

/// The same for the last notice: an hour later the module has switched off.
const LAST_NOTICE_EXPIRY_S: i64 = 60 * 60;

/// Cached ES256 JWT with the time signed into it.
struct CachedJwt {
    token: String,
    issued_unix: u64,
}

/// By the id of a [`Delivery`] and the token.
type PushCounts = HashMap<(String, String), u64>;

/// APNs alert notifier implementing [`AlertNotifier`] over HTTP/2 with ES256 JWT auth.
#[derive(Clone)]
pub struct ApnsNotifier {
    config: Arc<ApnsConfig>,
    signing_key: Arc<SigningKey>,
    client: reqwest::Client,
    cached_jwt: Arc<Mutex<Option<CachedJwt>>>,
    /// Tokens registered by the app per device, sent to alongside the configured tokens.
    push_tokens: PushTokens,
    /// How many pushes each phone token has had for each id, which is the number of the newest.
    push_counts: Arc<Mutex<PushCounts>>,
    /// Every push being sent in the background holds a receiver.
    sending: watch::Sender<()>,
}

impl ApnsNotifier {
    /// Creates an [`ApnsNotifier`] by reading the `.p8` PKCS#8 PEM private key from disk.
    pub fn from_config(config: ApnsConfig) -> Result<Self, String> {
        let pem = std::fs::read_to_string(&config.p8_pem_path)
            .map_err(|e| format!("failed to read APNs .p8 key {}: {e}", config.p8_pem_path))?;
        Self::from_pem(config, &pem)
    }

    /// Creates an [`ApnsNotifier`] directly from a `.p8` PKCS#8 PEM string.
    ///
    /// Configures the underlying HTTP/2 client timeout from [`ApnsConfig::apns_timeout_secs`].
    pub fn from_pem(config: ApnsConfig, pem: &str) -> Result<Self, String> {
        let signing_key = SigningKey::from_pkcs8_pem(pem)
            .map_err(|e| format!("failed to parse P-256 PKCS#8 PEM: {e}"))?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.apns_timeout_secs))
            .build()
            .map_err(|e| format!("failed to build reqwest client: {e}"))?;
        Ok(Self {
            config: Arc::new(config),
            signing_key: Arc::new(signing_key),
            client,
            cached_jwt: Arc::new(Mutex::new(None)),
            push_tokens: PushTokens::memory(),
            push_counts: Arc::default(),
            sending: watch::Sender::new(()),
        })
    }

    /// Also sends to the tokens the app registered for each device, and removes a registered
    /// token when APNs reports it dead (HTTP 410, `BadDeviceToken` or `Unregistered`).
    pub fn with_push_tokens(mut self, tokens: PushTokens) -> Self {
        self.push_tokens = tokens;
        self
    }

    /// Runs `send` in a task of its own. `false` when there is no runtime to run it on.
    fn send_in_background(
        &self,
        send: impl Future<Output = Result<(), String>> + Send + 'static,
    ) -> bool {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let sending = self.sending.subscribe();
        runtime.spawn(async move {
            if let Err(err) = send.await {
                eprintln!("apns delivery failed: {err}");
            }
            drop(sending);
        });
        true
    }

    /// Returns when no push is being sent in the background.
    pub async fn idle(&self) {
        self.sending.closed().await;
    }

    /// Configured tokens followed by the alert tokens registered for `device_id`, without
    /// duplicates.
    fn tokens_for(&self, device_id: [u8; 8]) -> Vec<String> {
        let mut tokens = self.config.device_tokens.clone();
        for t in self.push_tokens.tokens(device_id, PushTokenKind::Alert) {
            if !tokens.iter().any(|c| c.eq_ignore_ascii_case(&t)) {
                tokens.push(t);
            }
        }
        tokens
    }

    /// Returns a cached or freshly signed RFC 7515 ES256 APNs JWT (`header.claims.sig`).
    ///
    /// The compact JWS consists of:
    /// - Protected header: `{"alg":"ES256","kid":"<key_id>"}` (base64url, no padding)
    /// - Payload claims: `{"iss":"<team_id>","iat":<unix_secs>}` (base64url, no padding)
    /// - Signature: raw 64-byte P-256 `r || s` ECDSA signature over `header_b64.claims_b64`
    ///
    /// Cached tokens are reused until [`ApnsConfig::jwt_cache_ttl_secs`] elapses. Apple judges the
    /// age by the time in the token, so a correction of the clock can end it at once.
    fn jwt_token(&self) -> Result<String, String> {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("system clock error: {e}"))?
            .as_secs();
        self.jwt_at(now_unix)
    }

    fn jwt_at(&self, now_unix: u64) -> Result<String, String> {
        let is_fresh = |cached: &CachedJwt| {
            now_unix
                .checked_sub(cached.issued_unix)
                .is_some_and(|age| age < self.config.jwt_cache_ttl_secs)
        };
        {
            let guard = self
                .cached_jwt
                .lock()
                .map_err(|_| "jwt cache mutex poisoned".to_string())?;
            if let Some(cached) = guard.as_ref().filter(|cached| is_fresh(cached)) {
                return Ok(cached.token.clone());
            }
        }

        let header = json!({
            "alg": "ES256",
            "kid": self.config.key_id,
        });
        let claims = json!({
            "iss": self.config.team_id,
            "iat": now_unix,
        });

        let header_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
        let claims_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        let signing_input = format!("{header_b64}.{claims_b64}");

        // `p256::ecdsa::Signature::to_bytes` produces the fixed 64-byte `r || s` encoding
        // required by RFC 7515 / RFC 7518 for ES256 (JWA).
        let sig: Signature = self.signing_key.sign(signing_input.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
        let jwt = format!("{signing_input}.{sig_b64}");

        let mut guard = self
            .cached_jwt
            .lock()
            .map_err(|_| "jwt cache mutex poisoned".to_string())?;
        *guard = Some(CachedJwt {
            token: jwt.clone(),
            issued_unix: now_unix,
        });
        Ok(jwt)
    }

    /// Apple finds the cached token too old. With a clock here that is slow all the time it still
    /// looks fresh, so it goes, and the next push signs a new one.
    fn drop_expired_jwt(&self, now_unix: u64) {
        if let Ok(mut cached) = self.cached_jwt.lock() {
            cached.take_if(|c| now_unix.saturating_sub(c.issued_unix) >= MIN_JWT_AGE_SECS);
        }
    }

    fn base_url(&self) -> &str {
        if let Some(ref override_url) = self.config.endpoint_override {
            override_url.trim_end_matches('/')
        } else if self.config.sandbox {
            "https://api.sandbox.push.apple.com"
        } else {
            "https://api.push.apple.com"
        }
    }

    /// Sends an APNs push notification for `alert` to every configured token and every token
    /// registered for `device_id`. The notification is worded, grouped and identified exactly
    /// like the local notification the app posts for the same alert (see [`notification_copy`]);
    /// kinds the app does not notify for are not pushed.
    pub async fn send_alert(
        &self,
        device_id: [u8; 8],
        alert: AlertEvent,
        snapshot: TelemetrySnapshot,
    ) -> Result<(), String> {
        let tokens = self.tokens_for(device_id);
        if tokens.is_empty() {
            return Ok(());
        }
        let Some(copy) = alert_copy(alert, &snapshot) else {
            return Ok(());
        };
        let message = Message {
            title: &copy.title,
            body: &copy.body,
            level: copy.level,
            category: copy.category,
            kind: &copy.kind,
            data: alert_json(device_id, alert, snapshot),
            lifetime_s: start_offer_lifetime_s(alert, copy.category),
        };
        self.deliver(device_id, tokens, self.notification(device_id, message))
            .await
    }

    /// Sends a relay-composed [`PushNotification`] to every configured token and every token
    /// registered for `device_id`.
    pub async fn send_push(
        &self,
        device_id: [u8; 8],
        push: PushNotification,
    ) -> Result<(), String> {
        let tokens = self.tokens_for(device_id);
        if tokens.is_empty() {
            return Ok(());
        }
        let message = Message {
            title: &push.title,
            body: &push.body,
            level: push.level,
            category: push
                .category
                .unwrap_or(notification_copy::category::ACTIVITY),
            kind: push.kind,
            data: push.data,
            lifetime_s: None,
        };
        self.deliver(device_id, tokens, self.notification(device_id, message))
            .await
    }

    /// Sends a Live Activity update or end to the activity tokens in `tokens`.
    pub async fn send_live_activity(
        &self,
        device_id: [u8; 8],
        tokens: Vec<String>,
        push: LiveActivityPush,
    ) -> Result<(), String> {
        let delivery = Delivery {
            priority: push.priority,
            expiration: Some(push.expiration()),
            ..self.system_push(device_id, "liveactivity", push.payload())
        };
        self.deliver(device_id, tokens, delivery).await
    }

    /// Tells the device's widgets or controls to reload.
    pub async fn send_reload(&self, device_id: [u8; 8], surface: Surface) -> Result<(), String> {
        let (push_type, kind, expiration) = match surface {
            Surface::Widgets => ("widgets", PushTokenKind::Widgets, None),
            // A control reload that cannot be delivered now is dropped rather than stored.
            Surface::Controls => ("controls", PushTokenKind::Controls, Some(0)),
        };
        let payload = json!({ "aps": { "content-changed": true } });
        let delivery = Delivery {
            expiration,
            ..self.system_push(device_id, push_type, payload)
        };
        let tokens = self.push_tokens.tokens(device_id, kind);
        self.deliver(device_id, tokens, delivery).await
    }

    /// Silently wakes the app after a park.
    pub async fn send_park_refresh(&self, device_id: [u8; 8]) -> Result<(), String> {
        let payload = json!({ "aps": { "content-available": 1 }, "refresh": "parked" });
        let delivery = Delivery {
            topic: self.config.bundle_id.clone(),
            priority: "5",
            expiration: Some(system_unix() + PARK_REFRESH_EXPIRY_S),
            ..self.system_push(device_id, "background", payload)
        };
        self.deliver(device_id, self.tokens_for(device_id), delivery)
            .await
    }

    /// A push that iOS or the app handles without a notification. Most types have a topic of
    /// their own under the app's bundle id.
    fn system_push(
        &self,
        device_id: [u8; 8],
        push_type: &'static str,
        payload: serde_json::Value,
    ) -> Delivery {
        Delivery {
            id: format!("{}.{push_type}", encode_hex(&device_id)),
            push_type,
            topic: format!("{}.push-type.{push_type}", self.config.bundle_id),
            priority: "10",
            expiration: None,
            payload,
        }
    }

    fn notification(&self, device_id: [u8; 8], message: Message<'_>) -> Delivery {
        Delivery {
            id: notification_id(device_id, message.kind),
            push_type: ALERT,
            topic: self.config.bundle_id.clone(),
            priority: message.level.priority(),
            expiration: message.lifetime_s.map(|s| system_unix() + s),
            payload: message.payload(device_id),
        }
    }

    fn push_counts(&self) -> MutexGuard<'_, PushCounts> {
        self.push_counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends one push to every token, and again after each pause to the tokens where the problem
    /// may have passed. A token is left out once there is a newer push with the same id for it:
    /// the phone keeps the one that arrives last.
    async fn deliver(
        &self,
        device_id: [u8; 8],
        tokens: Vec<String>,
        delivery: Delivery,
    ) -> Result<(), String> {
        let mut waiting: Vec<_> = {
            let mut counts = self.push_counts();
            tokens
                .into_iter()
                .map(|token| {
                    let key = (delivery.id.clone(), token);
                    let count = counts.entry(key.clone()).or_default();
                    *count += 1;
                    (key, *count)
                })
                .collect()
        };
        let mut last_err = None;
        let mut pauses = RETRY_PAUSES.into_iter();
        loop {
            let pause = pauses.next();
            let mut again = Vec::new();
            for (key, number) in waiting {
                if self.push_counts()[&key] != number {
                    continue;
                }
                match self.post(device_id, &key.1, &delivery).await {
                    Ok(()) => {}
                    Err(PushError::Temporary(_)) if pause.is_some() => again.push((key, number)),
                    Err(PushError::Temporary(err) | PushError::Final(err)) => last_err = Some(err),
                }
            }
            match pause {
                Some(pause) if !again.is_empty() => tokio::time::sleep(pause).await,
                _ => return last_err.map_or(Ok(()), Err),
            }
            waiting = again;
        }
    }

    /// Sends one push to one token, once.
    async fn post(
        &self,
        device_id: [u8; 8],
        token: &str,
        delivery: &Delivery,
    ) -> Result<(), PushError> {
        let jwt = self.jwt_token().map_err(PushError::Final)?;
        let mut request = self
            .client
            .post(format!("{}/3/device/{token}", self.base_url()))
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", &delivery.topic)
            .header("apns-push-type", delivery.push_type)
            .header("apns-priority", delivery.priority);
        if delivery.push_type == ALERT {
            request = request.header("apns-collapse-id", &delivery.id);
        }
        if let Some(expiration) = delivery.expiration {
            request = request.header("apns-expiration", expiration);
        }
        let response = request
            .json(&delivery.payload)
            .send()
            .await
            // The URL holds the phone's token, which does not belong in the log.
            .map_err(|e| {
                PushError::Temporary(format!("APNs request error: {}", e.without_url()))
            })?;

        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let text = response.text().await.unwrap_or_default();
        let reason = refusal_reason(&text);
        if is_dead_token(status, &reason) && self.push_tokens.remove(device_id, token) {
            eprintln!("apns: removed dead token for {}", encode_hex(&device_id));
        }
        if reason == "ExpiredProviderToken" {
            self.drop_expired_jwt(system_unix() as u64);
        }
        let err = format!("APNs HTTP {status}: {text}");
        if is_temporary(status, &reason) {
            Err(PushError::Temporary(err))
        } else {
            Err(PushError::Final(err))
        }
    }
}

/// Why APNs did not take a push.
enum PushError {
    /// The same push may be taken a little later.
    Temporary(String),
    Final(String),
}

impl AlertNotifier for ApnsNotifier {
    fn on_alert(&self, device_id: [u8; 8], alert: AlertEvent, snapshot: TelemetrySnapshot) {
        let notifier = self.clone();
        self.send_in_background(
            async move { notifier.send_alert(device_id, alert, snapshot).await },
        );
    }

    fn on_push(&self, device_id: [u8; 8], push: PushNotification) -> bool {
        let notifier = self.clone();
        self.send_in_background(async move { notifier.send_push(device_id, push).await })
    }

    fn on_live_activity(&self, device_id: [u8; 8], tokens: Vec<String>, push: LiveActivityPush) {
        let notifier = self.clone();
        self.send_in_background(async move {
            notifier.send_live_activity(device_id, tokens, push).await
        });
    }

    fn on_reload(&self, device_id: [u8; 8], surface: Surface) {
        let notifier = self.clone();
        self.send_in_background(async move { notifier.send_reload(device_id, surface).await });
    }

    fn on_park_refresh(&self, device_id: [u8; 8]) {
        let notifier = self.clone();
        self.send_in_background(async move { notifier.send_park_refresh(device_id).await });
    }
}

/// The `reason` in the body of a refusal, or nothing.
fn refusal_reason(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["reason"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `true` when APNs says the token will never work again: HTTP 410 (`Unregistered`, the app was
/// removed) or a `BadDeviceToken` / `Unregistered` reason in the error body.
fn is_dead_token(status: StatusCode, reason: &str) -> bool {
    status == StatusCode::GONE || matches!(reason, "BadDeviceToken" | "Unregistered")
}

/// `true` when APNs is busy or broken, or refused the provider token, which is signed again once
/// the relay's clock is right or the token is old enough to be replaced.
fn is_temporary(status: StatusCode, reason: &str) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
        || matches!(reason, "ExpiredProviderToken" | "InvalidProviderToken")
}

/// The push type of a notification.
const ALERT: &str = "alert";

/// One APNs request, apart from the token.
struct Delivery {
    /// What the push is about. A newer push with the same id takes its place, and for a
    /// notification iOS does the same with the one on the screen (`apns-collapse-id`).
    id: String,
    push_type: &'static str,
    topic: String,
    priority: &'static str,
    /// Unix seconds; 0 means now or never.
    expiration: Option<i64>,
    payload: serde_json::Value,
}

/// One notification ready to send.
struct Message<'a> {
    title: &'a str,
    body: &'a str,
    level: NotificationLevel,
    category: &'a str,
    /// The last part of the app's request identifier (see [`notification_id`]).
    kind: &'a str,
    /// Structured payload under the top-level `alert` key.
    data: serde_json::Value,
    /// APNs drops it when the phone cannot be reached for this long. `None`: Apple's own limit.
    lifetime_s: Option<i64>,
}

/// How long an alert that offers a start is worth delivering.
fn start_offer_lifetime_s(alert: AlertEvent, category: &str) -> Option<i64> {
    let AlertEvent::LowBatteryWarning { vbat_mv } = alert else {
        return None;
    };
    let lifetime_s = if is_last_notice(vbat_mv) {
        LAST_NOTICE_EXPIRY_S
    } else {
        START_OFFER_EXPIRY_S
    };
    (category == notification_copy::category::BATTERY_LOW).then_some(lifetime_s)
}

impl Message<'_> {
    /// The APNs JSON payload. Mirrors the app's local notification: same thread per vehicle,
    /// category, interruption level, and no sound when passive.
    fn payload(&self, device_id: [u8; 8]) -> serde_json::Value {
        let mut aps = json!({
            "alert": { "title": self.title, "body": self.body },
            "category": self.category,
            "thread-id": thread_id(device_id),
            "interruption-level": self.level.as_str(),
        });
        if self.level != NotificationLevel::Passive {
            aps["sound"] = json!("default");
        }
        json!({ "aps": aps, "alert": self.data })
    }
}

/// The structured `alert` object sent with a car-alert push.
fn alert_json(
    device_id: [u8; 8],
    alert: AlertEvent,
    snapshot: TelemetrySnapshot,
) -> serde_json::Value {
    let dev_hex = encode_hex(&device_id);
    match alert {
        AlertEvent::Fault(code) => json!({
            "type": "Fault",
            "fault": FaultCodeName::from(code).as_str(),
            "device_id": dev_hex,
            "vbat_mv": snapshot.vbat_mv,
        }),
        AlertEvent::LowBatteryWarning { vbat_mv } => json!({
            "type": "LowBatteryWarning",
            "vbat_mv": vbat_mv,
            "device_id": dev_hex,
        }),
        AlertEvent::RemoteStartExpired => {
            json!({ "type": "RemoteStartExpired", "device_id": dev_hex })
        }
        AlertEvent::OtaCompleted { firmware_version } => json!({
            "type": "OtaCompleted",
            "firmware_version": firmware_version,
            "device_id": dev_hex,
        }),
        AlertEvent::WarmupReady { coolant_c } => json!({
            "type": "WarmupReady",
            "coolant_c": coolant_c,
            "device_id": dev_hex,
        }),
        // Never pushed raw (see `alert_copy`).
        AlertEvent::Parked { .. } => json!({ "type": "Parked", "device_id": dev_hex }),
        AlertEvent::RefuelDetected { .. } => {
            json!({ "type": "RefuelDetected", "device_id": dev_hex })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::pkcs8::{EncodePrivateKey, LineEnding};

    fn notifier() -> ApnsNotifier {
        let config = serde_json::from_value(json!({
            "sandbox": true,
            "team_id": "TEAM123456",
            "key_id": "KEY1234567",
            "p8_pem_path": "",
            "bundle_id": "com.example.RemoteStart",
        }));
        let key = SigningKey::from_slice(&[0x45; 32]).unwrap();
        ApnsNotifier::from_pem(config.unwrap(), &key.to_pkcs8_pem(LineEnding::LF).unwrap()).unwrap()
    }

    fn notification(apns: &ApnsNotifier) -> Delivery {
        let message = Message {
            title: "",
            body: "",
            level: NotificationLevel::Active,
            category: "",
            kind: "test",
            data: json!({}),
            lifetime_s: None,
        };
        apns.notification([1; 8], message)
    }

    #[test]
    fn a_provider_token_is_reused_only_while_the_clock_says_it_is_fresh() {
        let apns = notifier();
        let signed = apns.jwt_at(100_000).unwrap();
        assert_eq!(apns.jwt_at(102_999).unwrap(), signed);
        // The clock was behind, or the computer slept.
        let later = apns.jwt_at(103_000).unwrap();
        assert_ne!(later, signed);
        // The clock was ahead.
        assert_ne!(apns.jwt_at(102_999).unwrap(), later);
    }

    /// With a clock that is always slow, a token is older for Apple than it is here.
    #[tokio::test]
    async fn a_provider_token_refused_as_expired_is_replaced_once_apple_allows_it() {
        let refuse = || async {
            (
                StatusCode::FORBIDDEN,
                r#"{"reason":"ExpiredProviderToken"}"#,
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(refuse);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let mut apns = notifier();
        Arc::make_mut(&mut apns.config).endpoint_override = Some(url);

        let now = system_unix() as u64;
        for (age_secs, is_replaced) in [(1_190, false), (1_200, true)] {
            *apns.cached_jwt.lock().unwrap() = None;
            let refused = apns.jwt_at(now - age_secs).unwrap();
            let sent = apns.post([1; 8], "ab", &notification(&apns)).await;
            assert!(matches!(sent, Err(PushError::Temporary(_))));
            assert_eq!(apns.jwt_token().unwrap() != refused, is_replaced);
        }
    }

    #[tokio::test]
    async fn a_connection_error_does_not_name_the_phones_token() {
        let mut apns = notifier();
        // Nothing listens here.
        Arc::make_mut(&mut apns.config).endpoint_override = Some("http://127.0.0.1:1".into());
        let token = "ab".repeat(32);
        let Err(PushError::Temporary(err)) = apns.post([1; 8], &token, &notification(&apns)).await
        else {
            panic!("sent");
        };
        assert!(!err.contains(&token), "{err}");
    }
}
