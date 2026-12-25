//! APNs device tokens registered by the app, per vehicle.
//!
//! The app sends its token with `PUT /v1/devices/{id}/push-token`. Tokens are kept newest last,
//! deduplicated, at most [`MAX_TOKENS_PER_DEVICE`] per device and [`PushTokenKind`], and persisted as an append-only log
//! of add and remove records (`push_tokens.jsonl`) that is replayed at startup. The APNs sender
//! removes a token when Apple reports it dead (HTTP 410, `BadDeviceToken` or `Unregistered`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::config::{decode_hex_array, encode_hex};
use crate::edit_error::EditError;
use crate::store::{Kind, Store};

/// Tokens kept per device and kind; registering a ninth drops the oldest.
pub const MAX_TOKENS_PER_DEVICE: usize = 8;

/// What a token may be used for. APNs issues a different token for each, and rejects a push of
/// one type sent to another's token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushTokenKind {
    /// The app's own token: alert and background pushes.
    #[default]
    Alert,
    /// The token of one running Live Activity.
    LiveActivity,
    /// The widget extension's token.
    Widgets,
    /// A Control Center control's token.
    Controls,
}

/// One line of `push_tokens.jsonl`.
#[derive(Serialize, Deserialize)]
struct TokenRecord {
    device_id: String,
    token_hex: String,
    /// Lines written before kinds existed are alert tokens.
    #[serde(default)]
    kind: PushTokenKind,
    /// `true` for a removal (dead token), `false` for a registration.
    #[serde(default)]
    removed: bool,
}

type TokenMap = HashMap<([u8; 8], PushTokenKind), Vec<String>>;

/// Shared, persisted set of APNs tokens per device. Cloning shares the same set.
#[derive(Clone, Default)]
pub struct PushTokens {
    store: Store,
    tokens: Arc<Mutex<TokenMap>>,
}

/// Returns the token in lowercase when it is 64 to 512 hex digits, else `None`.
pub(crate) fn normalize_token(token_hex: &str) -> Option<String> {
    let ok =
        (64..=512).contains(&token_hex.len()) && token_hex.bytes().all(|b| b.is_ascii_hexdigit());
    ok.then(|| token_hex.to_ascii_lowercase())
}

fn insert(list: &mut Vec<String>, token: String) {
    list.retain(|t| *t != token);
    list.push(token);
    if list.len() > MAX_TOKENS_PER_DEVICE {
        list.remove(0);
    }
}

impl PushTokens {
    /// An empty in-memory set (nothing persisted).
    pub fn memory() -> Self {
        Self::default()
    }

    /// Loads the set from `store`, replaying every add and remove in file order.
    pub fn load(store: Store) -> std::io::Result<Self> {
        let mut map = TokenMap::new();
        for r in store.load_as::<TokenRecord>(Kind::PushTokens)? {
            let (Ok(dev), Some(token)) = (
                decode_hex_array::<8>(&r.device_id),
                normalize_token(&r.token_hex),
            ) else {
                continue;
            };
            let list = map.entry((dev, r.kind)).or_default();
            if r.removed {
                list.retain(|t| *t != token);
            } else {
                insert(list, token);
            }
        }
        Ok(Self {
            store,
            tokens: Arc::new(Mutex::new(map)),
        })
    }

    /// Registers `token_hex` for `device_id` (moved to newest if already present).
    pub fn add(
        &self,
        device_id: [u8; 8],
        kind: PushTokenKind,
        token_hex: &str,
    ) -> Result<(), EditError> {
        let token = normalize_token(token_hex).ok_or_else(|| {
            EditError::Invalid("token_hex must be 64 to 512 hex digits".to_string())
        })?;
        let mut map = self.lock();
        self.save(device_id, kind, &token, false)?;
        insert(map.entry((device_id, kind)).or_default(), token);
        Ok(())
    }

    /// Tokens of `kind` for `device_id`, oldest first.
    pub fn tokens(&self, device_id: [u8; 8], kind: PushTokenKind) -> Vec<String> {
        let map = self.lock();
        map.get(&(device_id, kind)).cloned().unwrap_or_default()
    }

    /// Every device's tokens of `kind`.
    pub(crate) fn all(&self, kind: PushTokenKind) -> Vec<([u8; 8], Vec<String>)> {
        self.lock()
            .iter()
            .filter(|((_, k), _)| *k == kind)
            .map(|(&(device, _), list)| (device, list.clone()))
            .collect()
    }

    /// Removes `token_hex` from `device_id`, whatever its kind. Returns `true` if it was stored.
    pub fn remove(&self, device_id: [u8; 8], token_hex: &str) -> bool {
        let Some(token) = normalize_token(token_hex) else {
            return false;
        };
        let mut removed = false;
        for (&(device, kind), list) in self.lock().iter_mut() {
            if device == device_id && list.contains(&token) {
                list.retain(|t| *t != token);
                self.save_removal(device, kind, &token);
                removed = true;
            }
        }
        removed
    }

    /// Removes and returns every token of `kind` for `device_id`.
    pub(crate) fn take(&self, device_id: [u8; 8], kind: PushTokenKind) -> Vec<String> {
        let mut map = self.lock();
        let taken = map.remove(&(device_id, kind)).unwrap_or_default();
        for token in &taken {
            self.save_removal(device_id, kind, token);
        }
        taken
    }

