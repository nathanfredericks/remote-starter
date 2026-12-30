//! The modem and the session with the relay.

use core::future::{poll_fn, Future};
use core::pin::pin;
use core::task::Poll;

use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_init, encode_udp_transport, initiator_finish_paced,
    initiator_start_paced, HandshakeInit, HandshakeResp, NoiseSession, Packet,
};

use super::board::Board;
use super::car::Car;
use crate::hal::{CellularModem, Clock, Csprng, GnssFix, HalError};
use crate::inputs::HANDSHAKE_PAUSE_MS;
use crate::session::{await_handshake_reply, LteHold, SessionWatch};
use crate::{DataBudgetGovernor, ReconnectBackoff};

/// Longer than any packet of the protocol with its frame around it.
const DATAGRAM_MAX: usize = 1_024;
/// The time from one look for a datagram to the next (ms).
const RECEIVE_EVERY_MS: u64 = 250;
/// After a packet was sent, its answer is waited for this long (ms).
const ANSWER_MS: u64 = 1_000;
/// How long the modem may take to stop before a restart (ms).
const STOP_MAX_MS: u64 = 30_000;

/// Who the module is, and which relay it talks to.
pub struct LinkKeys {
    pub device_id: [u8; 8],
    pub device_priv: [u8; 32],
    pub relay_pub: [u8; 32],
}

/// The modem and the session with the relay. Nobody else gets the modem, and everything slow it
/// does is waited for in [`Car::guard`], so the safety tick goes on whoever calls.
///
/// After a new session ([`Self::connect`]) and after [`Self::take_fix`], what was on its way must be
/// sent again ([`super::Journal::on_link_down`]).
pub struct RelayLink<B: Board> {
    modem: B::Modem,
    keys: LinkKeys,
    session: Option<NoiseSession>,
    watch: SessionWatch,
    backoff: ReconnectBackoff,
    pub(super) budget: DataBudgetGovernor,
    /// Told of every command.
    pub(super) hold: LteHold,
    /// The last attempt left the modem on, and it should be off until the next one.
    rest_due: bool,
    /// The radio of the second link is on (development builds).
    wifi_on: bool,
    last_receive_ms: u64,
    /// The last look for a datagram went well and found none.
    nothing_waits: bool,
    last_send_ms: u64,
    /// `None`: the next one goes at once.
    last_keepalive_ms: Option<u64>,
    plain: [u8; DATAGRAM_MAX],
    wire: [u8; DATAGRAM_MAX],
}

impl<B: Board> RelayLink<B> {
    pub(super) fn new(modem: B::Modem, keys: LinkKeys, budget: DataBudgetGovernor) -> Self {
        Self {
            modem,
            keys,
            session: None,
            watch: SessionWatch::default(),
            backoff: ReconnectBackoff::new(),
            budget,
            hold: LteHold::default(),
            rest_due: false,
            wifi_on: false,
            last_receive_ms: 0,
            nothing_waits: false,
            last_send_ms: 0,
            last_keepalive_ms: None,
            plain: [0; DATAGRAM_MAX],
            wire: [0; DATAGRAM_MAX],
        }
    }

    /// There is a session. The relay may still be out of reach.
    pub const fn is_up(&self) -> bool {
        self.session.is_some()
    }

    /// Bytes on the mobile network in the current budget window.
    pub const fn data_used(&self) -> u64 {
        self.budget.bytes_used()
    }

    /// For every pass of the main loop: sets up a session when that is due and allowed, and lets
    /// the modem rest during the long waits. `true` when there is a new session.
    pub(super) async fn connect(&mut self, car: &mut Car<B>, rng: &mut B::Rng) -> bool {
        let now_ms = car.now_ms();
        let session = self.session.as_ref();
        let keys_too_old = session.is_some_and(|s| s.needs_rekey(now_ms));
        if keys_too_old && !car.outputs_busy() && !self.hold.active(now_ms) {
            // A new session follows at once, with no command in progress to lose.
            self.session = None;
        }
        let may_connect = !self.is_up() && car.reconnect_allowed();
        if may_connect && self.modem.take_link_up() {
            // The waits were for the link that did not work.
            self.backoff.on_success();
        }
        let due = may_connect && self.backoff.can_attempt(now_ms);
        if due {
            self.try_connect(car, rng).await;
        }
        self.rest(car).await;
        due && self.is_up()
    }

