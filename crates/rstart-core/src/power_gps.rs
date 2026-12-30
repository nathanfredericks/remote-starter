//! Battery protection tiers and the privacy-preserving, parked-only GNSS manager.

use rstart_proto::{AlertEvent, LocationReport, VehicleState};

use crate::config::{vbat_plausible, PowerGpsConfig};
use crate::hal::GnssFix;
use crate::ignition::IgnitionState;

/// Battery protection tier.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BatteryTier {
    /// Normal operation; remote start permitted.
    Normal,
    /// Battery voltage below critical threshold; remote start locked out.
    CriticalBatteryLockout,
    /// The controller spares what the car needs to start, in deep-sleep hibernation.
    SelfHibernating,
}

/// The battery at rest: engine off and not charging.
#[derive(Copy, Clone)]
struct Rest {
    since_ms: u64,
    /// Start and highest reading of the `vbat_low_confirm_ms` window in progress.
    window_ms: u64,
    window_max_mv: u16,
    /// Highest reading of the last full window: a crank or another short load does not show.
    /// 0 when no reading in it can be true.
    level_mv: Option<u16>,
    /// How many full reminder periods (`vbat_remind_every_ms`) are over.
    periods: u64,
    /// The coldest cabin reading in the period in progress (tenths of a degree C).
    coldest_c_x10: Option<i16>,
}

/// Evaluates settled battery voltage, reminds the owner to charge, and manages remote-start
/// lockout.
pub struct BatteryGuardian {
    start_locked_out: bool,
    hibernating: bool,
    /// When the owner was told that the module sleeps soon. Until then a start may charge the
    /// battery.
    last_notice_ms: Option<u64>,
    rest: Option<Rest>,
    /// The owner was told since the engine last ran and the last reminder period began.
    reminded: bool,
    config: PowerGpsConfig,
}

impl Default for BatteryGuardian {
    fn default() -> Self {
        Self::new(false)
    }
}

impl BatteryGuardian {
    /// Creates a new [`BatteryGuardian`] with default [`PowerGpsConfig`].
    pub const fn new(initial_lockout: bool) -> Self {
        Self::with_config(initial_lockout, PowerGpsConfig::default_config())
    }

    /// Creates a new [`BatteryGuardian`] with an explicit [`PowerGpsConfig`].
    pub const fn with_config(initial_lockout: bool, config: PowerGpsConfig) -> Self {
        Self {
            start_locked_out: initial_lockout,
            hibernating: false,
            last_notice_ms: None,
            rest: None,
            reminded: false,
            config,
        }
    }

    /// The battery of a module that wakes from hibernation to look at it. The first level says
    /// whether it sleeps on, and that brings no alert.
    pub const fn after_hibernation(initial_lockout: bool) -> Self {
        let mut battery = Self::new(initial_lockout);
        battery.hibernating = true;
        battery
    }

    /// Returns the current [`BatteryTier`].
    pub const fn tier(&self) -> BatteryTier {
        if self.hibernating {
            BatteryTier::SelfHibernating
        } else if self.start_locked_out {
            BatteryTier::CriticalBatteryLockout
        } else {
            BatteryTier::Normal
        }
    }

    /// Overlays the battery tier on the ignition-derived vehicle state: while the car is
    /// otherwise `Parked`, `SelfHibernating` reports `Hibernating` and a start lockout reports
    /// `LowBatteryLockout`. Any other ignition state is returned unchanged.
    pub const fn overlay_vehicle_state(&self, state: VehicleState) -> VehicleState {
        match state {
            VehicleState::Parked => {
                if self.hibernating {
                    VehicleState::Hibernating
                } else if self.start_locked_out {
                    VehicleState::LowBatteryLockout
                } else {
                    state
                }
            }
            other => other,
        }
    }

    /// Returns `true` if remote start is currently locked out due to low battery voltage.
    pub const fn start_locked_out(&self) -> bool {
        self.start_locked_out
    }

    /// Whether a start is refused now: hibernating, locked out, or the battery at rest reads below the lockout
    /// voltage, also with a broken sense wire. The lockout itself needs 30 min of rest, which
    /// every start attempt begins again.
    pub fn refuses_start(&self) -> bool {
        self.hibernating
            || self.start_locked_out
            || self
                .rest
                .and_then(|rest| rest.level_mv)
                .is_some_and(|mv| mv < self.config.vbat_critical_lockout_mv)
    }

    /// Whether the battery needs charging, as far as the owner was told.
    pub fn is_low(&self) -> bool {
        self.reminded || self.tier() != BatteryTier::Normal
    }

    /// The battery at rest has a level: it was watched for `vbat_low_confirm_ms`.
    pub fn has_level(&self) -> bool {
        self.rest.is_some_and(|rest| rest.level_mv.is_some())
    }

