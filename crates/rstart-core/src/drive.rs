//! Follows key drives: the `Parked` and fill-up alerts, the trip record, and the place the car
//! is parked. It only touches RAM, so it runs on every safety tick and sees a drive in full
//! while the main loop waits for the modem.

use rstart_proto::{AlertEvent, TripRecord};

use crate::can::VehicleCanState;
use crate::config::CanProfileConfig;
use crate::hal::GnssFix;
use crate::ignition::IgnitionState;
use crate::power_gps::{ParkedGpsManager, StoredFix};
use crate::storage::PersistentState;
use crate::trip::{
    drive_fix_since, gps_fix_from_stored, ParkDetector, ParkInputs, RefuelDetector, TripInputs,
    TripTracker,
};

/// A key drive is recognised well within this time after a boot in a running car.
const DRIVE_SEEN_AFTER_BOOT_MS: u64 = 15_000;

/// The parked place, the trip in progress and the detectors that go with them.
pub struct DriveMonitor {
    pub gps: ParkedGpsManager,
    pub trip: TripTracker,
    pub refuel: RefuelDetector,
    park: ParkDetector,
    /// When the place restored at boot was taken (Unix seconds), until the clock is known.
    restored_fix_unix_s: Option<u32>,
    /// The newest key drive, and whether it is still going on.
    drive_start_ms: u64,
    driving: bool,
}

/// What one [`DriveMonitor::update`] found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DriveEvents {
    /// `AlertEvent::Parked`.
    pub parked: Option<AlertEvent>,
    /// `AlertEvent::RefuelDetected`.
    pub refuel: Option<AlertEvent>,
    /// A finished trip.
    pub trip: Option<TripRecord>,
}

impl DriveMonitor {
    /// Continues from `saved`, the state of the last boot.
    pub fn new(can: CanProfileConfig, saved: &PersistentState, now_ms: u64) -> Self {
        let parked_fix = saved.last_parked_fix.map(|f| StoredFix {
            lat_e7: f.lat_e7,
            lon_e7: f.lon_e7,
            acc_m: f.acc_m,
            // Unknown: reads as very old against the boot base.
            timestamp_ms: 0,
            stale: f.stale,
        });
        let mut trip = TripTracker::new(can, saved.next_trip_id);
        // The next trip does not start at a place the car may have left.
        let trip_start = parked_fix.filter(|f| !f.stale);
        trip.set_last_parked_fix(trip_start.map(|f| gps_fix_from_stored(f, now_ms)));
        let mut monitor = Self {
            gps: ParkedGpsManager::new(parked_fix),
            trip,
            refuel: RefuelDetector::new(can.refuel_threshold_pct_x2, saved.prev_end_fuel_pct_x2),
            park: ParkDetector::new(can.drove_speed_threshold_kmh),
            restored_fix_unix_s: saved.last_parked_fix.map(|f| f.unix_s).filter(|&s| s != 0),
            drive_start_ms: 0,
            driving: false,
        };
        if !monitor.gps.place_known() {
            monitor
                .trip
                .expect_drive_under_way(now_ms.saturating_add(DRIVE_SEEN_AFTER_BOOT_MS));
        }
        monitor
    }

    /// Gives the place restored at boot its real age. Call with the first known wall time.
    fn date_restored_fix(&mut self, now_ms: u64, wall_unix: u32) {
        let Some(fix_unix_s) = self.restored_fix_unix_s.take() else {
            return;
        };
        let age_s = wall_unix.saturating_sub(fix_unix_s);
        let fix_ms = now_ms.saturating_sub(u64::from(age_s) * 1_000);
        if self.gps.date_restored_fix(fix_ms) {
            self.trip.set_restored_fix_age(age_s);
        }
    }