    async fn try_connect(&mut self, car: &mut Car<B>, rng: &mut B::Rng) {
        let began_ms = car.now_ms();
        if car.guard(pin!(self.modem.power_on())).await.is_ok() {
            let mut ephemeral = [0; 32];
            rng.fill_bytes(&mut ephemeral);
            let clock = car.clock();
            let session = car.guard(pin!(self.handshake(&clock, ephemeral))).await;
            self.session = session;
            self.modem.note_session(self.is_up());
            if !self.is_up() {
                B::print(format_args!(
                    "relay: no valid handshake reply (wrong address or key?)"
                ));
            }
        }
        if self.is_up() {
            self.watch.restart(car.now_ms());
            self.backoff.on_success();
            // Only a frame from the car makes the relay use the new session alone.
            self.last_keepalive_ms = None;
            self.rest_due = false;
        } else {
            // The waits count from the end of the attempt, except the first: an update has only
            // 120 s to reach the relay before it is rolled back.
            let first = self.backoff.failures() == 0;
            let from_ms = if first { began_ms } else { car.now_ms() };
            self.backoff.on_failure(from_ms);
            self.rest_due = self.backoff.modem_rests(self.modem.no_sim());
        }
    }

    /// Only for [`Car::guard`].
    async fn handshake(&mut self, clock: &B::Clock, ephemeral: [u8; 32]) -> Option<NoiseSession> {
        let now_ms = clock.now_ms();
        let pause = async || clock.sleep_ms(HANDSHAKE_PAUSE_MS).await;
        let (own, relay) = (self.keys.device_priv, self.keys.relay_pub);
        let started = initiator_start_paced(own, ephemeral, relay, &pause).await;
        let (init, state) = started.ok()?;
        let mut wire = [0; 1 + HandshakeInit::WIRE_LEN];
        let len = encode_udp_handshake_init(&init, &mut wire).ok()?;
        self.modem.udp_send(&wire[..len]).await.ok()?;
        self.meter(now_ms, len);
        let reply = await_handshake_reply(&mut self.modem, clock).await?;
        self.meter(now_ms, 1 + HandshakeResp::WIRE_LEN);
        let finished = initiator_finish_paced(state, &reply, now_ms, &pause).await;
        finished.ok()
    }

    /// Nothing can reach the car without a session, so the modem is off during the long waits,
    /// and always without a SIM. After an attempt in a remote run this waits for its end.
    async fn rest(&mut self, car: &mut Car<B>) {
        if !self.rest_due || car.outputs_busy() {
            return;
        }
        self.rest_due = false;
        let result = match car.guard(pin!(self.modem.power_off())).await {
            Ok(()) => "off",
            Err(_) => "could not be switched off",
        };
        let wait_ms = self.backoff.next_attempt_ms().saturating_sub(car.now_ms());
        B::print(format_args!(
            "modem: {result}, next attempt in {} s",
            wait_ms / 1_000
        ));
    }

    /// Counts a datagram, unless the current link is free of charge.
    fn meter(&mut self, now_ms: u64, len: usize) {
        if self.modem.metered() {
            self.budget.record_datagram(now_ms, len);
        }
    }

    /// Sends one packet. Fails without a session.
    pub(super) async fn send(&mut self, car: &mut Car<B>, packet: &Packet) -> Result<(), HalError> {
        let session = self.session.as_mut().ok_or(HalError::ModemError)?;
        let (id, plain, wire) = (&self.keys.device_id, &mut self.plain, &mut self.wire);
        let len = encode_udp_transport(id, session, packet, plain, wire)
            .map_err(|_| HalError::ModemError)?;
        car.guard(pin!(self.modem.udp_send(&self.wire[..len])))
            .await?;
        self.last_send_ms = car.now_ms();
        self.meter(self.last_send_ms, len);
        Ok(())
    }

