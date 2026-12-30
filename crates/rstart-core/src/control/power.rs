//! What must be done and saved before the module sleeps or restarts.

use super::{Board, Controller, Next};
use crate::hal::HalError;
use crate::restarts::{ALERT_SETTLE_MAX_MS, REDUCED_MODE_MS};
use crate::{BatteryTier, OtaState};

impl<B: Board> Controller<B> {
    /// Gives the alerts some time to reach the relay, switches everything off and saves. Takes no
    /// command meanwhile. If the battery recovers, the main loop goes on.
    ///
    /// After a sleep it first looks at the battery, with the modem off. Only an alert that the relay
    /// does not have yet brings an attempt to connect, and only one.
    pub(super) async fn sleep_when_settled(&mut self) -> Next {
        let mut may_connect = !self.battery.has_level();
        let mut until_ms = self.car.now_ms().saturating_add(ALERT_SETTLE_MAX_MS);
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
            let settled = self.journal.alerts_settled() || !self.link.is_up();
            let may_sleep = settled || self.car.now_ms() >= until_ms;
            // An accepted fob press is never cut short.
            if may_sleep && self.battery.has_level() && !self.car.state.supervisor.fob_busy() {
                break;
            }
            self.send_from_log().await;
            if let Some(packet) = self.link.receive(&mut self.car).await {
                let (car, saves) = (&self.car, &mut self.saves);
                self.journal.on_ack(&packet, car, saves).await;
            }
            self.car.idle().await;
        }
        self.link.shut_down(&mut self.car).await;
        self.car.shut_down().await;
        // An unknown time is saved as 0, and not as the one of an earlier save.
        self.saves.edit(|state| state.last_unix_s = 0);
        let _ = self.save_everything("sleep").await;
        Next::Sleep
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