    /// Takes in the cabin temperature, which decides how much charge the battery needs.
    pub fn note_cabin(&mut self, c_x10: Option<i16>) {
        if let (Some(rest), Some(c_x10)) = (&mut self.rest, c_x10) {
            let coldest = rest.coldest_c_x10.unwrap_or(c_x10);
            rest.coldest_c_x10 = Some(coldest.min(c_x10));
        }
    }

    /// The battery's level after `vbat_settle_ms` of rest, as in [`Self::update`]. 0 when no
    /// reading can be true, `None` before that.
    pub fn rested_mv(&self) -> Option<u16> {
        let rest = self.rest?;
        let rested_ms = rest.window_ms.saturating_sub(rest.since_ms);
        rest.level_mv
            .filter(|_| rested_ms >= self.config.vbat_settle_ms)
    }

    /// Whether the time after the last notice is over and the battery at rest is still low. A
    /// broken sense wire is no reason to begin to sleep.
    pub fn sleep_is_due(&self, now_ms: u64) -> bool {
        let config = &self.config;
        let is_over = |since_ms| now_ms.saturating_sub(since_ms) >= config.vbat_last_notice_ms;
        let level_mv = self.rest.and_then(|rest| rest.level_mv);
        self.last_notice_ms.is_some_and(is_over)
            && level_mv.is_some_and(|mv| mv > 0 && mv < config.vbat_lockout_clear_mv)
    }

    /// Begins the hibernation. It ends when the battery is charging or charged.
    pub fn hibernate(&mut self) {
        self.hibernating = true;
    }

    /// Updates battery state.
    ///
    /// Evaluates settled voltage thresholds only after the engine has been continuously
    /// off (`rpm == 0`) for at least `config.vbat_settle_ms`, and then on the highest reading
    /// of each `config.vbat_low_confirm_ms`, to avoid false lockouts from transient starter or
    /// accessory loads. An `rpm` above 0 means that the engine turns or may be started.
    pub fn update(
        &mut self,
        now_ms: u64,
        vbat_mv: u16,
        key_driving: bool,
        rpm: u16,
    ) -> Option<AlertEvent> {
        // A reading that cannot be true counts as an empty battery, not as a charging one.
        let reading_mv = if vbat_plausible(vbat_mv) { vbat_mv } else { 0 };

        // A charging voltage is not a settled reading: on a key start the alternator is
        // up before the first RPM reply arrives, and a charger gives the same picture.
        let is_charging = reading_mv >= self.config.vbat_charging_mv;
        let is_running = rpm > self.config.running_rpm_threshold;
        if is_charging || is_running {
            self.last_notice_ms = None;
            self.hibernating = false;
        }
        if is_running {
            self.reminded = false;
            if key_driving {
                self.start_locked_out = false;
            }
        }
        if is_charging || rpm > 0 {
            self.rest = None;
            return None;
        }

        let rest = self.rest.get_or_insert(Rest {
            since_ms: now_ms,
            window_ms: now_ms,
            window_max_mv: reading_mv,
            level_mv: None,
            periods: 0,
            coldest_c_x10: None,
        });
        rest.window_max_mv = rest.window_max_mv.max(reading_mv);
        if now_ms.saturating_sub(rest.window_ms) >= self.config.vbat_low_confirm_ms {
            rest.level_mv = Some(rest.window_max_mv);
            rest.window_ms = now_ms;
            rest.window_max_mv = reading_mv;
        }
        let config = &self.config;
        let rested_ms = now_ms.saturating_sub(rest.since_ms);
        // A module that has just woken from hibernation finds a battery that has long been at rest.
        if rested_ms < config.vbat_settle_ms && !self.hibernating {
            return None;
        }
        let level_mv = rest.level_mv?;

        let periods = rested_ms / config.vbat_remind_every_ms;
        let day_is_over = periods > rest.periods;
        if day_is_over {
            rest.periods = periods;
            self.reminded = false;
        }
        let coldest = day_is_over.then(|| rest.coldest_c_x10.take()).flatten();

        if level_mv >= config.vbat_lockout_clear_mv {
            self.start_locked_out = false;
            self.hibernating = false;
            self.last_notice_ms = None;
            self.reminded = false;
            return None;
        }
        let is_critical = level_mv < config.vbat_critical_lockout_mv;
        let locks_out = is_critical && !self.start_locked_out;
        self.start_locked_out |= is_critical;
        if self.hibernating {
            return None;
        }
        // A broken sense wire locks starts out, but brings no last notice.
        let is_last_notice = self.last_notice_ms.is_none()
            && rested_ms >= config.vbat_hibernate_settle_ms
            && (1..config.vbat_hibernate_mv).contains(&level_mv);
        if is_last_notice {
            self.last_notice_ms = Some(now_ms);
        }
        let remind_mv = if coldest.is_some_and(|c_x10| c_x10 > config.vbat_cold_c_x10) {
            config.vbat_remind_mild_mv
        } else {
            config.vbat_remind_cold_mv
        };
        let is_reminder = day_is_over
            && level_mv < remind_mv
            && !self.start_locked_out
            && self.last_notice_ms.is_none();
        self.reminded |= is_last_notice || is_reminder;
        (locks_out || is_last_notice || is_reminder)
            .then_some(AlertEvent::LowBatteryWarning { vbat_mv: level_mv })
    }
}