    /// The time until the next keepalive: `interval_ms` after the last one, or as long as the
    /// current link allows. An unanswered one is soon followed by the next, except above the data
    /// cap.
    fn until_keepalive_ms(&mut self, car: &Car<B>, interval_ms: u64) -> u64 {
        let now_ms = car.now_ms();
        let mut interval_ms = interval_ms.min(self.modem.max_keepalive_ms().unwrap_or(u64::MAX));
        if !self.budget.over_cap(now_ms) {
            interval_ms = self.watch.keepalive_interval_ms(interval_ms);
        }
        self.last_keepalive_ms.map_or(0, |last_ms| {
            last_ms.saturating_add(interval_ms).saturating_sub(now_ms)
        })
    }

    pub(super) fn keepalive_due(&mut self, car: &Car<B>, interval_ms: u64) -> bool {
        self.until_keepalive_ms(car, interval_ms) == 0
    }

    /// The time until something is to be done for the link: the next keepalive, or without a
    /// session the next attempt. `None` while something may still come from the relay.
    pub(super) fn rest_ms(&mut self, car: &Car<B>, keepalive_ms: u64) -> Option<u64> {
        let now_ms = car.now_ms();
        if !self.is_up() {
            return Some(self.backoff.next_attempt_ms().saturating_sub(now_ms));
        }
        let was_answered = now_ms.saturating_sub(self.last_send_ms) >= ANSWER_MS;
        (self.nothing_waits && was_answered).then(|| self.until_keepalive_ms(car, keepalive_ms))
    }

    /// The module has rested. What ended that may be a datagram, so the next look comes at once.
    pub(super) fn note_wake(&mut self) {
        self.last_receive_ms = 0;
        self.modem.note_wake();
    }

    /// Sends a keepalive, which the relay answers. If that fails, the session has ended.
    pub(super) async fn send_keepalive(
        &mut self,
        car: &mut Car<B>,
        vbat_mv: u16,
        state: u8,
    ) -> Result<(), HalError> {
        let began_ms = car.now_ms();
        let sent = self.send(car, &Packet::Keepalive { vbat_mv, state }).await;
        if sent.is_ok() {
            self.last_keepalive_ms = Some(began_ms);
            self.watch.on_keepalive(car.now_ms());
        } else {
            self.end_session(car);
        }
        sent
    }

    /// For every pass of the main loop: looks for one datagram, but only every
    /// [`RECEIVE_EVERY_MS`]. The packet is a copy, so the link is free while it is handled.
    pub(super) async fn receive(&mut self, car: &mut Car<B>) -> Option<Packet> {
        let now_ms = car.now_ms();
        if now_ms.saturating_sub(self.last_receive_ms) < RECEIVE_EVERY_MS {
            return None;
        }
        self.last_receive_ms = now_ms;
        if !self.is_up() {
            return None;
        }
        let received = car.guard(pin!(self.modem.udp_recv(&mut self.wire))).await;
        self.watch.on_receive(received.is_ok());
        self.nothing_waits = received == Ok(0);
        let len = received.ok().filter(|&len| len > 0)?;
        self.meter(car.now_ms(), len);
        let (id, session) = (&self.keys.device_id, self.session.as_mut()?);
        let packet = decode_udp_transport(id, session, &self.wire[..len], &mut self.plain).ok()?;
        self.watch.on_packet(car.now_ms(), &packet);
        Some(packet)
    }

    /// Ends a session that the relay no longer answers, but only when a new one may be set up.
    /// `awaiting_ack`: something was sent that the relay has to acknowledge.
    pub(super) fn end_dead_session(&mut self, car: &Car<B>, awaiting_ack: bool) {
        let dead = self.is_up()
            && car.reconnect_allowed()
            && self.watch.is_dead(car.now_ms(), awaiting_ack);
        if dead {
            B::print(format_args!("relay: no reply; starting a new session"));
            self.end_session(car);
        }
    }

