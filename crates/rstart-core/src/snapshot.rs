//! The state of the car as the relay gets it, and when the offline log keeps a copy.

use rstart_proto::{
    LocationReport, TelemetrySnapshot, ValidityFlags, ValidityFlags2, UNKNOWN_CABIN_C_X10,
    UNKNOWN_COOLANT_C, UNKNOWN_FUEL_PCT_X2, UNKNOWN_ODOMETER_KM, UNKNOWN_RANGE_KM,
};

use crate::can::VehicleCanState;
use crate::ignition::IgnitionSupervisor;
use crate::ntc::CabinSensor;
use crate::power_gps::{BatteryGuardian, ParkedGpsManager};

/// A parked telemetry record is logged at least this often (ms), even if nothing changed.
const RECORD_MAX_GAP_MS: u64 = 15 * 60_000;

/// Builds a [`TelemetrySnapshot`] from the current controller states.
pub fn build_snapshot(
    now_ms: u64,
    vbat_mv: u16,
    supervisor: &IgnitionSupervisor,
    can_state: &VehicleCanState,
    gps: &ParkedGpsManager,
    battery: &BatteryGuardian,
    cabin: &CabinSensor,
) -> TelemetrySnapshot {
    let mut flags = ValidityFlags::RANGE_ESTIMATED;
    if can_state.fuel_pct_x2.is_some() {
        flags |= ValidityFlags::FUEL_VALID;
    }
    if can_state.doors_valid {
        flags |= ValidityFlags::DOORS_VALID;
    }
    if battery.is_low() {
        flags |= ValidityFlags::LOW_BATT_WARN;
    }
    if battery.start_locked_out() {
        flags |= ValidityFlags::START_LOCKOUT;
    }
    let mut flags2 = 0u8;
    if supervisor.latched_fault().is_some() {
        flags2 |= ValidityFlags2::FAULT_LATCHED;
    }
    if can_state.lock_is_live() {
        flags2 |= ValidityFlags2::LOCK_LIVE;
    }
    if can_state.lock_is_from_press() {
        flags2 |= ValidityFlags2::LOCK_FROM_PRESS;
    }
    if cabin.reading().is_some() {
        flags2 |= ValidityFlags2::CABIN_VALID;
    }
    TelemetrySnapshot {
        vbat_mv,
        fuel_pct_x2: can_state.fuel_pct_x2.unwrap_or(UNKNOWN_FUEL_PCT_X2),
        fuel_age_min: can_state.fuel_age_min(now_ms),
        doors_ajar_mask: can_state.doors_ajar_mask,
        lock_state: can_state.lock_state,
        vehicle_state: battery.overlay_vehicle_state(supervisor.vehicle_state(now_ms)),
        location: gps.location_report(now_ms, supervisor.state(), can_state.speed_kmh),
        flags,
        range_km: can_state.range_km().unwrap_or(UNKNOWN_RANGE_KM),
        odometer_km: can_state.odometer_km.unwrap_or(UNKNOWN_ODOMETER_KM),
        coolant_c: can_state.coolant_c.unwrap_or(UNKNOWN_COOLANT_C),
        cabin_c_x10: cabin.reading().unwrap_or(UNKNOWN_CABIN_C_X10),
        flags2,
    }
}

/// Decides when a telemetry record goes to the offline log.
#[derive(Default)]
pub struct TelemetryCadence {
    checked_ms: Option<u64>,
    /// The last record, and when it was logged.
    logged: Option<(u64, TelemetrySnapshot)>,
}

impl TelemetryCadence {
    /// The record to log now, if any. Looks at the state of the car every `interval_ms`: a
    /// record is due when it changed materially, and parked at least every 15 minutes.
    pub fn next(
        &mut self,
        now_ms: u64,
        interval_ms: u64,
        parked: bool,
        snapshot: impl FnOnce() -> TelemetrySnapshot,
    ) -> Option<TelemetrySnapshot> {
        let since = |at_ms| now_ms.saturating_sub(at_ms);
        if self.checked_ms.is_some_and(|at| since(at) < interval_ms) {
            return None;
        }
        self.checked_ms = Some(now_ms);
        let new = snapshot();
        let due = self.logged.as_ref().is_none_or(|(at, old)| {
            changed(old, &new) || (parked && since(*at) >= RECORD_MAX_GAP_MS)
        });
        if !due {
            return None;
        }
        self.logged = Some((now_ms, new));
        Some(new)
    }
}

/// `true` when `new` differs from the last logged snapshot `old` enough to log a record:
/// vehicle state, doors, lock, flags, location, or a real move in fuel (2 %), battery
/// (0.3 V) or cabin temperature (3 °C). Ages, odometer, coolant and range do not count.
fn changed(old: &TelemetrySnapshot, new: &TelemetrySnapshot) -> bool {
    let loc = |l: &LocationReport| match *l {
        LocationReport::ParkedFix { lat_e7, lon_e7, .. } => (1u8, lat_e7, lon_e7),
        LocationReport::StaleGarageFix { lat_e7, lon_e7, .. } => (2, lat_e7, lon_e7),
        LocationReport::MovingHidden => (3, 0, 0),
        _ => (0, 0, 0),
    };
    core::mem::discriminant(&old.vehicle_state) != core::mem::discriminant(&new.vehicle_state)
        || old.doors_ajar_mask != new.doors_ajar_mask
        || old.lock_state != new.lock_state
        || old.flags != new.flags
        || old.flags2 != new.flags2
        || loc(&old.location) != loc(&new.location)
        || old.fuel_pct_x2.abs_diff(new.fuel_pct_x2) >= 4
        || old.vbat_mv.abs_diff(new.vbat_mv) >= 300
        || old.cabin_c_x10.abs_diff(new.cabin_c_x10) >= 30
}

