//! Cabin temperature from an NTC thermistor divider, and the cabin-sensor read scheduler.
//!
//! The divider is the NTC on top, to the switched 3V3 (MCP23017 GPB3), and
//! [`NtcConfig::bottom_r_ohm`] to ground; the ADC reads the midpoint in millivolts. The
//! conversion is integer arithmetic only, so it runs unchanged on the module:
//!
//! - thermistor resistance `R = Rb * (Vs - V) / V`;
//! - beta model `1/T = 1/T0 + ln(R / R0) / B`, rearranged to one division,
//!   `T = T0 * B / (B + T0 * ln(R / R0))`, with `ln` in Q20 fixed point.
//!
//! An open thermistor reads near 0 V, a shorted one near the supply; both, and any result
//! outside the configured range, give no reading.

pub use crate::config::NtcConfig;

/// Why a millivolt reading gave no temperature.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NtcError {
    /// The midpoint sits at ground: the thermistor or its supply is open.
    Open,
    /// The midpoint sits at the supply: the thermistor is shorted.
    Short,
    /// The converted temperature is outside `min_c_x10..=max_c_x10`.
    OutOfRange,
}

/// Fractional bits of the fixed-point logarithms.
const LN_FRAC_BITS: u32 = 20;
/// `ln(2)` in Q20.
const LN2_Q20: i64 = 726_817;
/// 0 °C in millikelvin.
const ZERO_C_MK: i64 = 273_150;

/// `log2(num / den)` in Q20 for positive `num` and `den`.
fn log2_ratio_q20(num: u64, den: u64) -> i64 {
    // Integer part: shift the ratio into [1, 2) as a Q30 value.
    const ONE: u64 = 1 << 30;
    let mut int_part: i64 = 0;
    let (mut n, mut d) = (num as u128, den as u128);
    while n >= 2 * d {
        d *= 2;
        int_part += 1;
    }
    while n < d {
        n *= 2;
        int_part -= 1;
    }
    let mut y = ((n << 30) / d) as u64; // in [ONE, 2 * ONE)
                                        // Fractional part: square, and each time the square reaches 2, that bit is 1.
    let mut frac: i64 = 0;
    for bit in (0..LN_FRAC_BITS).rev() {
        y = ((y as u128 * y as u128) >> 30) as u64;
        if y >= 2 * ONE {
            y /= 2;
            frac |= 1 << bit;
        }
    }
    (int_part << LN_FRAC_BITS) + frac
}

/// The thermistor resistance (ohm) for a midpoint reading, or the open/short error.
pub fn ntc_resistance_ohm(mv: u16, cfg: &NtcConfig) -> Result<u32, NtcError> {
    if mv <= cfg.open_max_mv {
        return Err(NtcError::Open);
    }
    if u32::from(mv) + u32::from(cfg.short_margin_mv) >= u32::from(cfg.supply_mv) {
        return Err(NtcError::Short);
    }
    let r = u64::from(cfg.bottom_r_ohm) * u64::from(cfg.supply_mv - mv) / u64::from(mv);
    Ok(r.min(u64::from(u32::MAX)) as u32)
}

/// Cabin temperature in tenths of a degree C from the ADC midpoint reading (mV).
pub fn cabin_c_x10_from_mv(mv: u16, cfg: &NtcConfig) -> Result<i16, NtcError> {
    let r = ntc_resistance_ohm(mv, cfg)?;
    if r == 0 || cfg.ntc_r_ohm == 0 || cfg.ntc_b == 0 {
        return Err(NtcError::OutOfRange);
    }
    let ln_q20 = (log2_ratio_q20(u64::from(r), u64::from(cfg.ntc_r_ohm)) * LN2_Q20) >> LN_FRAC_BITS;
    let t0_mk = ZERO_C_MK + i64::from(cfg.ntc_t_c_x10) * 100;
    let b = i64::from(cfg.ntc_b);
    // T(mK) = 1000 * T0(mK) * B * 2^20 / (1000 * B * 2^20 + T0(mK) * ln_q20)
    let den = 1_000 * b * (1 << LN_FRAC_BITS) + t0_mk * ln_q20;
    if den <= 0 {
        return Err(NtcError::OutOfRange);
    }
    let num = 1_000i128 * i128::from(t0_mk) * i128::from(b) * (1i128 << LN_FRAC_BITS);
    let t_mk = (num / i128::from(den)) as i64;
    let c_x10 = (t_mk - ZERO_C_MK + if t_mk >= ZERO_C_MK { 50 } else { -50 }) / 100;
    if c_x10 < i64::from(cfg.min_c_x10) || c_x10 > i64::from(cfg.max_c_x10) {
        return Err(NtcError::OutOfRange);
    }
    Ok(c_x10 as i16)
}