    /// The session does not work. The next one waits its time.
    fn end_session(&mut self, car: &Car<B>) {
        self.session = None;
        self.backoff.on_failure(car.now_ms());
    }

    /// The session goes over Wi-Fi (development builds).
    pub(super) fn is_over_wifi(&self) -> bool {
        self.is_up() && !self.modem.metered()
    }

    /// Switches Wi-Fi on or off (development builds), but neither with an output on nor with a
    /// command on its way. No output can come on meanwhile: every command comes from the main
    /// loop, which waits here.
    pub(super) async fn set_wifi(&mut self, car: &mut Car<B>, on: bool) {
        if on == self.wifi_on || car.outputs_busy() || self.hold.active(car.now_ms()) {
            return;
        }
        if self.is_over_wifi() {
            self.session = None;
        }
        self.wifi_on = on;
        car.guard(pin!(self.modem.set_wifi(on))).await;
    }

    /// Ends a session over cellular once Wi-Fi is back (development builds).
    pub(super) async fn switch_back(&mut self, car: &mut Car<B>) {
        if !self.is_up() || car.outputs_busy() || !self.modem.should_switch() {
            return;
        }
        B::print(format_args!("link: wifi back, switching"));
        self.session = None;
        // Closed first, so that a GNSS window cannot open it again.
        car.guard(pin!(self.modem.release_cellular_data())).await;
    }

    /// Asks where the car is, for `timeout_ms` at most. Nothing goes to the relay meanwhile and
    /// nothing comes from it.
    pub(super) async fn take_fix(&mut self, car: &mut Car<B>, timeout_ms: u32) -> Option<GnssFix> {
        let fix = car
            .guard(pin!(self.modem.acquire_gnss_fix(timeout_ms)))
            .await;
        // The modem was away on purpose. The next keepalive tells the relay that it is back.
        self.watch.restart(car.now_ms());
        self.last_keepalive_ms = None;
        fix.unwrap_or(None)
    }

    /// Lends the modem to a test of the bench console, which may close the socket.
    #[cfg(any(test, feature = "bench"))]
    pub(super) async fn bench_modem<T>(
        &mut self,
        car: &mut Car<B>,
        test: impl AsyncFnOnce(&mut B::Modem) -> T,
    ) -> T {
        let result = car.guard(pin!(test(&mut self.modem))).await;
        // As after a fix. The next keepalive also opens the socket again.
        self.watch.restart(car.now_ms());
        self.last_keepalive_ms = None;
        result
    }

    /// Before a planned restart: gives the modem [`STOP_MAX_MS`] to stop.
    pub(super) async fn before_restart(&mut self, car: &mut Car<B>) {
        let clock = car.clock();
        let mut stop = pin!(self.modem.before_restart());
        let mut timeout = pin!(clock.sleep_ms(STOP_MAX_MS));
        let stopped = poll_fn(|cx| match stop.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(()),
            Poll::Pending => timeout.as_mut().poll(cx),
        });
        car.guard(pin!(stopped)).await;
    }

    /// The restart was called off after [`Self::before_restart`]: a new session follows at once.
    pub(super) fn restart_called_off(&mut self) {
        self.session = None;
    }

    /// Before a deep sleep: the modem off, and its supply with it.
    pub(super) async fn shut_down(&mut self, car: &mut Car<B>) {
        self.session = None;
        if self.wifi_on {
            self.wifi_on = false;
            car.guard(pin!(self.modem.set_wifi(false))).await;
        }
        let _ = car.guard(pin!(self.modem.power_off())).await;
        if car.guard(pin!(self.modem.cut_supply())).await.is_err() {
            B::print(format_args!("pmu: the modem supply is still on"));
        }
    }

    /// The modem, for the report of the bench console.
    #[cfg(feature = "bench")]
    pub const fn modem(&self) -> &B::Modem {
        &self.modem
    }
}
