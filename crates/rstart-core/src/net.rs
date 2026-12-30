//! Command authentication, cellular data budget governor, reconnect backoff, and re-send
//! waits.

use ed25519_dalek::VerifyingKey;
use rstart_proto::{AuthenticatedCommand, CommandOutcome, RefusalReason};
use subtle::ConstantTimeEq;

use crate::config::NetOtaConfig;
use crate::hal::Csprng;

#[derive(Copy, Clone, Debug)]
struct ActiveChallenge {
    nonce: [u8; 16],
    expires_at_ms: u64,
}

/// Manages single-use challenge nonces and strict Ed25519 command verification.
pub struct CommandAuthenticator {
    device_id: [u8; 8],
    client_verifying_key: VerifyingKey,
    active_challenge: Option<ActiveChallenge>,
    /// The last admitted command, and its answer once it has run.
    last_command: Option<(AuthenticatedCommand, Option<CommandOutcome>)>,
    config: NetOtaConfig,
}

impl CommandAuthenticator {
    /// Creates a new [`CommandAuthenticator`] with default [`NetOtaConfig`].
    pub const fn new(device_id: [u8; 8], client_verifying_key: VerifyingKey) -> Self {
        Self::with_config(
            device_id,
            client_verifying_key,
            NetOtaConfig::default_config(),
        )
    }

    /// Creates a new [`CommandAuthenticator`] with an explicit [`NetOtaConfig`].
    pub const fn with_config(
        device_id: [u8; 8],
        client_verifying_key: VerifyingKey,
        config: NetOtaConfig,
    ) -> Self {
        Self {
            device_id,
            client_verifying_key,
            active_challenge: None,
            last_command: None,
            config,
        }
    }

    /// Generates and stores a fresh single-use 16-byte challenge nonce valid for
    /// `config.challenge_expiry_ms` milliseconds.
    pub fn issue_challenge<R: Csprng>(&mut self, now_ms: u64, rng: &mut R) -> [u8; 16] {
        let mut nonce = [0u8; 16];
        rng.fill_bytes(&mut nonce);
        self.active_challenge = Some(ActiveChallenge {
            nonce,
            expires_at_ms: now_ms.saturating_add(self.config.challenge_expiry_ms),
        });
        nonce
    }

    /// Returns whether an active challenge nonce is currently stored in RAM.
    pub const fn has_active_challenge(&self) -> bool {
        self.active_challenge.is_some()
    }

    /// Verifies an [`AuthenticatedCommand`] against the active challenge, device ID,
    /// persisted monotonic counter, and Ed25519 verifying key.
    ///
    /// # Safety & Crypto Invariants
    /// - Challenge nonce and `device_id` are compared in constant time (`subtle::ConstantTimeEq`).
    /// - `monotonic_counter` must strictly exceed `persisted_counter` to prevent replay.
    /// - On success, the single-use challenge nonce is immediately cleared in RAM; the caller
    ///   MUST persist the returned `monotonic_counter` to flash before actuating any relays.
    pub fn verify_and_consume(
        &mut self,
        now_ms: u64,
        persisted_counter: u64,
        cmd: &AuthenticatedCommand,
    ) -> Result<u64, RefusalReason> {
        let challenge = match self.active_challenge {
            Some(c) if now_ms <= c.expires_at_ms => c,
            _ => {
                self.active_challenge = None;
                return Err(RefusalReason::ExpiredOrUnknownNonce);
            }
        };

        // Constant-time comparison prevents timing side channels on the active nonce.
        let nonce_ok = bool::from(cmd.payload.challenge_nonce.ct_eq(&challenge.nonce));
        if !nonce_ok {
            return Err(RefusalReason::ExpiredOrUnknownNonce);
        }

        let dev_ok = bool::from(cmd.payload.device_id.ct_eq(&self.device_id));
        if !dev_ok {
            return Err(RefusalReason::InvalidSignature);
        }

        if cmd.payload.monotonic_counter <= persisted_counter {
            return Err(RefusalReason::ReplayOrStaleCounter);
        }

        cmd.verify(&self.client_verifying_key)
            .map_err(|_| RefusalReason::InvalidSignature)?;

        // Immediately invalidate the single-use nonce in RAM before returning.
        self.active_challenge = None;
        Ok(cmd.payload.monotonic_counter)
    }