/// Sensor supply settling time before the ADC reading (ms).
pub const CABIN_POWER_UP_MS: u64 = 100;
/// Periodic read interval while the engine is running (ms).
pub const CABIN_RUNNING_INTERVAL_MS: u64 = 30_000;
/// Time from one read to the next while the car is parked (ms).
pub const CABIN_PARKED_INTERVAL_MS: u64 = 15 * 60_000;
/// Minimum spacing between two reads (ms).
pub const CABIN_MIN_READ_SPACING_MS: u64 = 2_000;
/// A read that has not completed this long after it started counts as failed (ms).
pub const CABIN_READ_TIMEOUT_MS: u64 = 500;
/// Consecutive failures after which the cabin reading is reported unknown.
pub const CABIN_MAX_FAILURES: u8 = 3;

/// What the firmware must do after a scheduler call.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CabinAction {
    /// Nothing to do.
    None,
    /// Switch the sensor supply on (`MCP23017 GPB3`).
    PowerOn,
    /// Take one ADC reading now (the supply has settled).
    StartRead,
    /// Switch the sensor supply off.
    PowerOff,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Phase {
    Off,
    Warming { since_ms: u64 },
    Reading { since_ms: u64 },
}

/// Cabin temperature read scheduler (pure, non-blocking). The sensor is powered only for
/// a reading.
///
/// Call [`CabinSensor::poll`] every loop; perform the returned [`CabinAction`]. Report the
/// converted reading (see [`cabin_c_x10_from_mv`]) with [`CabinSensor::on_result`].
#[derive(Copy, Clone, Debug)]
pub struct CabinSensor {
    phase: Phase,
    want_read: bool,
    last_periodic_ms: Option<u64>,
    last_read_end_ms: Option<u64>,
    failures: u8,
    last_good_c_x10: Option<i16>,
}

impl Default for CabinSensor {
    fn default() -> Self {
        Self::new()
    }
}

impl CabinSensor {
    /// Creates an idle scheduler with no reading.
    pub const fn new() -> Self {
        Self {
            phase: Phase::Off,
            want_read: false,
            last_periodic_ms: None,
            last_read_end_ms: None,
            failures: 0,
            last_good_c_x10: None,
        }
    }

    /// Requests one read, for a parked car. Ignored while one is in flight.
    pub fn request_read(&mut self) {
        self.want_read = true;
    }

    /// `true` while the sensor supply is (or is about to be) on.
    pub const fn is_busy(&self) -> bool {
        !matches!(self.phase, Phase::Off)
    }

    /// Latest valid temperature in tenths of a degree C, or `None` after
    /// [`CABIN_MAX_FAILURES`] consecutive failures or before the first good read.
    pub fn reading(&self) -> Option<i16> {
        if self.failures >= CABIN_MAX_FAILURES {
            return None;
        }
        self.last_good_c_x10
    }

    /// Advances the scheduler. `engine_running` enables the 30 s periodic read.
    pub fn poll(&mut self, now_ms: u64, engine_running: bool) -> CabinAction {
        match self.phase {
            Phase::Off => {
                if engine_running
                    && self
                        .last_periodic_ms
                        .is_none_or(|t| now_ms.saturating_sub(t) >= CABIN_RUNNING_INTERVAL_MS)
                {
                    self.last_periodic_ms = Some(now_ms);
                    self.want_read = true;
                }
                if self.want_read {
                    self.want_read = false;
                    self.phase = Phase::Warming { since_ms: now_ms };
                    return CabinAction::PowerOn;
                }
                CabinAction::None
            }
            Phase::Warming { since_ms } => {
                let spaced = self
                    .last_read_end_ms
                    .is_none_or(|t| now_ms.saturating_sub(t) >= CABIN_MIN_READ_SPACING_MS);
                if now_ms.saturating_sub(since_ms) >= CABIN_POWER_UP_MS && spaced {
                    self.phase = Phase::Reading { since_ms: now_ms };
                    return CabinAction::StartRead;
                }
                CabinAction::None
            }
            Phase::Reading { since_ms } => {
                if now_ms.saturating_sub(since_ms) >= CABIN_READ_TIMEOUT_MS {
                    return self.on_result(now_ms, None);
                }
                CabinAction::None
            }
        }
    }