    /// Call on every tick, after the ignition supervisor. `wall_unix` is 0 while unknown.
    pub fn update(
        &mut self,
        now_ms: u64,
        state: IgnitionState,
        can: &VehicleCanState,
        wall_unix: u32,
    ) -> DriveEvents {
        let driving = state.is_driving_key();
        if driving && !self.driving {
            self.drive_start_ms = now_ms;
        }
        self.driving = driving;
        if wall_unix != 0 {
            self.date_restored_fix(now_ms, wall_unix);
        }

        self.gps.note_state(now_ms, state, can.speed_kmh);
        let parked = self.park.update(&ParkInputs {
            driving_key: driving,
            speed_kmh: can.speed_kmh,
            gear_is_park: can.gear_is_park(),
            fuel_pct_x2: can.fuel_pct_x2,
            odometer_km: can.odometer_km,
            last_fix: drive_fix_since(self.gps.last_fix(), self.drive_start_ms, now_ms),
        });
        let trip = self.trip.update(
            now_ms,
            &TripInputs {
                driving,
                speed_kmh: can.speed_kmh,
                fuel: can.fuel_raw_pct_x2.map(|v| (v, can.fuel_updated_ms)),
                odometer: can.odometer,
                speed_updated_ms: can.speed_updated_ms,
                maf: can.maf_x100.map(|v| (v, can.maf_updated_ms)),
                l_per_100km_x10: can.l_per_100km_x10,
                wall_unix,
            },
        );
        let refuel = trip
            .start_avg_fuel_x2
            .and_then(|avg| self.refuel.check_start(avg, self.trip.start_fix()));
        if !self.trip.is_driving() {
            self.refuel.on_trip_end(self.trip.last_end_avg_fuel_x2());
        }
        DriveEvents {
            parked,
            refuel,
            trip: trip.record,
        }
    }

    /// Whether to take the GNSS fix of this park now. After `true` the caller must take it and
    /// report the outcome with [`Self::on_fix_result`]: the finished trip waits for it.
    pub fn should_acquire_fix(
        &mut self,
        now_ms: u64,
        state: IgnitionState,
        speed_kmh: u16,
    ) -> bool {
        let due = self.gps.should_acquire_fix(now_ms, state, speed_kmh);
        if due {
            self.trip.expect_end_fix();
        }
        due
    }

    /// The outcome of the GNSS window (`None` = no fix). Returns the trip it finishes, if any.
    pub fn on_fix_result(&mut self, now_ms: u64, fix: Option<GnssFix>) -> Option<TripRecord> {
        // Without coverage this is the first known time, and the last chance for the trip.
        if let Some(utc) = fix.and_then(|f| f.utc_unix_s) {
            self.date_restored_fix(now_ms, utc);
        }
        self.gps.on_fix_result(now_ms, fix);
        let parked_fix = fix.and(self.gps.last_fix());
        self.trip
            .on_end_fix(parked_fix.map(|f| gps_fix_from_stored(f, now_ms)))
    }

    /// Copies what the next boot continues from into `saved`; `true` if that changed it.
    pub fn store_into(&self, saved: &mut PersistentState) -> bool {
        let before = *saved;
        saved.next_trip_id = self.trip.next_trip_id();
        saved.prev_end_fuel_pct_x2 = self.refuel.prev_end_x2();
        // Without the mark an old place would pass for the one where the car stands now.
        if let Some(fix) = &mut saved.last_parked_fix {
            fix.stale = !self.gps.place_known();
        }
        *saved != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::PersistedFix;
    use rstart_proto::{DistanceQuality, LocationReport};

    const DRIVING: IgnitionState = IgnitionState::DrivingKey { off_since_ms: None };
    const PARKED: IgnitionState = IgnitionState::Parked;
    const FIX: GnssFix = GnssFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        acc_m: 5,
        utc_unix_s: None,
    };

    fn monitor(saved: &PersistentState) -> DriveMonitor {
        DriveMonitor::new(CanProfileConfig::default_config(), saved, 0)
    }

    /// The state of a car that was parked at [`FIX`] at `unix_s`.
    fn parked_since(unix_s: u32) -> PersistentState {
        PersistentState {
            last_parked_fix: Some(PersistedFix {
                lat_e7: FIX.lat_e7,
                lon_e7: FIX.lon_e7,
                acc_m: FIX.acc_m,
                unix_s,
                stale: false,
            }),
            ..PersistentState::default()
        }
    }

    /// Ticks every 100 ms from `from_s` until just before `to_s`; returns the last trip.
    fn run(
        m: &mut DriveMonitor,
        can: &VehicleCanState,
        state: IgnitionState,
        from_s: u64,
        to_s: u64,
    ) -> Option<TripRecord> {
        let ticks = (from_s * 1_000..to_s * 1_000).step_by(100);
        ticks
            .filter_map(|now| m.update(now, state, can, 0).trip)
            .last()
    }