    /// Every change keeps this lock until it is in the file, because the file is replayed in
    /// order: two changes to one token must not be saved the other way round.
    fn lock(&self) -> MutexGuard<'_, TokenMap> {
        self.tokens.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// If this is not saved, the token is back after a restart and Apple refuses it again.
    fn save_removal(&self, device_id: [u8; 8], kind: PushTokenKind, token_hex: &str) {
        let _ = self.save(device_id, kind, token_hex, true);
    }

    fn save(
        &self,
        device_id: [u8; 8],
        kind: PushTokenKind,
        token_hex: &str,
        removed: bool,
    ) -> std::io::Result<()> {
        self.store.append_logged(
            Kind::PushTokens,
            &TokenRecord {
                device_id: encode_hex(&device_id),
                token_hex: token_hex.to_string(),
                kind,
                removed,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::PushTokenKind::{Alert, Widgets};
    use super::*;

    fn tok(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    #[test]
    fn validates_dedupes_caps_and_replays() {
        let dir = std::env::temp_dir().join(format!(
            "relay-push-tokens-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dev = [1u8; 8];
        let tokens = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        assert!(tokens.add(dev, Alert, "abc").is_err());
        assert!(tokens.add(dev, Alert, &"zz".repeat(32)).is_err());
        assert!(tokens.add(dev, Alert, &"a".repeat(513)).is_err());
        tokens.add(dev, Alert, &"a".repeat(512)).unwrap();
        tokens.add(dev, Alert, &tok(1).to_uppercase()).unwrap();
        tokens.add(dev, Alert, &tok(2)).unwrap();
        tokens.add(dev, Alert, &tok(1)).unwrap();
        assert_eq!(
            tokens.tokens(dev, Alert),
            vec!["a".repeat(512), tok(2), tok(1)]
        );
        for n in 3..=9 {
            tokens.add(dev, Alert, &tok(n)).unwrap();
        }
        let list = tokens.tokens(dev, Alert);
        assert_eq!(list.len(), MAX_TOKENS_PER_DEVICE);
        // Ten added, the two oldest (the 512-digit token and token 2) dropped.
        assert_eq!(list.first(), Some(&tok(1)));
        assert!(tokens.remove(dev, &tok(5)));
        assert!(!tokens.remove(dev, &tok(5)));

        let reloaded = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        assert_eq!(reloaded.tokens(dev, Alert), tokens.tokens(dev, Alert));
        assert!(reloaded.tokens([2u8; 8], Alert).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("relay-{name}-{}", std::process::id()))
    }

    #[test]
    fn lines_without_a_kind_load_as_alert_tokens() {
        let dir = temp_dir("old-token-lines");
        std::fs::create_dir_all(&dir).unwrap();
        let line = |n: u8, removed: bool| {
            format!(
                "{{\"device_id\":\"0101010101010101\",\"token_hex\":\"{}\",\"removed\":{removed}}}\n",
                tok(n)
            )
        };
        let file = dir.join("push_tokens.jsonl");
        std::fs::write(&file, line(1, false) + &line(2, false) + &line(1, true)).unwrap();
        let tokens = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        assert_eq!(tokens.tokens([1; 8], Alert), vec![tok(2)]);
        assert!(tokens.tokens([1; 8], Widgets).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_kind_keeps_its_own_newest_eight_and_is_removed_for_good() {
        use PushTokenKind::LiveActivity;
        let dir = temp_dir("token-kinds");
        let dev = [1u8; 8];
        let tokens = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        for n in 1..=9 {
            tokens.add(dev, Alert, &tok(n)).unwrap();
            tokens.add(dev, Widgets, &tok(n + 20)).unwrap();
            tokens.add(dev, LiveActivity, &tok(n + 40)).unwrap();
        }
        for kind in [Alert, Widgets, LiveActivity] {
            assert_eq!(tokens.tokens(dev, kind).len(), MAX_TOKENS_PER_DEVICE);
        }
        assert!(tokens.remove(dev, &tok(22)), "a dead token of any kind");
        assert_eq!(tokens.take(dev, LiveActivity).len(), MAX_TOKENS_PER_DEVICE);
        let reloaded = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        assert!(reloaded.tokens(dev, LiveActivity).is_empty());
        assert_eq!(reloaded.tokens(dev, Widgets), tokens.tokens(dev, Widgets));
        assert_eq!(reloaded.tokens(dev, Alert), tokens.tokens(dev, Alert));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_token_added_while_it_is_removed_is_saved_as_it_ended_in_memory() {
        let dir = std::env::temp_dir().join(format!("relay-push-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tokens = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        let cars: Vec<[u8; 8]> = (0..50).map(|n| [n; 8]).collect();
        for &car in &cars {
            tokens.add(car, Alert, &tok(1)).unwrap();
            let both = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                s.spawn(|| {
                    both.wait();
                    tokens.remove(car, &tok(1));
                });
                both.wait();
                tokens.add(car, Alert, &tok(1)).unwrap();
            });
        }
        let reloaded = PushTokens::load(Store::open(&dir).unwrap()).unwrap();
        for &car in &cars {
            assert_eq!(
                reloaded.tokens(car, Alert),
                tokens.tokens(car, Alert),
                "car {}",
                car[0]
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
