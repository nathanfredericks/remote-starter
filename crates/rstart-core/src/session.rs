//! The secure session with the relay: when it may be set up, waiting for the handshake reply,
//! holding the modem for a command, and noticing that a session is dead.

use rstart_proto::{HandshakeResp, Packet, UDP_FRAME_HANDSHAKE_RESP};

use crate::hal::{CellularModem, Clock};
use crate::ignition::IgnitionState;

/// How long the relay has to answer a handshake (ms).
const HANDSHAKE_REPLY_MS: u64 = 5_000;
/// Pause between two looks for the reply (ms). `udp_recv` returns at once with nothing there.
const HANDSHAKE_POLL_MS: u64 = 50;

/// Whether the link may be set up now: with every output idle, and during a remote run, or the
/// owner could not stop the engine. Never while the car is started or handed off, or during a
/// fob press: each curve operation of the handshake holds up the safety tick
/// ([`rstart_proto::initiator_start_paced`]).
pub fn reconnect_allowed(state: IgnitionState, outputs_busy: bool, fob_busy: bool) -> bool {
    !outputs_busy || (matches!(state, IgnitionState::RemoteRunning { .. }) && !fob_busy)
}

/// Keeps the modem on LTE while a command is in progress: no GNSS window, and no new session.
#[derive(Default)]
pub struct LteHold {
    start_ms: u64,
    until_ms: u64,
}

impl LteHold {
    /// From a `ChallengeReq` on, while the command arrives (ms).
    const AFTER_CHALLENGE_MS: u64 = 15_000;
    /// After a `CommandResult` at least this much longer, for a follow-up command (ms).
    const AFTER_RESULT_MS: u64 = 5_000;
    /// Never longer than this from the first `ChallengeReq` (ms).
    const MAX_MS: u64 = 60_000;

    /// `true` while the modem must stay on LTE.
    pub const fn active(&self, now_ms: u64) -> bool {
        now_ms < self.until_ms
    }

    /// A command is on its way.
    pub fn on_challenge(&mut self, now_ms: u64) {
        self.hold_until(now_ms, now_ms.saturating_add(Self::AFTER_CHALLENGE_MS));
    }

    /// A command was answered.
    pub fn on_result(&mut self, now_ms: u64) {
        let after = now_ms.saturating_add(Self::AFTER_RESULT_MS);
        self.hold_until(now_ms, self.until_ms.max(after));
    }

    fn hold_until(&mut self, now_ms: u64, until_ms: u64) {
        if !self.active(now_ms) {
            self.start_ms = now_ms;
        }
        self.until_ms = until_ms.min(self.start_ms.saturating_add(Self::MAX_MS));
    }
}

/// Waits for the relay's handshake reply. Receive errors and other datagrams are passed over:
/// the reply may be right behind them.
pub async fn await_handshake_reply<M: CellularModem, C: Clock>(
    modem: &mut M,
    clock: &C,
) -> Option<HandshakeResp> {
    let deadline_ms = clock.now_ms() + HANDSHAKE_REPLY_MS;
    let mut buf = [0u8; 128];
    while clock.now_ms() < deadline_ms {
        if let Ok(n) = modem.udp_recv(&mut buf).await {
            if let Some(reply) = handshake_reply(&buf[..n]) {
                return Some(reply);
            }
        }
        clock.sleep_ms(HANDSHAKE_POLL_MS).await;
    }
    None
}

/// The handshake reply at the start of `data`. More may follow it, should the modem join the
/// datagram behind it to it (not known yet: bench check).
fn handshake_reply(data: &[u8]) -> Option<HandshakeResp> {
    let (tag, rest) = data.split_first()?;
    if *tag != UDP_FRAME_HANDSHAKE_RESP {
        return None;
    }
    HandshakeResp::decode(rest.get(..HandshakeResp::WIRE_LEN)?).ok()
}

/// With an alert, trip or log chunk waiting for its acknowledgement, silence from the relay for
/// this long ends the session (ms). Alerts are re-sent every 60 s.
const ACK_SILENCE_MS: u64 = 180_000;
/// That wait doubles this many times at most (3 min becomes 24 min).
const ACK_SILENCE_DOUBLINGS: u32 = 3;
/// This many keepalives in a row without a sign of life from the relay end the session.
const MAX_UNANSWERED_KEEPALIVES: u8 = 2;
/// How long the relay has to answer one of them (ms). Then the next one goes, or the session ends.
const KEEPALIVE_REPLY_MS: u64 = 15_000;
/// This many failed receives in a row end the session. The firmware polls every 250 ms.
const MAX_RECEIVE_ERRORS: u8 = 8;

