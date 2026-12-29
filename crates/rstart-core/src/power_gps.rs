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
    /// Battery voltage below warning threshold; keepalive slowed.
    LowBatteryWarning,
    /// Battery voltage below critical threshold; remote start locked out.
    CriticalBatteryLockout,
    /// Battery voltage critically low; controller enters deep-sleep hibernation.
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
}

/// Evaluates settled battery voltage and manages remote-start lockout.
pub struct BatteryGuardian {
    tier: BatteryTier,
    start_locked_out: bool,
    rest: Option<Rest>,
    warned_this_cycle: bool,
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
            tier: if initial_lockout {
                BatteryTier::CriticalBatteryLockout
            } else {
                BatteryTier::Normal
            },
            start_locked_out: initial_lockout,
            rest: None,
            warned_this_cycle: false,
            config,
        }
    }

    /// Returns the current [`BatteryTier`].
    pub const fn tier(&self) -> BatteryTier {
        self.tier
    }

    /// Overlays the battery tier on the ignition-derived vehicle state: while the car is
    /// otherwise `Parked`, `SelfHibernating` reports `Hibernating` and a start lockout reports
    /// `LowBatteryLockout`. Any other ignition state is returned unchanged.
    pub const fn overlay_vehicle_state(&self, state: VehicleState) -> VehicleState {
        match state {
            VehicleState::Parked => {
                if matches!(self.tier, BatteryTier::SelfHibernating) {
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

    /// Whether a start is refused now: locked out, or the battery at rest reads below the lockout
    /// voltage, also with a broken sense wire. The lockout itself needs 30 min of rest, which
    /// every start attempt begins again.
    pub fn refuses_start(&self) -> bool {
        self.start_locked_out
            || self
                .rest
                .and_then(|rest| rest.level_mv)
                .is_some_and(|mv| mv < self.config.vbat_critical_lockout_mv)
    }

    /// The battery's level after `vbat_settle_ms` of rest, as in [`Self::update`]. 0 when no
    /// reading can be true, `None` before that.
    pub fn rested_mv(&self) -> Option<u16> {
        let rest = self.rest?;
        let rested_ms = rest.window_ms.saturating_sub(rest.since_ms);
        rest.level_mv
            .filter(|_| rested_ms >= self.config.vbat_settle_ms)
    }

    /// Returns the recommended cellular keepalive / wake interval (ms) for the current tier.
    pub const fn recommended_keepalive_ms(&self) -> u64 {
        match self.tier {
            BatteryTier::Normal => self.config.normal_keepalive_ms,
            BatteryTier::LowBatteryWarning | BatteryTier::CriticalBatteryLockout => {
                self.config.low_batt_keepalive_ms
            }
            BatteryTier::SelfHibernating => self.config.hibernate_poll_ms,
        }
    }

    /// Updates battery state.
    ///
    /// Evaluates settled voltage thresholds only after the engine has been continuously
    /// off (`rpm == 0`) for at least `config.vbat_settle_ms`, and then on the highest reading
    /// of each `config.vbat_low_confirm_ms`, to avoid false lockouts from transient starter or
    /// accessory loads.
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
        if rpm > 0 || reading_mv >= self.config.vbat_charging_mv {
            self.rest = None;
            if self.tier == BatteryTier::SelfHibernating {
                self.tier = BatteryTier::CriticalBatteryLockout;
            }
            if rpm > self.config.running_rpm_threshold {
                self.warned_this_cycle = false;
                if key_driving {
                    self.start_locked_out = false;
                    self.tier = BatteryTier::Normal;
                }
            }
            return None;
        }

        let rest = self.rest.get_or_insert(Rest {
            since_ms: now_ms,
            window_ms: now_ms,
            window_max_mv: reading_mv,
            level_mv: None,
        });
        rest.window_max_mv = rest.window_max_mv.max(reading_mv);
        if now_ms.saturating_sub(rest.window_ms) >= self.config.vbat_low_confirm_ms {
            rest.level_mv = Some(rest.window_max_mv);
            rest.window_ms = now_ms;
            rest.window_max_mv = reading_mv;
        }
        if now_ms.saturating_sub(rest.since_ms) < self.config.vbat_settle_ms {
            return None;
        }
        let level_mv = rest.level_mv?;

        // A broken sense wire locks starts out, but is no reason to sleep.
        if level_mv > 0 && level_mv < self.config.vbat_hibernate_mv {
            // The module sleeps next, so this alert goes out also after an earlier warning.
            if self.tier != BatteryTier::SelfHibernating {
                self.tier = BatteryTier::SelfHibernating;
                self.start_locked_out = true;
                self.warned_this_cycle = true;
                return Some(AlertEvent::LowBatteryWarning { vbat_mv });
            }
        } else if level_mv < self.config.vbat_critical_lockout_mv {
            self.tier = BatteryTier::CriticalBatteryLockout;
            self.start_locked_out = true;
            if !self.warned_this_cycle {
                self.warned_this_cycle = true;
                return Some(AlertEvent::LowBatteryWarning { vbat_mv });
            }
        } else if level_mv < self.config.vbat_low_warn_mv {
            self.tier = if self.start_locked_out {
                BatteryTier::CriticalBatteryLockout
            } else {
                BatteryTier::LowBatteryWarning
            };
            if !self.warned_this_cycle {
                self.warned_this_cycle = true;
                return Some(AlertEvent::LowBatteryWarning { vbat_mv });
            }
        } else if level_mv >= self.config.vbat_lockout_clear_mv {
            self.start_locked_out = false;
            self.tier = BatteryTier::Normal;
            self.warned_this_cycle = false;
        } else if !self.start_locked_out {
            self.tier = BatteryTier::Normal;
        }

        None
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
        let due = ignition_state == IgnitionState::Parked
            && settled
            && !self.place_known()
            && !self.fix_requested_for_park;
        self.fix_requested_for_park |= due;
        due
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
        battery.update(61_000, 9_800, false, u16::MAX);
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
        let alert = AlertEvent::LowBatteryWarning { vbat_mv: 31_000 };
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

    #[test]
    fn entering_hibernation_raises_one_alert() {
        // Also after the warning at a higher voltage.
        for warned in [false, true] {
            let mut battery = parked_at(if warned { 12_000 } else { 12_600 }, 2_000_000);
            let alerts = (2_001_000..=2_120_000)
                .step_by(1_000)
                .filter_map(|now_ms| battery.update(now_ms, 11_500, false, 0))
                .count();
            assert_eq!(battery.tier(), BatteryTier::SelfHibernating);
            assert_eq!(alerts, 1, "warned before: {warned}");
        }
    }

    #[test]
    fn running_engine_or_charger_ends_hibernation_but_not_the_lockout() {
        for (vbat_mv, rpm) in [(13_300, 0), (12_900, 300), (12_900, 900)] {
            let mut battery = parked_at(11_500, 2_000_000);
            assert_eq!(battery.tier(), BatteryTier::SelfHibernating);
            assert_eq!(battery.update(2_001_000, vbat_mv, false, rpm), None);
            assert_eq!(battery.tier(), BatteryTier::CriticalBatteryLockout);
            assert!(battery.start_locked_out());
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
        assert_eq!(battery.tier(), BatteryTier::SelfHibernating);
        assert!(battery.start_locked_out());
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
        bg.update(0, 10_000, false, 0);
        bg.update(1_800_000, 10_000, false, 0);
        assert_eq!(bg.tier(), BatteryTier::SelfHibernating);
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