    /// Decides on a command from the relay. `Ok` carries the new counter: run the command, see
    /// [`Self::verify_and_consume`], then [`Self::remember`] the outcome. `Err` is the answer to
    /// give without running anything: a refusal, or the first answer again when the relay
    /// repeats the last admitted command because that answer got lost.
    pub fn admit(
        &mut self,
        now_ms: u64,
        persisted_counter: u64,
        cmd: &AuthenticatedCommand,
    ) -> Result<u64, CommandOutcome> {
        if let Some((last, Some(answer))) = &self.last_command {
            if last == cmd {
                return Err(*answer);
            }
        }
        let new_counter = self
            .verify_and_consume(now_ms, persisted_counter, cmd)
            .map_err(CommandOutcome::Refused)?;
        self.last_command = Some((*cmd, None));
        Ok(new_counter)
    }

    /// Keeps the answer of the command just admitted for [`Self::admit`]. Any other answer
    /// changes nothing.
    pub fn remember(&mut self, outcome: CommandOutcome) {
        if let Some((_, answer @ None)) = &mut self.last_command {
            *answer = Some(outcome);
        }
    }
}

// So nothing optional ever goes over the cap, whether its sender asks for the cap or not.
const _: () = {
    let config = NetOtaConfig::default_config();
    assert!(config.budget_throttle_bytes <= config.budget_cap_bytes);
};

/// Tracks rolling cellular data usage and throttles optional telemetry before the hard cap.
pub struct DataBudgetGovernor {
    window_start_ms: u64,
    /// Window time that passed before `window_start_ms` (restored from flash).
    restored_elapsed_ms: u64,
    bytes_used: u64,
    config: NetOtaConfig,
}

impl DataBudgetGovernor {
    /// Creates a new [`DataBudgetGovernor`] with default [`NetOtaConfig`].
    pub const fn new(now_ms: u64) -> Self {
        Self::with_config(now_ms, NetOtaConfig::default_config())
    }

    /// Creates a new [`DataBudgetGovernor`] with an explicit [`NetOtaConfig`].
    pub const fn with_config(now_ms: u64, config: NetOtaConfig) -> Self {
        Self {
            window_start_ms: now_ms,
            restored_elapsed_ms: 0,
            bytes_used: 0,
            config,
        }
    }

    /// Returns the total bytes recorded in the current budget window.
    pub const fn bytes_used(&self) -> u64 {
        self.bytes_used
    }

    /// Records a sent or received UDP datagram including configured IP/UDP header overhead.
    pub fn record_datagram(&mut self, now_ms: u64, payload_bytes: usize) {
        self.maybe_roll_window(now_ms);
        self.bytes_used = self
            .bytes_used
            .saturating_add(payload_bytes as u64)
            .saturating_add(self.config.ip_udp_overhead_bytes);
    }

    /// Returns `true` if optional telemetry is permitted (`bytes_used < budget_throttle_bytes`).
    pub fn allow_optional_telemetry(&mut self, now_ms: u64) -> bool {
        self.maybe_roll_window(now_ms);
        self.bytes_used < self.config.budget_throttle_bytes
    }

    /// Returns `true` once the window's usage has reached `budget_cap_bytes`. Only
    /// essential traffic (alerts, challenge responses, command results) should go then.
    pub fn over_cap(&mut self, now_ms: u64) -> bool {
        self.maybe_roll_window(now_ms);
        self.bytes_used >= self.config.budget_cap_bytes
    }

    /// Usage (kB, rounded up) and elapsed time (s) of the current window, for
    /// `PersistentState::budget_used_kb` and `budget_elapsed_s`.
    pub fn export(&mut self, now_ms: u64) -> (u32, u32) {
        self.maybe_roll_window(now_ms);
        let used_kb = self.bytes_used.div_ceil(1024).min(u64::from(u32::MAX)) as u32;
        let elapsed_s = (self.elapsed_ms(now_ms) / 1000).min(u64::from(u32::MAX)) as u32;
        (used_kb, elapsed_s)
    }

    /// Restores a window saved with [`Self::export`], so usage survives reboots. A window
    /// that has already run its length rolls over on the next call.
    pub fn restore(&mut self, now_ms: u64, used_kb: u32, elapsed_s: u32) {
        self.window_start_ms = now_ms;
        self.restored_elapsed_ms = u64::from(elapsed_s) * 1000;
        self.bytes_used = u64::from(used_kb) * 1024;
        self.maybe_roll_window(now_ms);
    }

    fn elapsed_ms(&self, now_ms: u64) -> u64 {
        now_ms
            .saturating_sub(self.window_start_ms)
            .saturating_add(self.restored_elapsed_ms)
    }

