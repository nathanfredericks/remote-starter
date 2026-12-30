//! Where the car is parked.

use rstart_proto::{LogBody, LogEvent};

use super::{Board, Controller};
use crate::hal::GnssFix;
use crate::{ClockSource, PersistedFix};

impl<B: Board> Controller<B> {
    /// Asks the modem where the car is, once after every drive.
    pub(super) async fn take_fix(&mut self) {
        if !self.may_leave_relay() {
            return;
        }
        let (now_ms, state) = (self.car.now_ms(), &mut self.car.state);
        let ignition = state.supervisor.state();
        // After a `true` the fix must follow: the trip waits for it.
        let due = state
            .drive
            .should_acquire_fix(now_ms, ignition, state.can.speed_kmh);
        if !due {
            return;
        }
        let timeout_ms = self.settings.gnss_timeout_ms;
        let fix = self.link.take_fix(&mut self.car, timeout_ms).await;
        self.journal.on_link_down();
        if fix.is_none() {
            let fault = LogBody::Event(LogEvent::GnssFault);
            self.journal.record(fault, &self.car, &mut self.saves).await;
        }
        if let Some(utc_unix_s) = fix.and_then(|fix| fix.utc_unix_s) {
            self.set_wall(utc_unix_s, ClockSource::Gnss);
        }
        self.keep_fix(fix).await;
        // Before the network, which can take minutes.
        self.save_changes().await;
    }

    /// The relay cannot reach the car while the modem looks for satellites.
    fn may_leave_relay(&self) -> bool {
        // Not without a session: the finished trip waits only 5 minutes for the fix.
        let alert_goes_first = self.link.is_up() && self.journal.alert_holds_link();
        !self.car.outputs_busy()
            && !self.car.state.supervisor.reduced
            && !alert_goes_first
            && !self.link.hold.active(self.car.now_ms())
            && !self.battery_forbids_search()
            // The image has only 120 s to hear from the relay.
            && !self.updates.ota.awaiting_boot_confirm()
    }

    /// The module comes from a deep sleep, and its battery still locks starts out.
    fn battery_forbids_search(&self) -> bool {
        self.settings.slept_s.is_some() && self.battery.start_locked_out()
    }

    /// This park still needs its place, or a finished trip waits for it.
    pub(super) fn search_is_due(&self) -> bool {
        let state = &self.car.state;
        let is_wanted = state.drive.gps.wants_fix(state.supervisor.state());
        state.drive.trip.is_awaiting_fix() || (is_wanted && !self.battery_forbids_search())
    }

    /// Ends the trip at `fix`, and keeps it as the place where the car is parked.
    async fn keep_fix(&mut self, fix: Option<GnssFix>) {
        // The owner may have driven off meanwhile. A place on the road is never kept.
        let can = &self.car.state.can;
        let still_parked = self.is_parked() && can.rpm == 0 && can.speed_kmh == 0;
        let fix = fix.filter(|_| still_parked);
        let (now_ms, drive) = (self.car.now_ms(), &mut self.car.state.drive);
        if let Some(trip) = drive.on_fix_result(now_ms, fix) {
            self.car.queue_trip(trip);
        }
        if fix.is_none() {
            return;
        }
        let state = &self.car.state;
        if let Some(parked) = state.drive.trip.last_parked_fix() {
            let (car, saves) = (&self.car, &mut self.saves);
            self.journal.record(LogBody::Fix(parked), car, saves).await;
        }
        if let Some(parked) = state.drive.gps.last_fix() {
            let unix_s = state.wall.unix_s(parked.timestamp_ms).unwrap_or(0);
            self.saves.edit(|saved| {
                saved.last_parked_fix = Some(PersistedFix {
                    lat_e7: parked.lat_e7,
                    lon_e7: parked.lon_e7,
                    acc_m: parked.acc_m,
                    unix_s,
                    stale: parked.stale,
                });
            });
        }
    }
}