/// Stored parked GNSS fix with monotonic timestamp and staleness flag.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StoredFix {
    /// Latitude in `1e-7` degrees.
    pub lat_e7: i32,
    /// Longitude in `1e-7` degrees.
    pub lon_e7: i32,
    /// Horizontal accuracy estimate in meters.
    pub acc_m: u16,
    /// Monotonic timestamp (ms) when the fix was recorded.
    pub timestamp_ms: u64,
    /// `true` if the car may no longer be there: it has moved since, or the last acquisition
    /// attempt gave no fix (e.g., parked inside a garage).
    pub stale: bool,
}

/// Privacy-preserving parked-only GPS manager.
///
/// Never reports live driving coordinates (`LocationReport::MovingHidden` while driving).
pub struct ParkedGpsManager {
    last_fix: Option<StoredFix>,
    parked_since_ms: Option<u64>,
    fix_requested_for_park: bool,
    config: PowerGpsConfig,
}

impl Default for ParkedGpsManager {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ParkedGpsManager {
    /// Creates a new [`ParkedGpsManager`] with default [`PowerGpsConfig`].
    pub const fn new(initial_fix: Option<StoredFix>) -> Self {
        Self::with_config(initial_fix, PowerGpsConfig::default_config())
    }

    /// Creates a new [`ParkedGpsManager`] with an explicit [`PowerGpsConfig`].
    pub const fn with_config(initial_fix: Option<StoredFix>, config: PowerGpsConfig) -> Self {
        Self {
            last_fix: initial_fix,
            parked_since_ms: None,
            fix_requested_for_park: false,
            config,
        }
    }

    /// Returns the currently stored parked fix, if any.
    pub const fn last_fix(&self) -> Option<StoredFix> {
        self.last_fix
    }

    /// Whether the stored fix is where the car is, as far as is known.
    pub fn place_known(&self) -> bool {
        self.last_fix.is_some_and(|fix| !fix.stale)
    }

    /// Sets the time of a fix restored without one (`timestamp_ms` 0). `false` if there is none.
    pub fn date_restored_fix(&mut self, fix_ms: u64) -> bool {
        match &mut self.last_fix {
            Some(fix) if fix.timestamp_ms == 0 => {
                fix.timestamp_ms = fix_ms;
                true
            }
            _ => false,
        }
    }

    fn is_driving(&self, ignition_state: IgnitionState, speed_kmh: u16) -> bool {
        ignition_state.is_driving_key() || speed_kmh > self.config.driving_hide_speed_kmh
    }

    /// Tracks driving and parking only; never starts a fix. Call it every pass, even when
    /// something else holds the GNSS window back, so a drive is not missed.
    pub fn note_state(&mut self, now_ms: u64, ignition_state: IgnitionState, speed_kmh: u16) {
        if speed_kmh > self.config.driving_hide_speed_kmh {
            self.mark_stale();
        }
        if self.is_driving(ignition_state, speed_kmh) {
            self.parked_since_ms = None;
            self.fix_requested_for_park = false;
        } else if ignition_state == IgnitionState::Parked && self.parked_since_ms.is_none() {
            self.parked_since_ms = Some(now_ms);
        }
    }

    /// Evaluates driving/parked state and returns `true` when the caller should
    /// trigger a one-shot GNSS acquisition. A `true` marks this park's fix as requested,
    /// so the caller must act on it.
    pub fn should_acquire_fix(
        &mut self,
        now_ms: u64,
        ignition_state: IgnitionState,
        speed_kmh: u16,
    ) -> bool {
        self.note_state(now_ms, ignition_state, speed_kmh);
        let settled = self
            .parked_since_ms
            .is_some_and(|since| now_ms.saturating_sub(since) >= self.config.gps_park_settle_ms);
        let due = settled && self.wants_fix(ignition_state);
        self.fix_requested_for_park |= due;
        due
    }

    /// Whether this park still needs its fix, now or once the car has stood for a while.
    pub fn wants_fix(&self, ignition_state: IgnitionState) -> bool {
        ignition_state == IgnitionState::Parked
            && !self.place_known()
            && !self.fix_requested_for_park
    }

    /// The car may no longer be at the stored place.
    fn mark_stale(&mut self) {
        if let Some(fix) = &mut self.last_fix {
            fix.stale = true;
        }
    }

