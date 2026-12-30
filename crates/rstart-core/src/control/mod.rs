//! The main loop of the module, without its hardware: [`Board`] names the drivers.

mod bench;
mod board;
mod boot;
mod car;
mod commands;
mod journal;
mod place;
mod power;
mod relay_link;
mod rest;
mod saves;
mod sending;
#[cfg(test)]
mod tests;
mod ticking;
mod updates;

pub use bench::{bench_output_refusal, REDUCED_REFUSAL};
pub use board::{Board, Drivers, NoHooks, TickHooks};
pub use boot::{BootParts, Settings, SLEPT_UNKNOWN};
pub use car::{Car, CarDrivers, CarState, FlashPermit};
pub use journal::Journal;
pub use power::HIBERNATE_SLEEP_S;
pub use relay_link::{LinkKeys, RelayLink};
pub use rest::REST_MAX_MS;
use saves::Kept;
pub use saves::{Counter, Saves};
pub use updates::Updates;

use rstart_proto::{
    AlertEvent, FaultCode, LogBody, LogEvent, OtaChunkReq, Packet, TelemetrySnapshot,
};

use crate::restarts::RestartGate;
use crate::snapshot::{build_snapshot, TelemetryCadence};
use crate::{
    cabin_c_x10_from_mv, BatteryGuardian, BatteryTier, CabinAction, CabinSensor, ClockSource,
    CommandAuthenticator, IgnitionState, LiveStatus, ParkedRadioFacts, ParkedRadioPolicy,
    TripSender,
};

/// What the caller does after a pass.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// [`Car::idle`], then the next pass.
    Again,
    /// A sleep of the processor for `max_ms` at most, then the next pass. Data from the modem ends
    /// it. Data that came since the last look must keep it from beginning, or that waits until the
    /// end. Every output is off, KILL holds the expander in reset, and CAN is off. The memory, the
    /// clock and the modem go on.
    Rest { max_ms: u64 },
    /// Restarts the module, for this reason. Everything is saved.
    Restart(&'static str),
    /// A deep sleep, so that the car can still start. The modem, CAN and every output are off, and
    /// everything is saved, `save_age_s` ago. The next boot gets that plus the length of the sleep,
    /// [`HIBERNATE_SLEEP_S`] ([`Settings::slept_s`]).
    Sleep { save_age_s: u32 },
}

/// The module: who owns what, and the order of one pass of the main loop.
///
/// Only the main loop waits for the modem, for flash and for the relay, for one thing after the
/// other. The safety tick goes on meanwhile ([`Car::guard`]).
pub struct Controller<B: Board> {
    pub car: Car<B>,
    link: RelayLink<B>,
    journal: Journal<B>,
    saves: Saves<B>,
    updates: Updates<B>,
    auth: CommandAuthenticator,
    battery: BatteryGuardian,
    parked_radio: ParkedRadioPolicy,
    cabin: CabinSensor,
    trip_sender: TripSender,
    live_status: LiveStatus,
    telemetry: TelemetryCadence,
    restart_gate: RestartGate,
    rng: B::Rng,
    settings: Settings,
    boot_ms: u64,
    /// The last pass ended with a rest.
    rested: bool,
    /// The module woke from its deep sleep and has only looked at the battery so far. Nothing of
    /// this boot is in flash.
    only_looks: bool,
    /// The fuel level from before the boot has its age, or needs none.
    fuel_dated: bool,
    /// When a parked car's cabin temperature was last asked for.
    cabin_asked_ms: Option<u64>,
    /// The owner drove on the key in the last pass.
    was_driving: bool,
    /// The last remote run that the relay was told of.
    announced_run: Option<u64>,
}

