//! What the voltages at the sense inputs mean: thresholds, debouncing and the battery divider.

use crate::hal::{InputSnapshot, RawInputs};
use crate::vbat_cal::VbatCalibration;

/// `BRAKE_SENSE` pin voltage above which the pedal counts as pressed (mV).
/// 12 V on the wire gives about 570 mV; a released pedal gives 0 mV.
const BRAKE_PRESSED_MV: u16 = 250;
/// `START_SENSE` pin voltage above which the car's START wire counts as high (mV).
const START_SENSE_HIGH_MV: u16 = 150;
/// How long a changed `BRAKE_SENSE` reading must hold before it is reported (ms).
const BRAKE_STABLE_MS: u64 = 20;
/// Pause between two curve operations of a handshake (ms), each of which holds up the reading of
/// the inputs. With a shorter one a pressed brake would have to wait for one operation more, and
/// a tap could be over by then.
pub const HANDSHAKE_PAUSE_MS: u64 = 2 * BRAKE_STABLE_MS;

/// Turns the readings of the sense inputs into what the supervisor works with.
pub struct InputFilter {
    brake: Debounce,
    start: Majority3,
    /// Upper and lower resistor of the battery divider (kΩ).
    vbat_divider_kohm: (u32, u32),
    vbat_cal: VbatCalibration,
}

impl InputFilter {
    /// Takes the upper and lower resistor of the battery divider (kΩ) and the calibration that
    /// is applied behind it.
    pub const fn new(vbat_divider_kohm: (u32, u32), vbat_cal: VbatCalibration) -> Self {
        Self {
            // Start as "pressed": the first 20 ms after boot can never read as released.
            brake: Debounce::new(true, BRAKE_STABLE_MS),
            // Start as "low": a stuck START wire still reads high after two samples (two
            // ticks after boot), before any session can begin.
            start: Majority3::new(false),
            vbat_divider_kohm,
            vbat_cal,
        }
    }

    /// Takes in one reading. `expander_ok` is left `false`: the caller fills it from
    /// [`RelayOutputs::probe`](crate::hal::RelayOutputs::probe).
    pub fn update(&mut self, now_ms: u64, raw: RawInputs) -> InputSnapshot {
        InputSnapshot {
            brake: self.brake.update(now_ms, raw.brake_mv >= BRAKE_PRESSED_MV),
            start_sense: self.start.update(raw.start_mv >= START_SENSE_HIGH_MV),
            expander_ok: false,
            vbat_mv: self
                .vbat_cal
                .apply(before_divider(raw.vbat_mv, self.vbat_divider_kohm)),
        }
    }
}

/// The voltage on top of a divider from the one at its middle, rounded to the nearest mV.
fn before_divider(mv: u16, (top_kohm, bottom_kohm): (u32, u32)) -> u16 {
    let rounded = (u32::from(mv) * (top_kohm + bottom_kohm) + bottom_kohm / 2) / bottom_kohm;
    rounded.min(u32::from(u16::MAX)) as u16
}

/// Reports a level only after it has held for a set time. A change in the reading restarts
/// the wait; until then the previous level is kept.
struct Debounce {
    stable: bool,
    candidate: bool,
    candidate_since_ms: u64,
    hold_ms: u64,
}

impl Debounce {
    /// Starts at `initial`, requiring `hold_ms` of an unchanged reading to switch.
    const fn new(initial: bool, hold_ms: u64) -> Self {
        Self {
            stable: initial,
            candidate: initial,
            candidate_since_ms: 0,
            hold_ms,
        }
    }

    /// Feeds one raw reading and returns the debounced level.
    fn update(&mut self, now_ms: u64, raw: bool) -> bool {
        if raw != self.candidate {
            self.candidate = raw;
            self.candidate_since_ms = now_ms;
        }
        if self.candidate != self.stable
            && now_ms.saturating_sub(self.candidate_since_ms) >= self.hold_ms
        {
            self.stable = self.candidate;
        }
        self.stable
    }
}

/// Reports the level that at least two of the last three readings agree on.
///
/// Used for `START_SENSE`, read once per supervisory tick (5 ms): a single-sample spike
/// or dropout is ignored, and a real change is reported on its second reading, at most
/// one tick later than the raw sample. That keeps the rising edge well inside the
/// 50-150 ms START sense window and the fall inside the 100 ms stuck-START grace.
struct Majority3 {
    samples: [bool; 3],
    next: usize,
}