    #[test]
    fn a_reset_during_the_drive_after_a_fill_up_does_not_report_it_again() {
        let mut saved = PersistentState {
            prev_end_fuel_pct_x2: Some(40),
            ..PersistentState::default()
        };
        let fill_ups = |m: &mut DriveMonitor| {
            let mut can = VehicleCanState::new();
            let ticks = (0..40_000).step_by(100);
            ticks
                .filter_map(|now| {
                    can.fuel_raw_pct_x2 = Some(160);
                    can.fuel_updated_ms = now;
                    m.update(now, DRIVING, &can, 0).refuel
                })
                .count()
        };
        let mut m = monitor(&saved);
        assert_eq!(fill_ups(&mut m), 1);
        assert!(m.store_into(&mut saved));
        assert!(!m.store_into(&mut saved));
        assert_eq!(fill_ups(&mut monitor(&saved)), 0);
    }

    #[test]
    fn after_a_reset_the_place_the_car_left_is_still_marked_as_out_of_date() {
        let mut saved = parked_since(0);
        let mut can = VehicleCanState::new();
        let mut m = monitor(&saved);
        run(&mut m, &can, PARKED, 0, 100);
        assert!(!m.store_into(&mut saved));
        can.speed_kmh = 40;
        run(&mut m, &can, DRIVING, 100, 200);
        assert!(m.store_into(&mut saved));

        can.speed_kmh = 0;
        let mut m = monitor(&saved);
        run(&mut m, &can, PARKED, 0, 16);
        assert!(matches!(
            m.gps.location_report(16_000, PARKED, 0),
            LocationReport::StaleGarageFix { lat_e7, .. } if lat_e7 == FIX.lat_e7
        ));
        assert_eq!(
            m.trip.last_parked_fix(),
            None,
            "the next trip does not start there"
        );
        // The place is looked for again, and the fix clears the mark.
        assert!(m.should_acquire_fix(16_000, PARKED, 0));
        m.on_fix_result(17_000, Some(FIX));
        assert!(m.store_into(&mut saved));
        assert_eq!(saved.last_parked_fix, parked_since(0).last_parked_fix);
    }

    #[test]
    fn a_place_that_a_window_without_a_fix_left_in_doubt_stays_so_after_a_reset() {
        let mut saved = parked_since(0);
        let mut m = monitor(&saved);
        m.on_fix_result(20_000, None);
        assert!(m.store_into(&mut saved));
        assert!(matches!(
            monitor(&saved).gps.location_report(0, PARKED, 0),
            LocationReport::StaleGarageFix { .. }
        ));
    }

    /// The time base of the firmware, and the wall time at that moment.
    const BOOT_MS: u64 = 1 << 40;
    const BOOT_UNIX: u32 = 1_800_000_000;

    /// A module that starts, without a clock, in a car parked two hours ago.
    fn boot_after_two_hours() -> DriveMonitor {
        let saved = parked_since(BOOT_UNIX - 7_200);
        DriveMonitor::new(CanProfileConfig::default_config(), &saved, BOOT_MS)
    }

    fn reported_age_min(m: &DriveMonitor, now_ms: u64) -> Option<u32> {
        match m.gps.location_report(now_ms, PARKED, 0) {
            LocationReport::ParkedFix { age_min, .. }
            | LocationReport::StaleGarageFix { age_min, .. } => Some(age_min),
            _ => None,
        }
    }

    #[test]
    fn a_restored_place_gets_its_age_once_the_clock_is_known() {
        let mut m = boot_after_two_hours();
        let now = BOOT_MS + 60_000;
        m.update(now, PARKED, &VehicleCanState::new(), BOOT_UNIX + 60);
        assert_eq!(reported_age_min(&m, now), Some(121));
        assert_eq!(m.trip.last_parked_fix().map(|f| f.age_s), Some(7_260));
    }

    #[test]
    fn a_new_place_is_not_dated_like_the_restored_one() {
        let mut m = boot_after_two_hours();
        let now = BOOT_MS + 60_000;
        m.on_fix_result(now, Some(FIX));
        m.update(now, PARKED, &VehicleCanState::new(), BOOT_UNIX + 60);
        assert_eq!(reported_age_min(&m, now), Some(0));
    }