/// Decides when the session with the relay is dead. UDP sends keep succeeding after a relay
/// restart (it holds sessions in RAM), so only what comes back tells.
///
/// A relay that cannot store anything (its disk is full) sends no acknowledgement either, and a
/// new session does not help then. So each session that ends for a missing one lets the next
/// wait twice as long.
#[derive(Debug, Default)]
pub struct SessionWatch {
    /// The last authenticated packet from the relay.
    last_packet_ms: u64,
    /// Since when something has waited for an acknowledgement.
    ack_wait_since_ms: Option<u64>,
    /// Sessions ended for a missing acknowledgement since the last one that came.
    sessions_without_ack: u32,
    /// Keepalives sent since the last packet, and when the last one went out.
    unanswered_keepalives: u8,
    last_keepalive_ms: u64,
    /// Failed receives in a row.
    receive_errors: u8,
}

impl SessionWatch {
    /// Starts afresh: a new session, or the modem is back from a GNSS window.
    pub fn restart(&mut self, now_ms: u64) {
        *self = Self {
            last_packet_ms: now_ms,
            sessions_without_ack: self.sessions_without_ack,
            ..Self::default()
        };
    }

    /// The relay sent an authenticated packet.
    pub fn on_packet(&mut self, now_ms: u64, pkt: &Packet) {
        self.last_packet_ms = now_ms;
        self.unanswered_keepalives = 0;
        // The acknowledgements that follow a durable write.
        if matches!(
            pkt,
            Packet::AlertAck { .. }
                | Packet::LogAck(_)
                | Packet::TripAck { .. }
                | Packet::IdleAck { .. }
        ) {
            self.sessions_without_ack = 0;
        }
    }

    /// A keepalive went out. The relay answers each with a `TimeSync`.
    pub fn on_keepalive(&mut self, now_ms: u64) {
        self.unanswered_keepalives = self.unanswered_keepalives.saturating_add(1);
        self.last_keepalive_ms = now_ms;
    }

    /// The time from the last keepalive to the next: `interval_ms`, or less while the relay may
    /// have missed one. Never less once enough have gone unanswered to end the session.
    pub fn keepalive_interval_ms(&self, interval_ms: u64) -> u64 {
        if (1..MAX_UNANSWERED_KEEPALIVES).contains(&self.unanswered_keepalives) {
            interval_ms.min(KEEPALIVE_REPLY_MS)
        } else {
            interval_ms
        }
    }

    /// The modem was asked for a datagram; `ok` also when there was none.
    pub fn on_receive(&mut self, ok: bool) {
        self.receive_errors = if ok {
            0
        } else {
            self.receive_errors.saturating_add(1)
        };
    }

    /// Whether to end the session. `awaiting_ack`: something is waiting for an acknowledgement.
    pub fn is_dead(&mut self, now_ms: u64, awaiting_ack: bool) -> bool {
        self.ack_wait_since_ms = awaiting_ack.then(|| self.ack_wait_since_ms.unwrap_or(now_ms));
        let ack_silence_ms = ACK_SILENCE_MS << self.sessions_without_ack.min(ACK_SILENCE_DOUBLINGS);
        let ack_overdue = self.ack_wait_since_ms.is_some_and(|since| {
            now_ms.saturating_sub(since.max(self.last_packet_ms)) >= ack_silence_ms
        });
        if ack_overdue {
            self.sessions_without_ack = self.sessions_without_ack.saturating_add(1);
        }
        let keepalives_ignored = self.unanswered_keepalives >= MAX_UNANSWERED_KEEPALIVES
            && now_ms.saturating_sub(self.last_keepalive_ms) >= KEEPALIVE_REPLY_MS;
        ack_overdue || keepalives_ignored || self.receive_errors >= MAX_RECEIVE_ERRORS
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::cell::Cell;
    use std::collections::VecDeque;
    use std::vec::Vec;

    use embassy_futures::block_on;

    use super::*;
    use crate::hal::{GnssFix, HalError};
    use crate::ignition::KillReason;

    #[derive(Default)]
    struct TestClock(Cell<u64>);

    impl Clock for TestClock {
        fn now_ms(&self) -> u64 {
            self.0.get()
        }
        async fn sleep_ms(&self, ms: u64) {
            self.0.set(self.0.get() + ms);
        }
    }

    /// Gives one item of `replies` for each receive. A timeout takes 2 s, as in the driver.
    struct Replies<'a> {
        clock: &'a TestClock,
        replies: VecDeque<Result<Vec<u8>, HalError>>,
    }