impl<B: Board> Controller<B> {
    /// One pass of the main loop.
    pub async fn pass(&mut self) -> Next {
        self.note_wake();
        self.car.tick().await;
        if self.only_looks {
            if let Some(sleep) = self.look_at_battery().await {
                return sleep;
            }
        }
        self.journal.keep(&mut self.car, &mut self.saves).await;
        self.date_restored_fuel();
        self.watch_battery().await;
        self.save_changes().await;
        if self.battery.sleep_is_due(self.car.now_ms()) && self.may_hibernate() {
            self.battery.hibernate();
        }
        if self.battery.tier() == BatteryTier::SelfHibernating {
            return self.sleep_when_settled().await;
        }
        self.check_image().await;
        self.read_cabin().await;
        self.note_key_drive().await;
        self.note_warm_engine().await;
        self.poll_bluetooth().await;
        self.switch_wifi().await;
        self.take_fix().await;
        self.connect().await;
        self.log_telemetry().await;
        self.send_keepalive().await;
        self.link.switch_back(&mut self.car).await;
        self.send_from_log().await;
        self.send_live_status().await;
        self.send_finished_run().await;
        self.send_trip().await;
        if let Some(packet) = self.link.receive(&mut self.car).await {
            self.on_packet(packet).await;
        }
        self.request_chunk_again().await;
        self.end_dead_session();
        match self.restart_when_ready().await {
            Next::Again => self.rest_or_go_on(),
            next => next,
        }
    }

    async fn on_packet(&mut self, packet: Packet) {
        let now_ms = self.car.now_ms();
        self.updates.ota.confirm_boot(now_ms);
        match packet {
            Packet::ChallengeReq { req_id } => {
                // The command may need to know that the bus is quiet.
                self.car.state.can.listen_now();
                self.car.wake_outputs();
                self.link.hold.on_challenge(now_ms);
                let nonce = self.auth.issue_challenge(now_ms, &mut self.rng);
                let answer = Packet::ChallengeResp { req_id, nonce };
                let _ = self.link.send(&mut self.car, &answer).await;
            }
            Packet::CommandExec { req_id, cmd } => self.on_command(req_id, &cmd).await,
            // Above the data cap the part is dropped, and the update ends.
            Packet::OtaChunkResp(chunk) if !self.link.budget.over_cap(now_ms) => {
                match self.updates.on_chunk(&chunk, &mut self.car).await {
                    Ok(Some(request)) => self.request_chunk(request).await,
                    Ok(None) => {}
                    Err(code) => self.raise(AlertEvent::Fault(code)).await,
                }
            }
            Packet::AlertAck { .. } | Packet::LogAck(_) => {
                let (car, saves) = (&self.car, &mut self.saves);
                self.journal.on_ack(&packet, car, saves).await;
            }
            Packet::TripAck { trip_id } => {
                if self.car.state.trips.ack(trip_id) {
                    self.trip_sender.on_ack();
                    self.car.state.trips_dirty = true;
                    self.saves.save_trips(&mut self.car).await;
                }
            }
            Packet::IdleAck { session_id } => self.saves.idle.ack(session_id),
            Packet::DistanceSupported => self.trip_sender.on_distance_supported(),
            Packet::TimeSync { unix_s } => self.set_wall(unix_s, ClockSource::Relay),
            _ => {}
        }
    }

    /// Raises an alert that the main loop has found.
    async fn raise(&mut self, alert: AlertEvent) {
        self.car.tell_hooks(&alert);
        self.store_alert(alert).await;
    }

    /// Stores an alert in the car's log, from where it goes to the relay until that has it.
    /// Without a usable log it is sent now, and only once.
    async fn store_alert(&mut self, alert: AlertEvent) {
        let snapshot = self.snapshot();
        let (car, saves) = (&self.car, &mut self.saves);
        let Err(unstored) = self.journal.alert(alert, snapshot, car, saves).await else {
            return;
        };
        let alert_seq = unstored.alert_seq;
        let push = Packet::AlertPush {
            alert_seq,
            boot_id: unstored.boot_id,
            age_s: 0,
            alert,
            snapshot,
        };
        if self.link.send(&mut self.car, &push).await.is_err() {
            B::print(format_args!(
                "alert {alert_seq} ({}) lost: no offline log and no link",
                alert.name()
            ));
        }
    }

    /// Stores the alerts that the ticks have raised.
    async fn store_tick_alerts(&mut self) {
        while let Some(alert) = self.car.state.take_alert() {
            self.store_alert(alert).await;
        }
    }