    #[test]
    fn a_place_left_before_the_clock_was_known_gets_its_age_too() {
        // When the time arrives: during the drive, after it, or with the GNSS fix that ends it.
        for clock_at_s in [60, 105, 120] {
            let mut can = VehicleCanState::new();
            let mut m = boot_after_two_hours();
            let mut tick = |m: &mut DriveMonitor, state, speed_kmh, at_s: u32| {
                can.speed_kmh = speed_kmh;
                let wall_unix = if at_s < clock_at_s {
                    0
                } else {
                    BOOT_UNIX + at_s
                };
                m.update(BOOT_MS + u64::from(at_s) * 1_000, state, &can, wall_unix);
            };
            tick(&mut m, PARKED, 0, 1);
            tick(&mut m, DRIVING, 40, 20);
            tick(&mut m, DRIVING, 40, 60);
            tick(&mut m, PARKED, 0, 100);
            tick(&mut m, PARKED, 0, 105);
            let now = BOOT_MS + 120_000;
            let fix = (clock_at_s == 120).then_some(GnssFix {
                utc_unix_s: Some(BOOT_UNIX + 120),
                ..FIX
            });
            let trip = m.on_fix_result(now, fix).unwrap();
            assert_eq!(
                trip.start_fix.map(|f| f.age_s),
                Some(7_200 + clock_at_s as u16)
            );
            let age_min = if fix.is_some() { 0 } else { 122 };
            assert_eq!(reported_age_min(&m, now), Some(age_min));
            // Without a fix the place it left does not become the start of the next trip.
            assert_eq!(m.trip.last_parked_fix().is_some(), fix.is_some());
        }
    }

    #[test]
    fn the_rest_of_a_drive_cut_by_a_reset_is_incomplete() {
        // No place is known, so the reset was during a drive.
        let quality_of_a_drive_from = |start_s: u64| {
            let mut can = VehicleCanState::new();
            let mut m = monitor(&PersistentState::default());
            run(&mut m, &can, PARKED, 0, start_s);
            can.speed_kmh = 40;
            for now in (start_s * 1_000..(start_s + 100) * 1_000).step_by(100) {
                can.speed_updated_ms = Some(now);
                m.update(now, DRIVING, &can, 0);
            }
            can.speed_kmh = 0;
            run(&mut m, &can, PARKED, start_s + 100, start_s + 101);
            let trip = m.on_fix_result((start_s + 101) * 1_000, None);
            trip.map(|t| t.distance_quality)
        };
        assert_eq!(
            quality_of_a_drive_from(60),
            Some(DistanceQuality::Estimated)
        );
        assert_eq!(
            quality_of_a_drive_from(5),
            Some(DistanceQuality::Incomplete)
        );
    }

    #[test]
    fn a_trip_waits_for_a_gnss_window_longer_than_its_own_limit() {
        let mut can = VehicleCanState::new();
        let mut m = monitor(&PersistentState::default());
        can.speed_kmh = 40;
        assert_eq!(run(&mut m, &can, DRIVING, 0, 100), None);
        can.speed_kmh = 0;
        assert_eq!(run(&mut m, &can, PARKED, 100, 150), None);
        assert!(m.should_acquire_fix(150_000, PARKED, 0));
        // The modem was off: it is switched on first, and the receiver starts cold.
        assert_eq!(run(&mut m, &can, PARKED, 150, 460), None);
        let trip = m.on_fix_result(460_000, Some(FIX)).unwrap();
        assert_eq!(
            (trip.duration_s, trip.end_fix.map(|f| f.lat_e7)),
            (100, Some(FIX.lat_e7))
        );
    }

    #[test]
    fn a_trip_waits_for_a_window_held_up_by_a_connection_attempt() {
        let mut can = VehicleCanState::new();
        let mut m = monitor(&PersistentState::default());
        can.speed_kmh = 40;
        assert_eq!(run(&mut m, &can, DRIVING, 0, 100), None);
        can.speed_kmh = 0;
        assert_eq!(run(&mut m, &can, PARKED, 100, 300), None);
        assert!(m.should_acquire_fix(300_000, PARKED, 0));
        let trip = m.on_fix_result(310_000, Some(FIX)).unwrap();
        assert_eq!(trip.end_fix.map(|f| f.lat_e7), Some(FIX.lat_e7));
    }

    #[test]
    fn a_trip_closes_without_a_fix_when_no_window_opens() {
        let can = VehicleCanState::new();
        let mut m = monitor(&PersistentState::default());
        assert_eq!(run(&mut m, &can, DRIVING, 0, 100), None);
        assert_eq!(run(&mut m, &can, PARKED, 100, 400), None);
        let trip = run(&mut m, &can, PARKED, 400, 401).unwrap();
        assert_eq!((trip.duration_s, trip.end_fix), (100, None));
    }
}