    impl CellularModem for Replies<'_> {
        async fn power_on(&mut self) -> Result<(), HalError> {
            Ok(())
        }
        async fn power_off(&mut self) -> Result<(), HalError> {
            Ok(())
        }
        async fn cut_supply(&mut self) -> Result<(), HalError> {
            Ok(())
        }
        async fn udp_send(&mut self, _data: &[u8]) -> Result<(), HalError> {
            Ok(())
        }
        async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
            let reply = self.replies.pop_front().unwrap_or(Ok(Vec::new()));
            if reply == Err(HalError::Timeout) {
                self.clock.sleep_ms(2_000).await;
            }
            let data = reply?;
            buf[..data.len()].copy_from_slice(&data);
            Ok(data.len())
        }
        async fn acquire_gnss_fix(&mut self, _: u32) -> Result<Option<GnssFix>, HalError> {
            Ok(None)
        }
    }

    /// What the wait makes of `replies`, and how long it took.
    fn wait(replies: Vec<Result<Vec<u8>, HalError>>) -> (Option<HandshakeResp>, u64) {
        let clock = TestClock::default();
        let mut modem = Replies {
            clock: &clock,
            replies: replies.into(),
        };
        let reply = block_on(await_handshake_reply(&mut modem, &clock));
        (reply, clock.now_ms())
    }

    fn reply_frame() -> Vec<u8> {
        let mut frame = std::vec![7u8; 1 + HandshakeResp::WIRE_LEN];
        frame[0] = UDP_FRAME_HANDSHAKE_RESP;
        frame
    }

    #[test]
    fn a_receive_error_does_not_end_the_wait_for_the_handshake_reply() {
        let (reply, _) = wait(std::vec![Err(HalError::IoError), Ok(reply_frame())]);
        assert!(reply.is_some());
    }

    #[test]
    fn another_datagram_does_not_end_the_wait_for_the_handshake_reply() {
        let time_sync = std::vec![3u8; 40];
        let (reply, _) = wait(std::vec![Ok(time_sync), Ok(reply_frame())]);
        assert!(reply.is_some());
    }

    #[test]
    fn a_reply_joined_to_the_datagram_after_it_counts() {
        let mut joined = reply_frame();
        joined.extend([3u8; 40]);
        assert!(wait(std::vec![Ok(joined)]).0.is_some());
    }

    #[test]
    fn the_wait_ends_on_time_even_when_every_receive_times_out() {
        let (reply, took_ms) = wait(std::vec![Err(HalError::Timeout); 100]);
        assert!(reply.is_none());
        assert!((5_000..8_000).contains(&took_ms), "{took_ms} ms");
    }

    const TIME_SYNC: Packet = Packet::TimeSync { unix_s: 0 };

    fn watch() -> SessionWatch {
        let mut watch = SessionWatch::default();
        watch.restart(1_000);
        watch
    }

    #[test]
    fn failed_receives_in_a_row_end_the_session() {
        let mut watch = watch();
        for _ in 0..MAX_RECEIVE_ERRORS - 1 {
            watch.on_receive(false);
        }
        assert!(!watch.is_dead(1_000, false));
        watch.on_receive(false);
        assert!(watch.is_dead(1_000, false));
    }

    #[test]
    fn receive_errors_with_a_success_between_them_do_not_end_the_session() {
        let mut watch = watch();
        for _ in 0..MAX_RECEIVE_ERRORS {
            watch.on_receive(false);
            watch.on_receive(false);
            watch.on_receive(true);
        }
        assert!(!watch.is_dead(1_000, false));
    }

    #[test]
    fn silence_ends_the_session_while_an_acknowledgement_is_due() {
        let mut watch = watch();
        assert!(!watch.is_dead(500_000, false));
        // The wait counts from when the acknowledgement became due, not from the last packet.
        assert!(!watch.is_dead(600_000, true));
        assert!(!watch.is_dead(600_000 + ACK_SILENCE_MS - 1, true));
        assert!(watch.is_dead(600_000 + ACK_SILENCE_MS, true));
        watch.on_packet(600_000 + ACK_SILENCE_MS, &TIME_SYNC);
        assert!(!watch.is_dead(600_000 + ACK_SILENCE_MS, true));
    }

    #[test]
    fn sessions_last_longer_while_the_relay_acknowledges_nothing() {
        const MIN: u64 = 60_000;
        let mut watch = watch();
        let mut t = 1_000;
        for wait_min in [3, 6, 12, 24, 24] {
            watch.restart(t);
            assert!(!watch.is_dead(t, true));
            // Any other packet is no sign that it can store again.
            watch.on_packet(t, &TIME_SYNC);
            assert!(
                !watch.is_dead(t + wait_min * MIN - 1, true),
                "{wait_min} min"
            );
            t += wait_min * MIN;
            assert!(watch.is_dead(t, true), "{wait_min} min");
        }
        watch.restart(t);
        watch.on_packet(t, &Packet::AlertAck { alert_seq: 1 });
        assert!(!watch.is_dead(t, true));
        assert!(watch.is_dead(t + 3 * MIN, true));
    }

    #[test]
    fn two_unanswered_keepalives_end_the_session() {
        let mut watch = watch();
        watch.on_keepalive(10_000);
        assert!(!watch.is_dead(189_999, false));
        watch.on_keepalive(190_000);
        // The second one still gets its time to be answered.
        assert!(!watch.is_dead(204_999, false));
        assert!(watch.is_dead(205_000, false));
    }

    #[test]
    fn any_packet_answers_the_keepalives_before_it() {
        let mut watch = watch();
        watch.on_keepalive(10_000);
        watch.on_packet(11_000, &TIME_SYNC);
        watch.on_keepalive(190_000);
        assert!(!watch.is_dead(360_000, false));
    }

    #[test]
    fn a_lost_link_comes_back_during_a_remote_run() {
        let running = IgnitionState::RemoteRunning {
            stall_since_ms: None,
        };
        assert!(reconnect_allowed(running, true, false));
        assert!(!reconnect_allowed(running, true, true), "a fob press runs");
    }

    #[test]
    fn no_reconnect_while_the_engine_is_started_or_handed_off() {
        let started_ms = 0;
        for state in [
            IgnitionState::SelfTest { done: false },
            IgnitionState::AwakeCheck { started_ms },
            IgnitionState::MasterCheck {
                started_ms,
                m_ok: true,
            },
            IgnitionState::Bypass { started_ms },
            IgnitionState::WakeWait { started_ms },
            IgnitionState::Cranking {
                started_ms,
                sense_ok: true,
            },
            IgnitionState::PostCrank { running_ms: 0 },
            IgnitionState::HandingOff {
                started_ms,
                reason: KillReason::Stop,
                engine_ran: true,
            },
        ] {
            assert!(!reconnect_allowed(state, true, false), "{state:?}");
        }
    }

    #[test]
    fn the_link_is_set_up_whenever_every_output_is_idle() {
        assert!(reconnect_allowed(IgnitionState::Parked, false, false));
        assert!(!reconnect_allowed(IgnitionState::Parked, true, true));
    }

    #[test]
    fn the_modem_stays_on_lte_from_the_challenge_until_5_s_after_the_answer() {
        const T: u64 = 1 << 40;
        let mut hold = LteHold::default();
        assert!(!hold.active(T));
        hold.on_challenge(T);
        assert!(hold.active(T + 14_999) && !hold.active(T + 15_000));
        // An answer never shortens the hold.
        hold.on_result(T + 2_000);
        assert!(hold.active(T + 14_999) && !hold.active(T + 15_000));
        hold.on_result(T + 12_000);
        assert!(hold.active(T + 16_999) && !hold.active(T + 17_000));
    }

    #[test]
    fn commands_that_keep_coming_hold_the_modem_for_a_minute_at_most() {
        const T: u64 = 1 << 40;
        let mut hold = LteHold::default();
        for t in (T..T + 60_000).step_by(1_000) {
            hold.on_challenge(t);
            hold.on_result(t);
            assert!(hold.active(t));
        }
        assert!(hold.active(T + 59_999) && !hold.active(T + 60_000));
        // The hold is over, so the next command gets a full one.
        hold.on_challenge(T + 60_000);
        assert!(hold.active(T + 74_999) && !hold.active(T + 75_000));
    }
}