#[cfg(test)]
mod tests {
    use rstart_proto::{DoorMask, FaultCode, LockState, VehicleState};

    use super::*;
    use crate::hal::{CanBusId, CanFrame};
    use crate::power_gps::StoredFix;

    const NOW: u64 = 1 << 40;
    const MIN: u64 = 60_000;

    /// The central locking reports an unlocked car.
    const UNLOCKED: CanFrame = CanFrame {
        id: 0x385,
        dlc: 8,
        data: [0x7E, 0x38, 0, 0, 0, 0, 0, 0],
    };

    /// What [`build_snapshot`] takes, as after a start with nothing in flash.
    struct Module {
        supervisor: IgnitionSupervisor,
        can: VehicleCanState,
        gps: ParkedGpsManager,
        battery: BatteryGuardian,
        cabin: CabinSensor,
    }

    impl Module {
        fn new() -> Self {
            Self {
                supervisor: IgnitionSupervisor::new(),
                can: VehicleCanState::new(),
                gps: ParkedGpsManager::new(None),
                battery: BatteryGuardian::new(false),
                cabin: CabinSensor::new(),
            }
        }

        fn snapshot(&self) -> TelemetrySnapshot {
            build_snapshot(
                NOW,
                12_600,
                &self.supervisor,
                &self.can,
                &self.gps,
                &self.battery,
                &self.cabin,
            )
        }
    }

    #[test]
    fn what_the_car_has_not_told_yet_is_unknown() {
        assert_eq!(
            Module::new().snapshot(),
            TelemetrySnapshot {
                vbat_mv: 12_600,
                fuel_pct_x2: UNKNOWN_FUEL_PCT_X2,
                fuel_age_min: u16::MAX,
                flags: ValidityFlags::RANGE_ESTIMATED,
                // Unknown lock, place, range, odometer, coolant and cabin.
                ..TelemetrySnapshot::default()
            }
        );
    }

    #[test]
    fn what_the_car_told_is_in_the_snapshot_and_marked_valid() {
        let mut m = Module::new();
        m.can.restore_cached_fuel(100, Some(NOW - 7 * MIN));
        m.can.restore_odometer_and_econ(Some(61_234), 80);
        m.can.coolant_c = Some(88);
        m.can.on_frame(CanBusId::Ms, UNLOCKED, NOW);
        m.can.doors_ajar_mask = DoorMask::DRIVER;
        m.gps = ParkedGpsManager::new(Some(StoredFix {
            lat_e7: 1,
            lon_e7: 2,
            acc_m: 3,
            timestamp_ms: NOW - 5 * MIN,
            stale: false,
        }));
        m.cabin.request_read();
        for now_ms in [0, 60_000] {
            m.cabin.poll(now_ms, false);
        }
        m.cabin.on_result(60_000, Some(-15));

        let s = m.snapshot();
        assert_eq!((s.fuel_pct_x2, s.fuel_age_min), (100, 7));
        assert_eq!(Some(s.range_km), m.can.range_km());
        assert_eq!(
            (s.odometer_km, s.coolant_c, s.cabin_c_x10),
            (61_234, 88, -15)
        );
        assert_eq!(
            (s.doors_ajar_mask, s.lock_state),
            (DoorMask::DRIVER, LockState::Unlocked)
        );
        assert_eq!(
            s.location,
            LocationReport::ParkedFix {
                lat_e7: 1,
                lon_e7: 2,
                acc_m: 3,
                age_min: 5
            }
        );
        assert_eq!(
            s.flags,
            ValidityFlags::RANGE_ESTIMATED | ValidityFlags::FUEL_VALID | ValidityFlags::DOORS_VALID
        );
        assert_eq!(
            s.flags2,
            ValidityFlags2::CABIN_VALID | ValidityFlags2::LOCK_LIVE
        );
    }

    #[test]
    fn a_locked_out_start_and_a_latched_fault_show() {
        let mut m = Module::new();
        m.battery = BatteryGuardian::new(true);
        m.supervisor
            .restore_latched_fault(Some(FaultCode::StartSenseFault));
        let s = m.snapshot();
        assert_eq!(
            s.flags,
            ValidityFlags::RANGE_ESTIMATED
                | ValidityFlags::LOW_BATT_WARN
                | ValidityFlags::START_LOCKOUT
        );
        assert_eq!(s.flags2, ValidityFlags2::FAULT_LATCHED);
        assert_eq!(s.vehicle_state, VehicleState::LowBatteryLockout);
    }