    fn maybe_roll_window(&mut self, now_ms: u64) {
        if self.elapsed_ms(now_ms) >= self.config.budget_window_ms {
            self.window_start_ms = now_ms;
            self.restored_elapsed_ms = 0;
            self.bytes_used = 0;
        }
    }
}

/// Exponential reconnect backoff with modem powered off between attempts.
pub struct ReconnectBackoff {
    failures: usize,
    next_attempt_ms: u64,
    config: NetOtaConfig,
}

impl Default for ReconnectBackoff {
    fn default() -> Self {
        Self::new()
    }
}

impl ReconnectBackoff {
    /// Creates a new [`ReconnectBackoff`] with default [`NetOtaConfig`].
    pub const fn new() -> Self {
        Self::with_config(NetOtaConfig::default_config())
    }

    /// Creates a new [`ReconnectBackoff`] with an explicit [`NetOtaConfig`].
    pub const fn with_config(config: NetOtaConfig) -> Self {
        Self {
            failures: 0,
            next_attempt_ms: 0,
            config,
        }
    }

    /// Returns `true` if enough time has elapsed to power the modem ON and retry.
    pub const fn can_attempt(&self, now_ms: u64) -> bool {
        now_ms >= self.next_attempt_ms
    }

    /// Records a connection failure and returns the backoff delay (ms) before the next attempt.
    ///
    /// Failures 1, 2, 3 wait 30 s, 2 min, 10 min; then 2 min and 30 min take turns, so every
    /// wake from a rest gets two attempts with the modem searching in between.
    pub fn on_failure(&mut self, now_ms: u64) -> u64 {
        self.failures = self.failures.saturating_add(1);
        let idx = match self.failures {
            n @ 1..=3 => n - 1,
            n if n % 2 == 0 => 1,
            _ => 3,
        };
        let delay = self.config.reconnect_schedule_ms[idx];
        self.next_attempt_ms = now_ms.saturating_add(delay);
        delay
    }

    /// Failures in a row since the last success.
    pub const fn failures(&self) -> usize {
        self.failures
    }

    /// `true` when the modem should be off until the next attempt: during the 10 min and
    /// 30 min waits, and after any failure with no SIM inserted (`no_sim`).
    pub const fn modem_rests(&self, no_sim: bool) -> bool {
        self.failures > 0 && (no_sim || (self.failures >= 3 && self.failures % 2 == 1))
    }

    /// Resets the backoff schedule after a successful connection.
    pub fn on_success(&mut self) {
        self.failures = 0;
        self.next_attempt_ms = 0;
    }

    /// Returns the monotonic timestamp (ms) at which the next attempt is allowed.
    pub const fn next_attempt_ms(&self) -> u64 {
        self.next_attempt_ms
    }
}

/// Wait before the first re-send of a trip or idle record (ms).
pub const RESEND_FIRST_MS: u64 = 30_000;

/// Longest wait between re-sends (ms): the keepalive interval above the data cap.
pub const RESEND_MAX_MS: u64 = 600_000;

/// When the oldest record of a queue is sent again. The wait doubles with every send until the
/// relay acknowledges one, so a relay that cannot store it does not keep the modem awake.
#[derive(Default)]
pub struct ResendTimer {
    /// Last send in this session.
    sent_ms: Option<u64>,
    wait_ms: u64,
}

impl ResendTimer {
    /// Whether the record should be sent now.
    pub fn due(&self, now_ms: u64) -> bool {
        self.sent_ms
            .is_none_or(|at| now_ms.saturating_sub(at) >= self.wait_ms)
    }

    /// The record was sent.
    pub fn sent(&mut self, now_ms: u64) {
        self.sent_ms = Some(now_ms);
        self.wait_ms = (self.wait_ms * 2).clamp(RESEND_FIRST_MS, RESEND_MAX_MS);
    }

    /// A record was sent and is not acknowledged yet.
    pub const fn awaiting_ack(&self) -> bool {
        self.sent_ms.is_some()
    }

    /// The relay acknowledged the record: the next one goes at once.
    pub fn acked(&mut self) {
        *self = Self::default();
    }

