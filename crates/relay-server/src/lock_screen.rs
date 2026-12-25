//! Keeps the phone's Lock Screen current: follows live snapshots and says which Live Activity
//! updates and which widget and control reloads they call for.

use std::collections::HashMap;

use rstart_proto::{AlertEvent, TelemetrySnapshot};

use crate::clock::Now;
use crate::edit_error::EditError;
use crate::effect::Effect;
use crate::glance_push::GlanceTracker;
use crate::push_tokens::{normalize_token, PushTokenKind, PushTokens};
use crate::run_activity::{LiveActivityPush, RunEndReason, RunTracker};
use crate::RelayHandle;

/// How long an end that reached no phone is kept for a token still on its way. A phone sends
/// its token within seconds of starting a run; any longer and a token is likelier to be the
/// next run's, which this end must not finish.
const UNCLAIMED_END_S: i64 = 60;

/// What the relay remembers of one car for the Lock Screen (in memory only).
#[derive(Default)]
struct LockScreen {
    run: RunTracker,
    glance: GlanceTracker,
    /// The last run's end, when there was no token to send it to.
    unclaimed_end: Option<LiveActivityPush>,
    /// Activity tokens from before a restart, whose run the relay no longer knows.
    orphans: Vec<String>,
}

impl LockScreen {
    /// Picks the tokens for a push of the current run; an end uses them up.
    fn route(
        &mut self,
        device_id: [u8; 8],
        tokens: &PushTokens,
        push: LiveActivityPush,
    ) -> Option<Effect> {
        let kind = PushTokenKind::LiveActivity;
        let to = if push.is_end() {
            tokens.take(device_id, kind)
        } else {
            tokens.tokens(device_id, kind)
        };
        self.unclaimed_end = (push.is_end() && to.is_empty()).then(|| push.clone());
        (!to.is_empty()).then_some(Effect::LiveActivity { tokens: to, push })
    }

    /// Ends the activities left over from before a restart once no run is going. While one is,
    /// they are taken to be its own.
    fn end_orphans(&mut self, device_id: [u8; 8], tokens: &PushTokens, now: i64) -> Option<Effect> {
        let mut orphans = std::mem::take(&mut self.orphans);
        if self.run.is_active() {
            return None;
        }
        orphans.retain(|token| tokens.remove(device_id, token));
        (!orphans.is_empty()).then(|| Effect::LiveActivity {
            tokens: orphans,
            push: LiveActivityPush::end(RunEndReason::Stopped, now),
        })
    }

    /// Stores an activity token. Returns what to push now, and whether the token was stored.
    fn add_activity_token(
        &mut self,
        device_id: [u8; 8],
        tokens: &PushTokens,
        token: String,
        now: i64,
    ) -> (Vec<Effect>, Result<(), EditError>) {
        self.orphans.retain(|t| *t != token);
        let mut out = Vec::new();
        // A run that has gone quiet ends for its own tokens before this one joins them.
        if let Some(end) = self.run.expire(now, now) {
            out.extend(self.route(device_id, tokens, end));
            self.unclaimed_end = None;
        }
        let missed = self
            .unclaimed_end
            .as_ref()
            .filter(|end| now - end.timestamp <= UNCLAIMED_END_S);
        if let Some(end) = missed {
            // Its run is over: tell it, and keep it away from the next run.
            out.push(Effect::LiveActivity {
                tokens: vec![token],
                push: end.clone(),
            });
            return (out, Ok(()));
        }
        let stored = tokens.add(device_id, PushTokenKind::LiveActivity, &token);
        if stored.is_ok() {
            out.extend(self.run.current(now).map(|push| Effect::LiveActivity {
                tokens: vec![token],
                push,
            }));
        }
        (out, stored)
    }

    fn reloads(&mut self, now: Now) -> Vec<Effect> {
        let due = self.glance.due(now.mono);
        due.into_iter().map(Effect::Reload).collect()
    }
}

/// The Lock Screens of each car's phones, and the tokens to reach them with.
pub(crate) struct LockScreens {
    tokens: PushTokens,
    /// When this relay started (Unix seconds).
    started_unix: i64,
    cars: HashMap<[u8; 8], LockScreen>,
}

impl LockScreens {
    /// The state after a restart: only the stored activity tokens survive.
    pub(crate) fn restore(tokens: PushTokens, now: Now) -> Self {
        let mut cars: HashMap<_, LockScreen> = HashMap::new();
        for (device_id, orphans) in tokens.all(PushTokenKind::LiveActivity) {
            cars.entry(device_id).or_default().orphans = orphans;
        }
        Self {
            tokens,
            started_unix: now.unix,
            cars,
        }
    }

    /// Stores an app token. A Live Activity's token arrives a moment after its run started, so
    /// the run so far, or its end, is pushed to it at once.
    fn register(
        &mut self,
        device_id: [u8; 8],
        kind: PushTokenKind,
        token_hex: &str,
        now: Now,
    ) -> (Vec<Effect>, Result<(), EditError>) {
        match normalize_token(token_hex) {
            Some(token) if kind == PushTokenKind::LiveActivity => {
                let view = self.cars.entry(device_id).or_default();
                view.add_activity_token(device_id, &self.tokens, token, now.unix)
            }
            _ => (Vec::new(), self.tokens.add(device_id, kind, token_hex)),
        }
    }

    /// Takes a snapshot the car made at `taken` (Unix seconds), with the alert it came with if any.
    pub(crate) fn observe(
        &mut self,
        device_id: [u8; 8],
        snapshot: &TelemetrySnapshot,
        alert: Option<AlertEvent>,
        taken: i64,
        now: Now,
    ) -> Vec<Effect> {
        let view = self.cars.entry(device_id).or_default();
        let mut out = Vec::new();
        for push in view.run.observe(snapshot, alert, taken, now.unix) {
            out.extend(view.route(device_id, &self.tokens, push));
        }
        // An older one can be from before the run that an activity shows.
        if taken >= self.started_unix {
            out.extend(view.end_orphans(device_id, &self.tokens, now.unix));
        }
        view.glance.observe(snapshot, taken);
        out.extend(view.reloads(now));
        out
    }

    /// The reloads of one car that were held back until now.
    pub(crate) fn due(&mut self, device_id: &[u8; 8], now: Now) -> Vec<Effect> {
        let view = self.cars.get_mut(device_id);
        view.map(|view| view.reloads(now)).unwrap_or_default()
    }
}

impl RelayHandle {
    /// Stores an app token, and pushes to it at once what a Live Activity has missed.
    pub async fn register_push_token(
        &self,
        device_id: [u8; 8],
        kind: PushTokenKind,
        token_hex: &str,
    ) -> Result<(), EditError> {
        let (effects, stored) = {
            let mut st = self.state.write().await;
            st.lock_screens
                .register(device_id, kind, token_hex, self.now())
        };
        self.perform(device_id, effects).await;
        stored
    }
}