    /// Records a read outcome: the temperature in tenths of a degree C, or `None` for a
    /// failed read or an open, shorted or out-of-range sensor. Ignored unless a read is in
    /// flight.
    pub fn on_result(&mut self, now_ms: u64, c_x10: Option<i16>) -> CabinAction {
        if !matches!(self.phase, Phase::Reading { .. }) {
            return CabinAction::None;
        }
        self.phase = Phase::Off;
        self.last_read_end_ms = Some(now_ms);
        match c_x10 {
            Some(t) => {
                self.failures = 0;
                self.last_good_c_x10 = Some(t);
            }
            None => self.failures = self.failures.saturating_add(1),
        }
        CabinAction::PowerOff
    }

    /// The firmware could not switch the sensor supply on; counts as a failed read.
    pub fn on_power_fault(&mut self, now_ms: u64) {
        self.phase = Phase::Off;
        self.last_read_end_ms = Some(now_ms);
        self.failures = self.failures.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    const CFG: NtcConfig = NtcConfig::default_config();

    /// Midpoint millivolts for a thermistor at `c` (beta model, floating point).
    fn mv_at(c: f64) -> u16 {
        let t0 = 273.15 + f64::from(CFG.ntc_t_c_x10) / 10.0;
        let t = 273.15 + c;
        let r = f64::from(CFG.ntc_r_ohm) * (f64::from(CFG.ntc_b) * (1.0 / t - 1.0 / t0)).exp();
        let rb = f64::from(CFG.bottom_r_ohm);
        (f64::from(CFG.supply_mv) * rb / (r + rb)).round() as u16
    }

    #[test]
    fn ntc_at_its_reference_resistance_reads_its_reference_temperature() {
        // 10.00 k against the 10 k bottom resistor: the midpoint is half the supply.
        assert_eq!(ntc_resistance_ohm(1_650, &CFG), Ok(10_000));
        assert_eq!(cabin_c_x10_from_mv(1_650, &CFG), Ok(250));
    }

    #[test]
    fn another_reference_temperature_moves_the_reading() {
        let cfg = NtcConfig {
            ntc_t_c_x10: 209,
            ..CFG
        };
        assert_eq!(cabin_c_x10_from_mv(1_650, &cfg), Ok(209));
        // Away from the reference the two thermistors still differ by about the same.
        let cold = mv_at(0.0);
        let shift =
            cabin_c_x10_from_mv(cold, &CFG).unwrap() - cabin_c_x10_from_mv(cold, &cfg).unwrap();
        assert!((30..=41).contains(&shift), "{shift}");
    }

    #[test]
    fn ntc_conversion_monotonic_and_accurate_over_cabin_range() {
        let mut prev: Option<i16> = None;
        for c in -30..=60 {
            let mv = mv_at(f64::from(c));
            let got = cabin_c_x10_from_mv(mv, &CFG).unwrap();
            // Within 0.3 C of the truth (1 mV of ADC quantisation is up to ~0.2 C here).
            assert!(
                (i32::from(got) - c * 10).abs() <= 3,
                "{c} C: {mv} mV gave {got}"
            );
            if let Some(p) = prev {
                assert!(got > p, "not increasing at {c} C");
            }
            prev = Some(got);
        }
        // Every millivolt step over the range is non-decreasing.
        let mut prev = i16::MIN;
        for mv in mv_at(-30.0)..=mv_at(60.0) {
            let t = cabin_c_x10_from_mv(mv, &CFG).unwrap();
            assert!(t >= prev, "{mv} mV");
            prev = t;
        }
    }

    #[test]
    fn ntc_open_short_and_out_of_range_give_no_reading() {
        // Open thermistor: the bottom resistor holds the midpoint at ground.
        assert_eq!(cabin_c_x10_from_mv(0, &CFG), Err(NtcError::Open));
        assert_eq!(
            cabin_c_x10_from_mv(CFG.open_max_mv, &CFG),
            Err(NtcError::Open)
        );
        // Shorted thermistor: the midpoint sits at the supply.
        assert_eq!(
            cabin_c_x10_from_mv(CFG.supply_mv, &CFG),
            Err(NtcError::Short)
        );
        assert_eq!(cabin_c_x10_from_mv(u16::MAX, &CFG), Err(NtcError::Short));
        assert_eq!(
            cabin_c_x10_from_mv(CFG.supply_mv - CFG.short_margin_mv, &CFG),
            Err(NtcError::Short)
        );
        // A short seen through a saturating ADC (about 3.1 V) is far above any cabin.
        assert_eq!(cabin_c_x10_from_mv(3_100, &CFG), Err(NtcError::OutOfRange));
        // Just inside the open threshold: far below any cabin.
        assert_eq!(
            cabin_c_x10_from_mv(CFG.open_max_mv + 1, &CFG),
            Err(NtcError::OutOfRange)
        );
    }

    #[test]
    fn schedule_power_then_read_then_off() {
        let mut c = CabinSensor::new();
        assert_eq!(c.poll(0, false), CabinAction::None);
        c.request_read();
        assert_eq!(c.poll(1_000, false), CabinAction::PowerOn);
        assert_eq!(
            c.poll(1_000 + CABIN_POWER_UP_MS - 1, false),
            CabinAction::None
        );
        assert_eq!(
            c.poll(1_000 + CABIN_POWER_UP_MS, false),
            CabinAction::StartRead
        );
        assert_eq!(c.on_result(1_110, Some(215)), CabinAction::PowerOff);
        assert_eq!(c.reading(), Some(215));
        assert!(!c.is_busy());
    }

    #[test]
    fn periodic_every_30s_while_running_only() {
        let mut c = CabinSensor::new();
        assert_eq!(c.poll(0, true), CabinAction::PowerOn);
        assert_eq!(c.poll(CABIN_POWER_UP_MS, true), CabinAction::StartRead);
        c.on_result(CABIN_POWER_UP_MS + 10, Some(215));
        assert_eq!(c.poll(29_999, true), CabinAction::None);
        assert_eq!(c.poll(30_000, true), CabinAction::PowerOn);
        assert_eq!(
            c.poll(30_000 + CABIN_POWER_UP_MS, true),
            CabinAction::StartRead
        );
        c.on_result(30_000 + CABIN_POWER_UP_MS + 10, Some(215));
        // Engine off: no more periodic reads.
        assert_eq!(c.poll(120_000, false), CabinAction::None);
    }

    #[test]
    fn three_failures_clear_reading_and_success_restores() {
        let mut c = CabinSensor::new();
        let mut t = 0u64;
        let run = |c: &mut CabinSensor, t: &mut u64, r: Option<i16>| {
            c.request_read();
            assert_eq!(c.poll(*t, false), CabinAction::PowerOn);
            *t += CABIN_MIN_READ_SPACING_MS;
            assert_eq!(c.poll(*t, false), CabinAction::StartRead);
            *t += 10;
            assert_eq!(c.on_result(*t, r), CabinAction::PowerOff);
            *t += 3_000;
        };
        run(&mut c, &mut t, Some(215));
        assert!(c.reading().is_some());
        run(&mut c, &mut t, None);
        run(&mut c, &mut t, None);
        assert!(c.reading().is_some(), "2 failures keep the last value");
        run(&mut c, &mut t, None);
        assert_eq!(c.reading(), None, "3 consecutive failures -> unknown");
        run(&mut c, &mut t, Some(215));
        assert!(c.reading().is_some());
    }

    #[test]
    fn read_timeout_counts_as_failure_and_stale_result_ignored() {
        let mut c = CabinSensor::new();
        c.request_read();
        c.poll(0, false);
        assert_eq!(c.poll(CABIN_POWER_UP_MS, false), CabinAction::StartRead);
        let t = CABIN_POWER_UP_MS + CABIN_READ_TIMEOUT_MS;
        assert_eq!(c.poll(t - 1, false), CabinAction::None);
        assert_eq!(c.poll(t, false), CabinAction::PowerOff);
        assert_eq!(c.on_result(t + 100, Some(215)), CabinAction::None);
        assert_eq!(c.reading(), None);
        c.on_power_fault(t + 500);
        assert!(!c.is_busy());
    }
}