    /// A new session, or another record is the oldest now: send at once, but keep the wait.
    pub fn send_now(&mut self) {
        self.sent_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;
    use rstart_proto::{Command, FaultCode, SignedCommandPayload};

    use super::*;
    use crate::testing::MockRng;

    const BASE: u64 = 1 << 40;
    const MIN: u64 = 60_000;
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn a_repeated_command_gets_its_first_answer_and_does_not_run_again() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let device_id = [1; 8];
        let mut auth = CommandAuthenticator::new(device_id, key.verifying_key());
        let mut rng = MockRng(0);
        let mut command = |auth: &mut CommandAuthenticator, monotonic_counter| {
            SignedCommandPayload {
                device_id,
                challenge_nonce: auth.issue_challenge(BASE, &mut rng),
                monotonic_counter,
                command: Command::PanicPress,
            }
            .sign(&key)
        };

        let first = command(&mut auth, 5);
        assert_eq!(auth.admit(BASE, 4, &first), Ok(5));
        auth.remember(CommandOutcome::Confirmed);
        // The answer was lost: the relay sends the same command again.
        assert_eq!(
            auth.admit(BASE + 4_000, 5, &first),
            Err(CommandOutcome::Confirmed)
        );

        // The owner's next command has a nonce of its own, so it runs.
        let second = command(&mut auth, 6);
        assert_eq!(auth.admit(BASE + 5_000, 5, &second), Ok(6));
        let fault = CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault);
        auth.remember(fault);
        assert_eq!(auth.admit(BASE + 9_000, 6, &second), Err(fault));

