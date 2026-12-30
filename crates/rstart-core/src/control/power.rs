//! What must be done and saved before the module sleeps or restarts.

use rstart_proto::Packet;

use super::{Board, Controller, Next, SLEPT_UNKNOWN};
use crate::hal::HalError;
use crate::restarts::{ALERT_RETRY_S, ALERT_SETTLE_MAX_MS, REDUCED_MODE_MS};
use crate::{BatteryTier, ClockSource, OtaState};

/// The length of one deep sleep, from one look at the battery to the next (s).
pub const HIBERNATE_SLEEP_S: u32 = 15 * 60;
/// How long the relay has to answer the news of a sleep, before it goes again (ms).
const TELL_AGAIN_MS: u64 = 10_000;
/// How long a sleep waits after the starter has turned (ms). By then the alternator charges.
const AFTER_CRANK_MS: u64 = 10_000;
/// The longest look at the battery that a START wire can bring (ms).
const LOOK_MAX_MS: u64 = 60_000;

impl<B: Board> Controller<B> {
    /// Whether a deep sleep that is due may begin now: with the car parked, and no output, command,
    /// update or Bluetooth window in progress.
    pub(super) fn may_hibernate(&self) -> bool {
        self.is_parked()
            && !self.car.outputs_busy()
            && !self.link.hold.active(self.car.now_ms())
            && !self.updates.is_busy()
            && !self.car.state.ble_window.is_armed()
    }

    /// The short look at the battery after a deep sleep, with the modem off. When there is nothing
    /// new the module sleeps on, and nothing was written to flash: hundreds of looks in a row would
    /// wear it out. `None` when the pass goes on.
    ///
    /// When the starter turns, the look goes on until the alternator charges. A sense wire that is
    /// always high makes it no longer than [`LOOK_MAX_MS`].
    pub(super) async fn look_at_battery(&mut self) -> Option<Next> {
        let locked_out = self.battery.start_locked_out();
        let end_ms = self.car.now_ms().saturating_add(LOOK_MAX_MS);
        let mut not_before_ms = 0;
        while self.battery.tier() == BatteryTier::SelfHibernating
            && (!self.battery.has_level() || self.car.now_ms() < not_before_ms)
        {
            self.car.idle().await;
            self.car.tick().await;
            self.watch_battery().await;
            if self.car.state.snap.start_sense {
                not_before_ms = end_ms.min(self.car.now_ms() + AFTER_CRANK_MS);
            }
        }
        let save_age_s = self.save_age_s();
        let alert_is_due = !self.journal.alerts_settled() && save_age_s >= ALERT_RETRY_S;
        let is_unchanged = self.battery.tier() == BatteryTier::SelfHibernating
            && self.battery.start_locked_out() == locked_out
            && !self.car.state.has_alert();
        if is_unchanged && !alert_is_due {
            self.switch_everything_off().await;
            return Some(Next::Sleep { save_age_s });
        }
        self.only_looks = false;
        self.save_epoch().await;
        None
    }

    /// Gives the alerts and the news of the sleep some time to reach the relay, switches everything
    /// off and saves. Takes no command meanwhile. If the battery recovers, the main loop goes on.
    ///
    /// After a look at the battery, only an alert that the relay does not have yet brings an attempt
    /// to connect, and only one.
    pub(super) async fn sleep_when_settled(&mut self) -> Next {
        let mut may_connect = self.settings.slept_s.is_some() && !self.link.is_up();
        let mut until_ms = self.car.now_ms().saturating_add(ALERT_SETTLE_MAX_MS);
        let mut told_ms = None;
        let mut not_before_ms = 0;
        let mut relay_knows = false;
        loop {
            self.car.tick().await;
            self.store_tick_alerts().await;
            self.watch_battery().await;
            if self.battery.tier() != BatteryTier::SelfHibernating {
                B::print(format_args!(
                    "battery: charging or recovered; not going to sleep"
                ));
                return Next::Again;
            }
            self.journal.flush(&self.car, &mut self.saves).await;
            if may_connect && !self.journal.alerts_settled() {
                may_connect = false;
                self.connect().await;
                until_ms = self.car.now_ms().saturating_add(ALERT_SETTLE_MAX_MS);
            }
            let now_ms = self.car.now_ms();
            // The owner starts the engine. A sense wire that is always high holds nothing up.
            if self.car.state.snap.start_sense {
                not_before_ms = now_ms + AFTER_CRANK_MS;
            }
            let relay_is_done = self.journal.alerts_settled() && relay_knows || !self.link.is_up();
            let settled = relay_is_done && now_ms >= not_before_ms;
            let may_sleep = settled || now_ms >= until_ms;
            // An accepted fob press is never cut short.
            if may_sleep && self.battery.has_level() && !self.car.state.supervisor.fob_busy() {
                break;
            }
            if !relay_knows && told_ms.is_none_or(|at_ms| now_ms >= at_ms + TELL_AGAIN_MS) {
                told_ms = Some(now_ms);
                self.tell_of_sleep().await;
            }
            self.send_from_log().await;
            match self.link.receive(&mut self.car).await {
                // The answer to the keepalive that went with the news.
                Some(Packet::TimeSync { unix_s }) => {
                    self.set_wall(unix_s, ClockSource::Relay);
                    relay_knows = true;
                }
                Some(packet) => {
                    let (car, saves) = (&self.car, &mut self.saves);
                    self.journal.on_ack(&packet, car, saves).await;
                }
                None => {}
            }
            self.car.idle().await;
        }
        self.switch_everything_off().await;
        // An unknown time is saved as 0, and not as the one of an earlier save.
        self.saves.edit(|state| state.last_unix_s = 0);
        let _ = self.save_everything("sleep").await;
        let save_age_s = self.save_age_s();
        Next::Sleep { save_age_s }
    }