    /// Records the outcome of a GNSS acquisition attempt.
    ///
    /// - `Some(fix)`: updates stored fix only if no prior fix exists or displacement
    ///   exceeds `config.gps_deadband_m`.
    /// - `None`: timeout — preserves prior fix marked as `stale = true` (`StaleGarageFix`).
    pub fn on_fix_result(&mut self, now_ms: u64, result: Option<GnssFix>) {
        match result {
            Some(fix) => {
                let should_update = match self.last_fix {
                    None => true,
                    Some(prev) => {
                        distance_meters_e7(prev.lat_e7, prev.lon_e7, fix.lat_e7, fix.lon_e7)
                            > self.config.gps_deadband_m
                    }
                };
                if should_update {
                    self.last_fix = Some(StoredFix {
                        lat_e7: fix.lat_e7,
                        lon_e7: fix.lon_e7,
                        acc_m: fix.acc_m,
                        timestamp_ms: now_ms,
                        stale: false,
                    });
                } else if let Some(ref mut prev) = self.last_fix {
                    prev.stale = false;
                    prev.timestamp_ms = now_ms;
                }
            }
            None => self.mark_stale(),
        }
    }

    /// Produces the privacy-preserving [`LocationReport`] for telemetry.
    pub fn location_report(
        &self,
        now_ms: u64,
        ignition_state: IgnitionState,
        speed_kmh: u16,
    ) -> LocationReport {
        if ignition_state.is_driving_key() || speed_kmh > self.config.driving_hide_speed_kmh {
            return LocationReport::MovingHidden;
        }
        match self.last_fix {
            None => LocationReport::Unknown,
            Some(fix) => {
                let age_min =
                    (now_ms.saturating_sub(fix.timestamp_ms) / 60_000).min(u32::MAX as u64) as u32;
                if fix.stale {
                    LocationReport::StaleGarageFix {
                        lat_e7: fix.lat_e7,
                        lon_e7: fix.lon_e7,
                        acc_m: fix.acc_m,
                        age_min,
                    }
                } else {
                    LocationReport::ParkedFix {
                        lat_e7: fix.lat_e7,
                        lon_e7: fix.lon_e7,
                        acc_m: fix.acc_m,
                        age_min,
                    }
                }
            }
        }
    }
}

/// Computes approximate planar distance in meters between two `1e-7` degree coordinates
/// using integer-only arithmetic (no floating point).
pub fn distance_meters_e7(lat1_e7: i32, lon1_e7: i32, lat2_e7: i32, lon2_e7: i32) -> u32 {
    let dlat_e7 = (i64::from(lat2_e7) - i64::from(lat1_e7)).abs();
    let dlon_e7 = (i64::from(lon2_e7) - i64::from(lon1_e7)).abs();
    let avg_lat_deg = (((i64::from(lat1_e7) + i64::from(lat2_e7)) / 2).abs() / 10_000_000).min(90);

    // 1 deg lat ≈ 111_320 m -> dlat_e7 * 11132 / 1_000_000
    let dy_m = (dlat_e7 * 11_132) / 1_000_000;
    let cos_x1000 = cos_deg_x1000(avg_lat_deg as u32) as i64;
    let dx_m = (dlon_e7 * 11_132 * cos_x1000) / 1_000_000_000;

    let dist_sq =
        (dx_m as u128).saturating_mul(dx_m as u128) + (dy_m as u128).saturating_mul(dy_m as u128);
    isqrt_u128(dist_sq).min(u32::MAX as u128) as u32
}

/// Piecewise-linear integer `cos(deg) * 1000` for `deg in 0..=90`.
const fn cos_deg_x1000(deg: u32) -> u32 {
    const TABLE: [u32; 10] = [1000, 985, 940, 866, 766, 643, 500, 342, 174, 0];
    if deg >= 90 {
        return 0;
    }
    let idx = (deg / 10) as usize;
    let rem = deg % 10;
    let lo = TABLE[idx];
    let hi = TABLE[idx + 1];
    lo - ((lo - hi) * rem) / 10
}

const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let mut x = 1u128 << ((128 - n.leading_zeros()).div_ceil(2));
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    const DRIVING: IgnitionState = IgnitionState::DrivingKey { off_since_ms: None };
    const PARKED: IgnitionState = IgnitionState::Parked;
    const HOME: StoredFix = StoredFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        acc_m: 5,
        timestamp_ms: 0,
        stale: false,
    };

    /// A guardian that read `vbat_mv` once a second with the engine off, up to `to_ms`.
    fn parked_at(vbat_mv: u16, to_ms: u64) -> BatteryGuardian {
        let mut battery = BatteryGuardian::new(false);
        for now_ms in (0..=to_ms).step_by(1_000) {
            battery.update(now_ms, vbat_mv, false, 0);
        }
        battery
    }

    #[test]
    fn start_is_refused_on_a_low_battery_before_the_lockout_sets() {
        let mut battery = parked_at(11_400, 60_000);
        assert!(!battery.start_locked_out());
        assert!(battery.refuses_start());

        // A start attempt (its readings count as engine running) begins the judging again.
        battery.update(61_000, 9_800, false, 1);
        assert!(!battery.refuses_start());
        // Within the 60 s cooldown after a failed crank the next start is refused again.
        for now_ms in (62_000..=122_000).step_by(1_000) {
            battery.update(now_ms, 11_400, false, 0);
        }
        assert!(battery.refuses_start());
    }

    #[test]
    fn only_a_lasting_low_reading_refuses_a_start() {
        assert!(!parked_at(11_850, 60_000).refuses_start());

        // A short dip.
        let mut battery = parked_at(12_500, 60_000);
        battery.update(61_000, 11_400, false, 0);
        battery.update(70_000, 11_400, false, 0);
        assert!(!battery.refuses_start());
        battery.update(71_000, 12_500, false, 0);
        assert!(!battery.refuses_start());
    }

    #[test]
    fn broken_battery_sense_wire_refuses_a_start_but_does_not_hibernate() {
        assert!(
            parked_at(0, 60_000).refuses_start(),
            "unknown permits nothing"
        );

        let mut battery = parked_at(0, 1_799_000);
        let alert = AlertEvent::LowBatteryWarning { vbat_mv: 0 };
        assert_eq!(battery.update(1_800_000, 0, false, 0), Some(alert));
        for now_ms in (1_801_000..=4_000_000).step_by(1_000) {
            assert_eq!(battery.update(now_ms, 0, false, 0), None, "one alert");
            assert_eq!(battery.tier(), BatteryTier::CriticalBatteryLockout);
        }
        assert!(battery.start_locked_out());
    }

    #[test]
    fn impossibly_high_reading_is_neither_charging_nor_healthy() {
        // The lower divider resistor is open.
        let mut battery = parked_at(31_000, 1_799_000);
        assert!(battery.refuses_start());
        let alert = AlertEvent::LowBatteryWarning { vbat_mv: 0 };
        assert_eq!(battery.update(1_800_000, 31_000, false, 0), Some(alert));
        assert_eq!(battery.tier(), BatteryTier::CriticalBatteryLockout);
        assert!(battery.start_locked_out());

        // One such reading does not spoil the possible ones around it.
        let mut battery = parked_at(12_600, 2_000_000);
        for (now_ms, vbat_mv) in [(2_001_000, 31_000), (2_031_000, 12_600)] {
            assert_eq!(battery.update(now_ms, vbat_mv, false, 0), None);
        }
        assert_eq!(battery.tier(), BatteryTier::Normal);
    }

    const MINUTE_MS: u64 = 60_000;
    const HOUR_MS: u64 = 60 * MINUTE_MS;
    const MILD: Option<i16> = Some(-49);
    const COLD: Option<i16> = Some(-50);

    /// A battery, and the time.
    struct Parked(BatteryGuardian, u64);

    impl Parked {
        fn new() -> Self {
            Self(BatteryGuardian::new(false), 0)
        }

        /// Rests for `ms` at `vbat_mv`. Returns after how many whole minutes there were alerts.
        fn rest(&mut self, ms: u64, vbat_mv: u16, cabin_c_x10: Option<i16>) -> Vec<u64> {
            let from_ms = self.1;
            let mut alerts = Vec::new();
            while self.1 < from_ms + ms {
                self.0.note_cabin(cabin_c_x10);
                if let Some(alert) = self.0.update(self.1, vbat_mv, false, 0) {
                    assert_eq!(alert, AlertEvent::LowBatteryWarning { vbat_mv });
                    alerts.push((self.1 - from_ms) / MINUTE_MS);
                }
                self.1 += 1_000;
            }
            alerts
        }

        /// The engine is started or runs.
        fn run(&mut self, rpm: u16) {
            self.0.update(self.1, 14_000, false, rpm);
            self.1 += MINUTE_MS;
        }
    }

    #[test]
    fn a_weak_battery_brings_a_reminder_after_each_full_day_of_rest() {
        let days = [24 * 60, 48 * 60];
        for (vbat_mv, cabin, expected) in [
            (12_399, Some(-50), &days[..]),
            (12_400, Some(-50), &[]),
            (12_399, None, &days[..]),
            (12_249, MILD, &days[..]),
            (12_200, MILD, &days[..]),
            (12_250, MILD, &[]),
        ] {
            let mut parked = Parked::new();
            let alerts = parked.rest(71 * HOUR_MS, vbat_mv, cabin);
            assert_eq!(alerts, expected, "{vbat_mv} mV, {cabin:?}");
            assert_eq!(parked.0.is_low(), !expected.is_empty());
            assert!(!parked.0.refuses_start());
        }
    }

    #[test]
    fn one_cold_hour_makes_a_cold_day_but_not_the_next() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(HOUR_MS, 12_300, Some(-60)), []);
        assert_eq!(parked.rest(24 * HOUR_MS, 12_300, MILD), [23 * 60]);
        assert_eq!(parked.rest(48 * HOUR_MS, 12_300, MILD), []);
        assert!(!parked.0.is_low());
    }

    #[test]
    fn a_run_begins_the_day_again() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(23 * HOUR_MS, 12_240, MILD), []);
        parked.run(900);
        assert_eq!(parked.rest(24 * HOUR_MS, 12_240, MILD), []);
        assert_eq!(parked.rest(HOUR_MS, 12_240, MILD), [0]);
        assert!(parked.0.is_low());
        parked.run(900);
        assert!(!parked.0.is_low());
    }

    #[test]
    fn below_12_20_v_one_last_notice_after_4_h_and_the_sleep_an_hour_later() {
        for cabin in [MILD, Some(-200), None] {
            let mut parked = Parked::new();
            assert_eq!(parked.rest(5 * HOUR_MS, 12_199, cabin), [4 * 60]);
            assert!(!parked.0.sleep_is_due(parked.1 - 1_000));
            assert!(parked.0.sleep_is_due(parked.1));
            // A start could still charge the battery.
            assert!(!parked.0.refuses_start() && parked.0.is_low());

            let mut parked = Parked::new();
            assert_eq!(parked.rest(23 * HOUR_MS, 12_200, cabin), []);
            assert!(!parked.0.sleep_is_due(parked.1));
        }
    }

    #[test]
    fn a_level_around_12_20_v_brings_one_notice_and_12_40_v_takes_it_back() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(4 * HOUR_MS, 12_210, MILD), []);
        assert_eq!(parked.rest(MINUTE_MS, 12_190, MILD), [0]);
        for _ in 0..30 {
            assert_eq!(parked.rest(MINUTE_MS, 12_399, MILD), []);
            assert_eq!(parked.rest(MINUTE_MS, 12_190, MILD), []);
        }
        assert!(parked.0.sleep_is_due(parked.1));

        assert_eq!(parked.rest(MINUTE_MS, 12_400, MILD), []);
        assert!(!parked.0.sleep_is_due(parked.1 + HOUR_MS));
        assert!(!parked.0.is_low());
        assert_eq!(parked.rest(2 * MINUTE_MS, 12_190, MILD), [0]);
        assert!(!parked.0.sleep_is_due(parked.1));
    }

    #[test]
    fn a_run_or_a_charger_takes_the_last_notice_back_but_a_failed_start_does_not() {
        for (vbat_mv, rpm, takes_back) in
            [(12_900, 401, true), (13_200, 0, true), (9_800, 200, false)]
        {
            let mut parked = Parked::new();
            assert_eq!(parked.rest(4 * HOUR_MS + MINUTE_MS, 12_100, MILD), [240]);
            parked.0.update(parked.1, vbat_mv, false, rpm);
            parked.1 += 1_000;
            assert_eq!(parked.rest(HOUR_MS, 12_100, MILD), []);
            assert_eq!(parked.0.sleep_is_due(parked.1), !takes_back, "{vbat_mv}");
            // And after 4 h of rest it comes again.
            let later: &[u64] = if takes_back { &[180] } else { &[] };
            assert_eq!(parked.rest(3 * HOUR_MS + MINUTE_MS, 12_100, MILD), later);
        }
    }

    #[test]
    fn a_start_attempt_when_the_hour_ends_puts_the_sleep_off() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(5 * HOUR_MS, 12_100, MILD), [240]);
        assert!(parked.0.sleep_is_due(parked.1));
        parked.0.update(parked.1, 9_800, false, 1);
        assert!(!parked.0.sleep_is_due(parked.1));
        // It failed: the battery is judged once it has a level again.
        assert_eq!(parked.rest(30_000, 12_100, MILD), []);
        assert!(!parked.0.sleep_is_due(parked.1));
        assert_eq!(parked.rest(MINUTE_MS, 12_100, MILD), []);
        assert!(parked.0.sleep_is_due(parked.1));
    }

    #[test]
    fn a_sense_wire_that_breaks_begins_no_sleep() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(4 * HOUR_MS + MINUTE_MS, 12_100, MILD), [240]);
        assert_eq!(parked.rest(2 * HOUR_MS, 0, MILD).len(), 1, "the lockout");
        assert!(!parked.0.sleep_is_due(parked.1));

        let mut parked = Parked::new();
        assert_eq!(parked.rest(30 * HOUR_MS, 0, MILD), [30]);
        assert!(!parked.0.sleep_is_due(parked.1));
    }

    #[test]
    fn the_lockout_and_the_last_notice_bring_one_alert_each() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(3 * HOUR_MS, 11_800, MILD), [30]);
        // A little more voltage does not end the lockout.
        assert_eq!(parked.rest(2 * HOUR_MS, 12_100, MILD), [60]);
        assert_eq!(parked.0.tier(), BatteryTier::CriticalBatteryLockout);
        assert_eq!(parked.rest(50 * HOUR_MS, 11_800, MILD), []);

        // Both at once are one.
        let mut parked = Parked::new();
        assert_eq!(parked.rest(5 * HOUR_MS, 12_300, MILD), []);
        assert_eq!(parked.rest(2 * HOUR_MS, 11_800, MILD), [0]);
        assert!(parked.0.sleep_is_due(parked.1));
    }

    #[test]
    fn no_reminder_follows_in_the_hour_after_the_last_notice() {
        let mut parked = Parked::new();
        assert_eq!(parked.rest(24 * HOUR_MS - 2 * MINUTE_MS, 12_300, COLD), []);
        assert_eq!(parked.rest(HOUR_MS, 12_100, COLD), [0]);
    }

    #[test]
    fn in_hibernation_the_first_level_decides_without_an_alert() {
        use BatteryTier::*;
        for (vbat_mv, tier, locked_out) in [
            (0, SelfHibernating, true),
            (11_849, SelfHibernating, true),
            (11_850, SelfHibernating, false),
            (12_399, SelfHibernating, false),
            (12_400, Normal, false),
        ] {
            let mut parked = Parked(BatteryGuardian::after_hibernation(false), 0);
            assert_eq!(parked.rest(30_000, vbat_mv, MILD), []);
            assert_eq!(parked.0.tier(), SelfHibernating);
            assert!(!parked.0.has_level() && parked.0.refuses_start());
            assert_eq!(parked.rest(HOUR_MS, vbat_mv, MILD), []);
            assert!(parked.0.has_level());
            assert_eq!(parked.0.tier(), tier, "{vbat_mv} mV");
            assert_eq!(parked.0.start_locked_out(), locked_out, "{vbat_mv} mV");
        }
        let mut parked = Parked(BatteryGuardian::after_hibernation(true), 0);
        parked.rest(MINUTE_MS, 12_399, MILD);
        assert!(parked.0.start_locked_out());
        parked.rest(MINUTE_MS, 12_400, MILD);
        assert_eq!(parked.0.tier(), Normal);
    }

    #[test]
    fn running_engine_or_charger_ends_hibernation_but_not_the_lockout() {
        use BatteryTier::*;
        for locked_out in [false, true] {
            let awake = if locked_out {
                CriticalBatteryLockout
            } else {
                Normal
            };
            for (vbat_mv, rpm, tier) in [
                (13_200, 0, awake),
                (12_900, 900, awake),
                (12_900, 300, SelfHibernating),
                (13_199, 0, SelfHibernating),
            ] {
                let mut battery = BatteryGuardian::after_hibernation(locked_out);
                assert_eq!(battery.update(0, vbat_mv, false, rpm), None);
                assert_eq!(battery.tier(), tier, "{vbat_mv} mV, {rpm} rpm");
                assert_eq!(battery.start_locked_out(), locked_out);
            }
        }
    }

    #[test]
    fn key_crank_after_a_long_park_is_not_a_low_battery() {
        let mut battery = parked_at(12_600, 2_000_000);
        // Ten seconds of cranking: no RPM reply comes while the car counts as parked.
        for now_ms in (2_000_100..=2_010_000).step_by(100) {
            assert_eq!(battery.update(now_ms, 9_500, false, 0), None);
            assert_eq!(battery.tier(), BatteryTier::Normal);
            assert!(!battery.start_locked_out());
        }
        // A battery that stays low is still found.
        for now_ms in (2_011_000..=2_071_000).step_by(1_000) {
            battery.update(now_ms, 11_500, false, 0);
        }
        assert_eq!(battery.tier(), BatteryTier::CriticalBatteryLockout);
    }

    #[test]
    fn a_place_the_car_has_left_is_out_of_date_until_the_next_fix() {
        let mut gps = ParkedGpsManager::new(Some(HOME));
        let at = |gps: &ParkedGpsManager| match gps.location_report(0, PARKED, 0) {
            LocationReport::ParkedFix { lat_e7, .. } => (lat_e7, "parked"),
            LocationReport::StaleGarageFix { lat_e7, .. } => (lat_e7, "out of date"),
            other => panic!("{other:?}"),
        };
        // The engine ran and the car did not move.
        gps.note_state(1_000, DRIVING, 0);
        gps.note_state(2_000, PARKED, 0);
        assert!(!gps.should_acquire_fix(20_000, PARKED, 0));
        assert_eq!(at(&gps), (HOME.lat_e7, "parked"));

        gps.note_state(30_000, DRIVING, 40);
        gps.note_state(60_000, PARKED, 0);
        assert_eq!(at(&gps), (HOME.lat_e7, "out of date"));
        assert!(gps.should_acquire_fix(75_000, PARKED, 0));
        let shop = GnssFix {
            lat_e7: 447_476_000,
            lon_e7: -635_806_000,
            acc_m: 5,
            utc_unix_s: None,
        };
        gps.on_fix_result(80_000, Some(shop));
        assert_eq!(at(&gps), (shop.lat_e7, "parked"));
    }

    #[test]
    fn battery_guardian_and_parked_gps_privacy_deadband() {
        let mut bg = BatteryGuardian::new(false);
        // Not settled yet (< 30 min) -> stays Normal.
        assert_eq!(bg.update(0, 11_700, false, 0), None);
        assert_eq!(bg.update(1_799_999, 11_700, false, 0), None);
        assert_eq!(bg.tier(), BatteryTier::Normal);

        // At 30 min -> CriticalBatteryLockout.
        assert_eq!(
            bg.update(1_800_000, 11_700, false, 0),
            Some(AlertEvent::LowBatteryWarning { vbat_mv: 11_700 })
        );
        assert_eq!(bg.tier(), BatteryTier::CriticalBatteryLockout);
        assert!(bg.start_locked_out());
        assert_eq!(
            bg.overlay_vehicle_state(VehicleState::Parked),
            VehicleState::LowBatteryLockout
        );
        assert_eq!(
            bg.overlay_vehicle_state(VehicleState::DrivingHidden),
            VehicleState::DrivingHidden
        );

        // A key start: the alternator is up before the first RPM reply. A charging voltage
        // is not a settled reading, so the lockout holds until the key drive is recognised.
        assert_eq!(bg.update(1_850_000, 14_200, false, 0), None);
        assert_eq!(bg.update(1_850_000 + 3_600_000, 14_200, false, 0), None);
        assert!(bg.start_locked_out());

        // Clears on key_in && rpm > 400.
        bg.update(1_900_000, 13_800, true, 900);
        assert!(!bg.start_locked_out());
        assert_eq!(bg.tier(), BatteryTier::Normal);

        // GPS privacy & 50m deadband.
        let mut gps = ParkedGpsManager::new(None);
        assert_eq!(
            gps.location_report(0, IgnitionState::DrivingKey { off_since_ms: None }, 40),
            LocationReport::MovingHidden
        );
        assert!(!gps.should_acquire_fix(
            1_000,
            IgnitionState::DrivingKey { off_since_ms: None },
            40
        ));
        assert!(!gps.should_acquire_fix(2_000, IgnitionState::Parked, 0));
        assert!(gps.should_acquire_fix(17_000, IgnitionState::Parked, 0));

        gps.on_fix_result(
            20_000,
            Some(GnssFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                acc_m: 5,
                utc_unix_s: None,
            }),
        );
        // 10m wander should NOT overwrite coordinates.
        gps.on_fix_result(
            25_000,
            Some(GnssFix {
                lat_e7: 446_476_900,
                lon_e7: -635_806_000,
                acc_m: 6,
                utc_unix_s: None,
            }),
        );
        assert_eq!(gps.last_fix().unwrap().lat_e7, 446_476_000);

        // Timeout preserves prior fix as StaleGarageFix.
        gps.on_fix_result(80_000, None);
        assert!(matches!(
            gps.location_report(140_000, IgnitionState::Parked, 0),
            LocationReport::StaleGarageFix {
                lat_e7: 446_476_000,
                ..
            }
        ));
    }

    #[test]
    fn battery_overlay_reports_hibernating() {
        let mut bg = BatteryGuardian::new(false);
        assert_eq!(
            bg.overlay_vehicle_state(VehicleState::Parked),
            VehicleState::Parked
        );
        bg.hibernate();
        assert_eq!(
            bg.overlay_vehicle_state(VehicleState::Parked),
            VehicleState::Hibernating
        );
    }

    #[test]
    fn gps_note_state_tracks_drive_without_requesting_a_fix() {
        let mut gps = ParkedGpsManager::new(Some(StoredFix {
            lat_e7: 446_476_000,
            lon_e7: -635_806_000,
            acc_m: 5,
            timestamp_ms: 0,
            stale: false,
        }));
        // A drive and the park after it are only noted (the GNSS gate was closed).
        gps.note_state(1_000, IgnitionState::DrivingKey { off_since_ms: None }, 40);
        gps.note_state(5_000, IgnitionState::Parked, 0);
        // Noting never consumes the park's one request: the decision still returns true.
        gps.note_state(30_000, IgnitionState::Parked, 0);
        gps.note_state(31_000, IgnitionState::Parked, 0);
        assert!(gps.should_acquire_fix(31_000, IgnitionState::Parked, 0));
        assert!(!gps.should_acquire_fix(32_000, IgnitionState::Parked, 0));
    }
}