    /// Saves what the ticks and the main loop have found. The alerts go first: the state replaces
    /// the fuel level that a fill-up was measured from.
    async fn save_changes(&mut self) {
        self.saves.queue_idle(&mut self.car.state);
        self.saves.save_idle(&self.car).await;
        self.store_tick_alerts().await;
        let budget = &mut self.link.budget;
        self.saves.save_due(&mut self.car, budget).await;
    }

    pub const fn link(&self) -> &RelayLink<B> {
        &self.link
    }

    pub const fn journal(&self) -> &Journal<B> {
        &self.journal
    }

    pub const fn saves(&self) -> &Saves<B> {
        &self.saves
    }

    pub const fn updates(&self) -> &Updates<B> {
        &self.updates
    }

    pub const fn battery(&self) -> &BatteryGuardian {
        &self.battery
    }

    /// What the relay and the app are told about the car.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let state = &self.car.state;
        build_snapshot(
            self.car.now_ms(),
            state.snap.vbat_mv,
            &state.supervisor,
            &state.can,
            &state.drive.gps,
            &self.battery,
            &self.cabin,
        )
    }

    fn is_parked(&self) -> bool {
        self.car.state.supervisor.state() == IgnitionState::Parked
    }

    fn set_wall(&mut self, unix_s: u32, source: ClockSource) {
        let (now_ms, wall) = (self.car.now_ms(), &mut self.car.state.wall);
        if wall.should_accept(now_ms, source) {
            wall.set(now_ms, unix_s, source);
        }
    }

    /// Once the time is known, the fuel level from before the boot gets its age.
    fn date_restored_fuel(&mut self) {
        let state = &mut self.car.state;
        if self.fuel_dated || !state.wall.is_known() {
            return;
        }
        self.fuel_dated = true;
        let fuel = self.saves.state().cached_fuel;
        if let Some(read_ms) = fuel.and_then(|f| state.wall.mono_ms_for_unix(f.unix_s)) {
            // Does nothing if the car has told a new level meanwhile.
            state.can.set_fuel_updated_ms(read_ms);
        }
    }

    /// Judges the battery, and keeps what refuses a start for the next boot.
    async fn watch_battery(&mut self) {
        let (now_ms, state) = (self.car.now_ms(), &self.car.state);
        let ignition = state.supervisor.state();
        let may_crank =
            ignition.is_session() || matches!(ignition, IgnitionState::HandingOff { .. });
        // With the engine running no reading counts as one at rest. A remote start pulls the
        // voltage down too, which must neither lock out the next one nor bring the deep sleep.
        let rpm = state.can.rpm.max(u16::from(may_crank));
        let (vbat_mv, driving) = (state.snap.vbat_mv, ignition.is_driving_key());
        self.battery.note_cabin(self.cabin.reading());
        // The first readings after a rest could be too high, and the highest one counts.
        if self.car.inputs_known() {
            if let Some(alert) = self.battery.update(now_ms, vbat_mv, driving, rpm) {
                self.raise(alert).await;
            }
        }

        let latched_fault = self.car.state.supervisor.latched_fault();
        self.saves.edit(|state| {
            state.low_battery_lockout = self.battery.start_locked_out();
            state.latched_fault = latched_fault.map(FaultCode::to_u8);
        });
    }

    async fn check_image(&mut self) {
        if let Some(alert) = self.updates.check_image(&self.car).await {
            self.raise(alert).await;
        }
    }

    /// Reads the cabin temperature now and then. Its sensor has power only for that.
    async fn read_cabin(&mut self) {
        if !self.settings.has_cabin_sensor {
            return;
        }
        if self.is_parked() && self.until_cabin_read_ms() == 0 {
            self.cabin_asked_ms = Some(self.car.now_ms());
            // The expander switches the sensor. Without it the read fails.
            let _ = self.car.outputs_ready().await;
            self.cabin.request_read();
        }
        let (now_ms, can) = (self.car.now_ms(), &self.car.state.can);
        let engine_running = can.rpm > can.config().can_tx_min_rpm;
        let mut action = self.cabin.poll(now_ms, engine_running);
        if action == CabinAction::StartRead {
            let (mv, ntc) = (self.car.cabin_mv(), &self.settings.ntc);
            let c_x10 = mv.and_then(|mv| cabin_c_x10_from_mv(mv, ntc).ok());
            action = self.cabin.on_result(now_ms, c_x10);
        }
        if action == CabinAction::PowerOn && self.car.set_cabin_power(true).await.is_err() {
            self.cabin.on_power_fault(now_ms);
        }
        // In every pass, because switching it off can fail.
        if !self.cabin.is_busy() {
            let _ = self.car.set_cabin_power(false).await;
        }
    }

    /// Records when the owner starts and stops driving on the key.
    async fn note_key_drive(&mut self) {
        let driving = self.car.state.supervisor.state().is_driving_key();
        if driving == self.was_driving {
            return;
        }
        self.was_driving = driving;
        let event = if driving {
            LogEvent::IgnitionOn
        } else {
            LogEvent::IgnitionOff
        };
        let (car, saves) = (&self.car, &mut self.saves);
        self.journal.record(LogBody::Event(event), car, saves).await;
    }

    async fn note_warm_engine(&mut self) {
        let state = &mut self.car.state;
        let running = matches!(
            state.supervisor.state(),
            IgnitionState::RemoteRunning { .. }
        );
        if let Some(alert) = state.can.check_warmup_alert(running) {
            self.raise(alert).await;
        }
    }

    async fn poll_bluetooth(&mut self) {
        let snapshot = self.snapshot();
        let polled = self
            .updates
            .poll_bluetooth(
                &mut self.car,
                &mut self.saves,
                &mut self.link.budget,
                &mut self.auth,
                &mut self.rng,
                snapshot,
            )
            .await;
        if let Err(code) = polled {
            self.raise(AlertEvent::Fault(code)).await;
        }
    }

    /// Wi-Fi only while parked, and not for ever (development builds).
    async fn switch_wifi(&mut self) {
        let ignition = self.car.state.supervisor.state();
        let facts = ParkedRadioFacts {
            driving: ignition.is_driving_key(),
            in_session: ignition.is_session(),
            connected: self.link.is_over_wifi(),
            rested_mv: self.battery.rested_mv(),
            start_locked_out: self.battery.start_locked_out(),
        };
        let wanted = self.parked_radio.is_wanted(self.car.now_ms(), facts);
        // An alert that is already on its way goes out first. It holds the link for a limited time.
        let alert_waits = facts.connected && !facts.driving && self.journal.sendable_alert_waits();
        // Should the radio's start be what crashes the module, it ends here.
        let on = (wanted || alert_waits) && !self.car.state.supervisor.reduced;
        self.link.set_wifi(&mut self.car, on).await;
    }

    async fn connect(&mut self) {
        if self.link.connect(&mut self.car, &mut self.rng).await {
            // What was on its way in the last session goes again at once.
            self.journal.on_link_down();
            self.trip_sender.on_new_session();
            self.saves.idle.resend.send_now();
        }
    }

    /// Asks the relay for a part of an image.
    async fn request_chunk(&mut self, request: OtaChunkReq) {
        let packet = Packet::OtaChunkReq(request);
        // Whether it was sent or not, it is asked for again when no answer comes.
        let _ = self.link.send(&mut self.car, &packet).await;
        self.updates.ota.note_request_sent(self.car.now_ms());
    }

    async fn request_chunk_again(&mut self) {
        if !self.link.is_up() || self.car.outputs_busy() {
            return;
        }
        let now_ms = self.car.now_ms();
        let over_cap = self.link.budget.over_cap(now_ms);
        match self.updates.request_again(now_ms, over_cap) {
            Ok(Some(request)) => {
                let packet = Packet::OtaChunkReq(request);
                let _ = self.link.send(&mut self.car, &packet).await;
            }
            Ok(None) => {}
            Err(code) => self.raise(AlertEvent::Fault(code)).await,
        }
    }

    fn end_dead_session(&mut self) {
        // Above the data cap no trip is sent. A finished run does not count: an old relay does
        // not know them and never answers.
        let trip_waits = self.trip_sender.awaiting_ack()
            && self.car.state.trips.peek_oldest().is_some()
            && !self.link.budget.over_cap(self.car.now_ms());
        let awaiting_ack = self.journal.awaiting_ack() || trip_waits;
        self.link.end_dead_session(&self.car, awaiting_ack);
    }
}