impl Majority3 {
    /// Starts with all three samples at `initial`.
    const fn new(initial: bool) -> Self {
        Self {
            samples: [initial; 3],
            next: 0,
        }
    }

    /// Feeds one raw reading and returns the 2-of-3 level.
    fn update(&mut self, raw: bool) -> bool {
        self.samples[self.next] = raw;
        self.next = (self.next + 1) % 3;
        self.samples.iter().filter(|s| **s).count() >= 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK_MS: u64 = 5;

    /// The filter as the module has it, read once per tick.
    struct Inputs {
        filter: InputFilter,
        now_ms: u64,
    }

    impl Inputs {
        fn new() -> Self {
            Self {
                filter: InputFilter::new((470, 51), VbatCalibration::new([(None, None); 3])),
                now_ms: 1 << 40,
            }
        }

        fn read(&mut self, raw: RawInputs) -> InputSnapshot {
            self.now_ms += TICK_MS;
            self.filter.update(self.now_ms, raw)
        }

        fn brake(&mut self, brake_mv: u16) -> bool {
            self.read(RawInputs {
                brake_mv,
                ..RawInputs::default()
            })
            .brake
        }

        fn start(&mut self, start_mv: u16) -> bool {
            self.read(RawInputs {
                start_mv,
                ..RawInputs::default()
            })
            .start_sense
        }
    }

    #[test]
    fn the_brake_counts_as_pressed_until_it_has_read_released_for_20_ms() {
        let mut inputs = Inputs::new();
        assert_eq!(
            [0; 6].map(|mv| inputs.brake(mv)),
            [true, true, true, true, false, false]
        );
    }

    #[test]
    fn a_brake_change_counts_once_it_has_held_for_20_ms() {
        let mut inputs = Inputs::new();
        for _ in 0..6 {
            inputs.brake(0);
        }
        // 570 mV is 12 V on the wire. One reading of 0 V starts the wait again.
        let mv = [570, 570, 570, 0, 570, 570, 570, 570, 570];
        let pressed = mv.map(|mv| inputs.brake(mv));
        assert_eq!(pressed.iter().position(|p| *p), Some(8));
        // Released the same way.
        assert_eq!(
            [0; 5].map(|mv| inputs.brake(mv)),
            [true, true, true, true, false]
        );
    }

    #[test]
    fn the_start_wire_follows_two_of_the_last_three_readings() {
        let mut inputs = Inputs::new();
        let mv = [570, 0, 0, 570, 570, 0, 570, 0, 0, 0];
        assert_eq!(
            mv.map(|mv| inputs.start(mv)),
            [false, false, false, false, true, true, true, false, false, false]
        );
    }

    #[test]
    fn the_thresholds_lie_between_a_dead_wire_and_a_live_one() {
        let settled = |raw| {
            let mut inputs = Inputs::new();
            let s = [raw; 6].map(|raw| inputs.read(raw))[5];
            (s.brake, s.start_sense)
        };
        let raw = |brake_mv, start_mv| RawInputs {
            brake_mv,
            start_mv,
            vbat_mv: 0,
        };
        assert_eq!(settled(raw(249, 149)), (false, false));
        assert_eq!(settled(raw(250, 150)), (true, true));
    }

    #[test]
    fn the_battery_voltage_is_worked_out_from_the_divider_and_then_calibrated() {
        let at_pin = |vbat_mv| RawInputs {
            vbat_mv,
            ..RawInputs::default()
        };
        let mut inputs = Inputs::new();
        // 1,233 mV × 521 / 51 = 12,595.9 mV.
        assert_eq!(inputs.read(at_pin(1_233)).vbat_mv, 12_596);
        assert_eq!(inputs.read(at_pin(u16::MAX)).vbat_mv, u16::MAX);

        let reads_100_low = [11_500, 12_600, 14_400].map(|mv| (Some(mv), Some(mv + 100)));
        inputs.filter = InputFilter::new((470, 51), VbatCalibration::new(reads_100_low));
        assert_eq!(inputs.read(at_pin(1_233)).vbat_mv, 12_696);
    }
}