        // Only the last command is kept. An older one is refused, and still does not run.
        assert_eq!(
            auth.admit(BASE + 9_000, 6, &first),
            Err(CommandOutcome::Refused(
                RefusalReason::ExpiredOrUnknownNonce
            ))
        );
    }

    #[test]
    fn a_refused_command_does_not_replace_the_answer_of_the_last_one_that_ran() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let device_id = [1; 8];
        let mut auth = CommandAuthenticator::new(device_id, key.verifying_key());
        let command = |challenge_nonce, monotonic_counter| {
            SignedCommandPayload {
                device_id,
                challenge_nonce,
                monotonic_counter,
                command: Command::Lock,
            }
            .sign(&key)
        };
        let ran = command(auth.issue_challenge(BASE, &mut MockRng(0)), 5);
        assert_eq!(auth.admit(BASE, 4, &ran), Ok(5));
        auth.remember(CommandOutcome::Confirmed);

        // A late copy of an older command comes in between.
        let answer = auth.admit(BASE + 1, 5, &command([9; 16], 4)).unwrap_err();
        auth.remember(answer);

        let repeated = auth.admit(BASE + 2, 5, &ran);
        assert_eq!(repeated, Err(CommandOutcome::Confirmed));
    }

    #[test]
    fn reconnect_waits_and_modem_rests() {
        let mut b = ReconnectBackoff::new();
        assert!(!b.modem_rests(false) && !b.modem_rests(true));
        let mut t = BASE;
        for (wait, off) in [
            (MIN / 2, false),
            (2 * MIN, false),
            (10 * MIN, true),
            (2 * MIN, false),
            (30 * MIN, true),
            (2 * MIN, false),
            (30 * MIN, true),
        ] {
            assert!(b.can_attempt(t));
            assert_eq!(b.on_failure(t), wait);
            assert_eq!(b.modem_rests(false), off, "wait {wait}");
            assert!(b.modem_rests(true), "no SIM always rests");
            assert!(!b.can_attempt(t + wait - 1));
            t += wait;
        }
        b.on_success();
        assert!(b.can_attempt(t) && !b.modem_rests(false) && !b.modem_rests(true));
        assert_eq!(b.on_failure(t), MIN / 2);
    }

    #[test]
    fn resend_wait_doubles_until_an_ack() {
        let mut r = ResendTimer::default();
        assert!(r.due(BASE) && !r.awaiting_ack());
        let mut t = BASE;
        for wait_s in [30, 60, 120, 240, 480, 600, 600] {
            r.sent(t);
            assert!(r.awaiting_ack() && !r.due(t + wait_s * 1000 - 1));
            t += wait_s * 1000;
            assert!(r.due(t), "wait {wait_s} s");
        }
        // A new session does not start the waits again; an ack does.
        r.send_now();
        assert!(r.due(t) && !r.awaiting_ack());
        r.sent(t);
        assert!(!r.due(t + RESEND_MAX_MS - 1));
        r.acked();
        assert!(r.due(t));
        r.sent(t);
        assert!(r.due(t + RESEND_FIRST_MS));
    }

    #[test]
    fn over_cap_at_budget_and_resets_on_roll_over() {
        let cfg = NetOtaConfig::default_config();
        let mut g = DataBudgetGovernor::new(BASE);
        assert!(!g.over_cap(BASE));
        g.record_datagram(BASE + 1, (cfg.budget_cap_bytes - 1) as usize);
        assert!(g.over_cap(BASE + 2));
        assert!(!g.allow_optional_telemetry(BASE + 2));
        // The window rolls over after 30 days and clears the cap.
        assert!(g.over_cap(BASE + cfg.budget_window_ms - 1));
        assert!(!g.over_cap(BASE + cfg.budget_window_ms));
        assert_eq!(g.bytes_used(), 0);
    }

    #[test]
    fn export_and_restore_keep_the_window() {
        let cfg = NetOtaConfig::default_config();
        let mut g = DataBudgetGovernor::new(BASE);
        g.record_datagram(BASE + 1000, 3000);
        let (kb, s) = g.export(BASE + 10 * DAY_MS);
        assert_eq!(kb, (3000 + cfg.ip_udp_overhead_bytes).div_ceil(1024) as u32);
        assert_eq!(s, 10 * 86_400);

        // After a reboot (monotonic clock restarted), 20 more days roll the window over.
        let mut r = DataBudgetGovernor::new(BASE);
        r.restore(BASE, kb, s);
        assert_eq!(r.bytes_used(), u64::from(kb) * 1024);
        assert_eq!(r.export(BASE + DAY_MS), (kb, 11 * 86_400));
        assert!(!r.over_cap(BASE + 19 * DAY_MS));
        assert_eq!(r.bytes_used(), u64::from(kb) * 1024);
        r.over_cap(BASE + 20 * DAY_MS);
        assert_eq!(r.bytes_used(), 0);

        // A restored window that is over the cap stays over it.
        let cap_kb = cfg.budget_cap_bytes.div_ceil(1024) as u32;
        let mut c = DataBudgetGovernor::new(5);
        c.restore(5, cap_kb, 86_400);
        assert!(c.over_cap(6));

        // A saved window already past its length rolls over at once.
        let mut old = DataBudgetGovernor::new(BASE);
        old.restore(BASE, cap_kb, (cfg.budget_window_ms / 1000) as u32);
        assert_eq!(old.bytes_used(), 0);
        assert!(!old.over_cap(BASE));
    }

    #[test]
    fn auth_replay_nonce_is_single_use() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let vk = sk.verifying_key();
        let dev = [1, 2, 3, 4, 5, 6, 7, 8];
        let mut auth = CommandAuthenticator::new(dev, vk);
        let mut rng = MockRng(1);

        let nonce = auth.issue_challenge(1_000, &mut rng);
        let cmd = SignedCommandPayload {
            device_id: dev,
            challenge_nonce: nonce,
            monotonic_counter: 5,
            command: Command::Start { run_s: 900 },
        }
        .sign(&sk);

        // Stale counter rejected.
        assert_eq!(
            auth.verify_and_consume(2_000, 5, &cmd),
            Err(RefusalReason::ReplayOrStaleCounter)
        );
        // Valid counter accepted and nonce immediately cleared.
        assert_eq!(auth.verify_and_consume(2_000, 4, &cmd), Ok(5));
        assert!(!auth.has_active_challenge());
        // Re-using same command rejected as expired/unknown nonce.
        assert_eq!(
            auth.verify_and_consume(2_001, 5, &cmd),
            Err(RefusalReason::ExpiredOrUnknownNonce)
        );
    }

    /// Were the challenge used up, anyone on the relay could keep the owner's commands out.
    #[test]
    fn a_signed_command_for_another_challenge_or_module_is_refused_and_uses_nothing_up() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let device_id = [1; 8];
        let mut auth = CommandAuthenticator::new(device_id, key.verifying_key());
        let good = SignedCommandPayload {
            device_id,
            challenge_nonce: auth.issue_challenge(BASE, &mut MockRng(0)),
            monotonic_counter: 5,
            command: Command::Unlock,
        };
        let mut other_nonce = good;
        other_nonce.challenge_nonce[15] ^= 1;
        let mut other_module = good;
        other_module.device_id[7] ^= 1;

        for (payload, reason) in [
            (other_nonce, RefusalReason::ExpiredOrUnknownNonce),
            (other_module, RefusalReason::InvalidSignature),
        ] {
            let answer = auth.admit(BASE, 4, &payload.sign(&key));
            assert_eq!(answer, Err(CommandOutcome::Refused(reason)));
        }
        assert_eq!(auth.admit(BASE, 4, &good.sign(&key)), Ok(5));
    }
}