    #[test]
    fn a_low_battery_shows_once_the_owner_was_told() {
        let mut m = Module::new();
        let mut now_ms = NOW;
        while m.battery.update(now_ms, 12_050, false, 0).is_none() {
            assert_eq!(m.snapshot().flags, ValidityFlags::RANGE_ESTIMATED);
            now_ms += MIN;
            assert!(now_ms < NOW + 24 * 60 * MIN, "no warning in a day");
        }
        assert_eq!(
            m.snapshot().flags,
            ValidityFlags::RANGE_ESTIMATED | ValidityFlags::LOW_BATT_WARN
        );
    }

    #[test]
    fn the_state_bytes_of_a_keepalive_are_fixed() {
        let states = [
            VehicleState::Parked,
            VehicleState::Cranking { attempt: 1 },
            VehicleState::RemoteRunning { remaining_s: 600 },
            VehicleState::DrivingHidden,
            VehicleState::FaultCooldown { remaining_s: 60 },
            VehicleState::LowBatteryLockout,
            VehicleState::Hibernating,
        ];
        assert_eq!(states.map(VehicleState::code), [0, 1, 2, 3, 4, 5, 6]);
    }

    /// A cadence that has just logged `s`, and is asked every minute.
    struct Log {
        cadence: TelemetryCadence,
        now_ms: u64,
        parked: bool,
    }

    impl Log {
        fn after(s: TelemetrySnapshot) -> Self {
            let mut log = Self {
                cadence: TelemetryCadence::default(),
                now_ms: NOW,
                parked: true,
            };
            assert!(log.logs_a_minute_later(s), "the first one is always logged");
            log
        }

        fn logs_a_minute_later(&mut self, s: TelemetrySnapshot) -> bool {
            self.now_ms += MIN;
            let logged = self.cadence.next(self.now_ms, MIN, self.parked, || s);
            assert!(logged.is_none_or(|l| l == s));
            logged.is_some()
        }
    }

    #[test]
    fn a_change_is_noticed_at_the_next_look_and_logged_once() {
        let old = TelemetrySnapshot::default();
        let new = TelemetrySnapshot {
            doors_ajar_mask: DoorMask::DRIVER,
            ..old
        };
        let mut log = Log::after(old);
        let too_early = log.cadence.next(log.now_ms + MIN - 1, MIN, true, || new);
        assert_eq!(too_early, None);
        assert!(log.logs_a_minute_later(new));
        assert!(!log.logs_a_minute_later(new));
    }

    #[test]
    fn an_unchanged_car_is_logged_every_15_minutes_while_parked_and_not_in_a_drive() {
        let s = TelemetrySnapshot::default();
        let mut log = Log::after(s);
        for _ in 0..2 {
            for minute in 1..=15 {
                assert_eq!(log.logs_a_minute_later(s), minute == 15, "minute {minute}");
            }
        }
        log.parked = false;
        for _ in 0..60 {
            assert!(!log.logs_a_minute_later(s));
        }
    }

    #[test]
    fn only_a_real_change_counts() {
        let parked_at = |lat_e7, age_min| LocationReport::ParkedFix {
            lat_e7,
            lon_e7: 2,
            acc_m: 3,
            age_min,
        };
        let old = TelemetrySnapshot {
            vbat_mv: 12_600,
            fuel_pct_x2: 100,
            cabin_c_x10: 200,
            vehicle_state: VehicleState::RemoteRunning { remaining_s: 600 },
            location: parked_at(1, 4),
            ..TelemetrySnapshot::default()
        };
        let logs = |change: &dyn Fn(&mut TelemetrySnapshot)| {
            let mut new = old;
            change(&mut new);
            Log::after(old).logs_a_minute_later(new)
        };

        assert!(!logs(&|s| s.vbat_mv = 12_899));
        assert!(!logs(&|s| s.fuel_pct_x2 = 97));
        assert!(!logs(&|s| s.cabin_c_x10 = 229));
        assert!(!logs(&|s| s.location = parked_at(1, 5)));
        assert!(!logs(
            &|s| s.vehicle_state = VehicleState::RemoteRunning { remaining_s: 540 }
        ));
        assert!(!logs(&|s| {
            s.fuel_age_min = 9;
            s.odometer_km = 9;
            s.coolant_c = 9;
            s.range_km = 9;
        }));

        assert!(logs(&|s| s.vbat_mv = 12_300));
        assert!(logs(&|s| s.fuel_pct_x2 = 96));
        assert!(logs(&|s| s.cabin_c_x10 = 230));
        assert!(logs(&|s| s.location = parked_at(2, 4)));
        assert!(logs(&|s| s.location = LocationReport::MovingHidden));
        assert!(logs(&|s| s.vehicle_state = VehicleState::Parked));
        assert!(logs(&|s| s.lock_state = LockState::Locked));
        assert!(logs(&|s| s.doors_ajar_mask = DoorMask::DRIVER));
        assert!(logs(&|s| s.flags = ValidityFlags::START_LOCKOUT));
        assert!(logs(&|s| s.flags2 = ValidityFlags2::FAULT_LATCHED));
    }
}
