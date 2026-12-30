//! What the module sends by itself, and when.

use rstart_proto::{IdleRecord, LogBody, Packet};

use super::{Board, Controller};
use crate::{IgnitionState, PowerGpsConfig};

/// The longest time between two keepalives while a new image waits for a packet from the relay
/// (ms): either can get lost, and after 120 s the image before it boots. The relay has time to
/// answer, so a dead session is still noticed.
const UNCONFIRMED_KEEPALIVE_MS: u64 = 20_000;

impl<B: Board> Controller<B> {
    /// The time from one keepalive to the next, as far as the car is concerned.
    fn keepalive_ms(&self) -> u64 {
        let interval_ms = PowerGpsConfig::default_config().normal_keepalive_ms;
        if self.is_parked() {
            interval_ms
        } else {
            interval_ms.min(self.settings.keepalive_active_ms)
        }
    }

    /// Records the car's state as often as keepalives go, with a session or without.
    pub(super) async fn log_telemetry(&mut self) {
        let (now_ms, interval_ms) = (self.car.now_ms(), self.keepalive_ms());
        let (parked, snapshot) = (self.is_parked(), self.snapshot());
        let telemetry = &mut self.telemetry;
        if let Some(due) = telemetry.next(now_ms, interval_ms, parked, || snapshot) {
            let (car, saves) = (&self.car, &mut self.saves);
            self.journal.record(LogBody::Telem(due), car, saves).await;
        }
    }

    /// Sends a keepalive when it is due. In a remote run the state of the run goes with it.
    pub(super) async fn send_keepalive(&mut self) {
        if !self.link.is_up() || !self.keepalive_due() {
            return;
        }
        let (now_ms, state) = (self.car.now_ms(), &self.car.state);
        let vehicle = state.supervisor.vehicle_state(now_ms);
        let code = self.battery.overlay_vehicle_state(vehicle).code();
        let vbat_mv = state.snap.vbat_mv;
        let sent = self.link.send_keepalive(&mut self.car, vbat_mv, code).await;
        let now_ms = self.car.now_ms();
        if sent.is_err() || !self.link.budget.allow_optional_telemetry(now_ms) {
            return;
        }
        if let Some(run) = self.remote_run() {
            self.announced_run = Some(run.session_id);
            let _ = self.link.send(&mut self.car, &Packet::IdlePush(run)).await;
        }
    }

    /// The same, as far as the data cap and a new image allow.
    pub(super) fn keepalive_interval_ms(&mut self) -> u64 {
        let now_ms = self.car.now_ms();
        let mut interval_ms = self.keepalive_ms();
        if self.link.budget.over_cap(now_ms) {
            interval_ms = interval_ms.max(PowerGpsConfig::default_config().over_cap_keepalive_ms);
        }
        if self.updates.ota.awaiting_boot_confirm() {
            interval_ms = interval_ms.min(UNCONFIRMED_KEEPALIVE_MS);
        }
        interval_ms
    }

    fn keepalive_due(&mut self) -> bool {
        let (now_ms, interval_ms) = (self.car.now_ms(), self.keepalive_interval_ms());
        // The app shows how long a run has lasted from its first packet on, so that goes at once.
        let run = self.remote_run().map(|run| run.session_id);
        let new_run = run.is_some()
            && run != self.announced_run
            && self.link.budget.allow_optional_telemetry(now_ms);
        new_run || self.link.keepalive_due(&self.car, interval_ms)
    }

    /// The remote run in progress, while its engine runs.
    fn remote_run(&self) -> Option<IdleRecord> {
        let state = &self.car.state;
        let running = matches!(
            state.supervisor.state(),
            IgnitionState::RemoteRunning { .. }
        );
        state.idle_tracker.active().filter(|_| running)
    }

    /// Sends the oldest alert until the relay has it, then records. One packet in a pass.
    pub(super) async fn send_from_log(&mut self) {
        if !self.link.is_up() {
            return;
        }
        let budget = &mut self.link.budget;
        if let Some(packet) = self.journal.next_packet(&self.car, budget).await {
            // If this fails, the journal gives it again later.
            let _ = self.link.send(&mut self.car, &packet).await;
        }
    }

    /// Sends the car's state when it changes: its records stay in the car during a remote run. The end
    /// of a deep sleep goes out above the data cap too, as its begin does.
    pub(super) async fn send_live_status(&mut self) {
        let now_ms = self.car.now_ms();
        let is_allowed =
            self.live_status.told_of_sleep() || self.link.budget.allow_optional_telemetry(now_ms);
        if !self.link.is_up() || !is_allowed {
            return;
        }
        if let Some(packet) = self.live_status.next(now_ms, self.snapshot()) {
            let _ = self.link.send(&mut self.car, &packet).await;
        }
    }

    /// Sends the oldest finished remote run until the relay has it.
    pub(super) async fn send_finished_run(&mut self) {
        let now_ms = self.car.now_ms();
        if !self.link.is_up() || self.link.budget.over_cap(now_ms) {
            return;
        }
        // It may have ended in this pass.
        self.saves.queue_idle(&mut self.car.state);
        if let Some(run) = self.saves.idle.due(now_ms) {
            let packet = Packet::IdlePush(run);
            if self.link.send(&mut self.car, &packet).await.is_ok() {
                self.saves.idle.resend.sent(now_ms);
            }
        }
    }

    /// Sends the oldest trip until the relay has it. Above the data cap the trips wait in flash.
    pub(super) async fn send_trip(&mut self) {
        let now_ms = self.car.now_ms();
        if !self.link.is_up() || self.link.budget.over_cap(now_ms) {
            return;
        }
        let oldest = self.car.state.trips.peek_oldest();
        if let Some(packet) = self.trip_sender.next(now_ms, oldest) {
            if self.link.send(&mut self.car, &packet).await.is_ok() {
                self.trip_sender.on_sent(now_ms, &packet);
            }
        }
    }
}