    /// The time since the last save that worked, before this boot or in it.
    fn save_age_s(&self) -> u32 {
        let since = |ms| (self.car.now_ms().saturating_sub(ms) + 500) / 1_000;
        match self.saves.saved_ms() {
            Some(saved_ms) => since(saved_ms) as u32,
            None => {
                let slept_s = self.settings.slept_s.unwrap_or(SLEPT_UNKNOWN);
                slept_s.saturating_add(since(self.boot_ms) as u32)
            }
        }
    }

    /// Tells the relay that the car hibernates from now on, and asks for an answer. The app then
    /// offers no start. It goes out above the data cap too: it is one packet before a long silence.
    async fn tell_of_sleep(&mut self) {
        if !self.link.is_up() {
            return;
        }
        let snapshot = self.snapshot();
        let news = self.live_status.now(self.car.now_ms(), snapshot);
        let _ = self.link.send(&mut self.car, &news).await;
        let (vbat_mv, state) = (snapshot.vbat_mv, snapshot.vehicle_state.code());
        let _ = self
            .link
            .send_keepalive(&mut self.car, vbat_mv, state)
            .await;
    }

    async fn switch_everything_off(&mut self) {
        self.link.shut_down(&mut self.car).await;
        self.car.shut_down().await;
    }

    /// Restarts the module for an update, after a rollback and at the end of the reduced mode,
    /// once the car is parked, nothing is on and nothing would be lost. The modem stops first. The
    /// ticks go on meanwhile, so a key turn, for one, still calls the restart off.
    pub(super) async fn restart_when_ready(&mut self) -> Next {
        let now_ms = self.car.now_ms();
        let supervisor = &self.car.state.supervisor;
        let reduced_is_over =
            supervisor.reduced && now_ms.saturating_sub(self.boot_ms) >= REDUCED_MODE_MS;
        let why = match self.updates.ota.state() {
            OtaState::Staged { .. } => "update staged",
            OtaState::RolledBack => "rollback",
            OtaState::Idle if reduced_is_over => "end of the reduced mode",
            OtaState::Idle | OtaState::Receiving { .. } => {
                self.restart_gate.clear();
                return Next::Again;
            }
        };
        if !self.may_restart() {
            return Next::Again;
        }
        self.link.before_restart(&mut self.car).await;
        if !self.may_restart() {
            B::print(format_args!("restart: called off, the car is in use"));
            self.link.restart_called_off();
            return Next::Again;
        }
        if self.save_everything("restart").await.is_err() {
            B::print(format_args!(
                "restart: state save failed; restarting anyway"
            ));
        }
        Next::Restart(why)
    }

    /// Whether a restart that is wanted may come now.
    fn may_restart(&mut self) -> bool {
        let now_ms = self.car.now_ms();
        let settled = self.journal.alerts_settled();
        let alerts_done = self.restart_gate.alerts_done(now_ms, settled);
        let state = &self.car.state;
        self.is_parked()
            && !self.car.outputs_busy()
            && state.supervisor.update_allowed(now_ms, &state.engine)
            // Until then the trip is only in RAM.
            && !state.drive.trip.is_awaiting_fix()
            && alerts_done
            && self.updates.bluetooth_done(now_ms)
    }

    /// The last save before a "sleep" or a "restart" (`what`). It begins with what the ticks have
    /// found during the last wait. Returns how the state went.
    async fn save_everything(&mut self, what: &str) -> Result<(), HalError> {
        self.save_changes().await;
        let (car, saves) = (&mut self.car, &mut self.saves);
        self.journal.save_all(car, saves, what).await;
        saves.save_all(car, &mut self.link.budget, what).await
    }
}
