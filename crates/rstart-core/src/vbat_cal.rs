//! Calibration of the battery-voltage reading against a meter.

/// A reading further than this from the meter is a typing error, not a calibration (mV).
const MAX_CORRECTION_MV: u16 = 1_500;

/// Straight lines through three points `(what the firmware read, what the meter read)` in mV,
/// lowest voltage first.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VbatCalibration([(u16, u16); 3]);

impl VbatCalibration {
    /// Changes no reading.
    const NONE: Self = Self([(11_500, 11_500), (12_600, 12_600), (14_400, 14_400)]);

    /// Takes the points as they were set for the build, or none at all. Points that cannot be
    /// right panic, which fails the build: the firmware calls this in a `const`.
    pub const fn new(points: [(Option<u16>, Option<u16>); 3]) -> Self {
        let p = match points {
            [(None, None), (None, None), (None, None)] => return Self::NONE,
            [(Some(r1), Some(m1)), (Some(r2), Some(m2)), (Some(r3), Some(m3))] => {
                [(r1, m1), (r2, m2), (r3, m3)]
            }
            _ => panic!("set all six VBAT_CAL_* variables, or none"),
        };
        let mut i = 0;
        while i < p.len() {
            assert!(
                p[i].0.abs_diff(p[i].1) <= MAX_CORRECTION_MV,
                "a VBAT_CAL_READ*_MV and its VBAT_CAL_TRUE*_MV are too far apart"
            );
            assert!(
                i == 0 || (p[i - 1].0 < p[i].0 && p[i - 1].1 < p[i].1),
                "the VBAT_CAL_* values must rise from point 1 to point 3"
            );
            i += 1;
        }
        Self(p)
    }

    /// The true voltage for a reading in mV: on the line between points 1 and 2 up to point 2,
    /// and between points 2 and 3 above it. Each line goes on past its end point.
    pub const fn apply(&self, reading_mv: u16) -> u16 {
        let [low, middle, high] = self.0;
        let (a, b) = if reading_mv <= middle.0 {
            (low, middle)
        } else {
            (middle, high)
        };
        let rise = (reading_mv as i64 - a.0 as i64) * (b.1 as i64 - a.1 as i64);
        let out = a.1 as i64 + rise / (b.0 as i64 - a.0 as i64);
        if out < 0 {
            0
        } else if out > u16::MAX as i64 {
            u16::MAX
        } else {
            out as u16
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::panic::catch_unwind;

    use super::*;

    const UNSET: (Option<u16>, Option<u16>) = (None, None);

    fn point(read_mv: u16, meter_mv: u16) -> (Option<u16>, Option<u16>) {
        (Some(read_mv), Some(meter_mv))
    }

    #[test]
    fn a_reading_is_moved_onto_the_measured_lines() {
        let cal = VbatCalibration::new([
            point(11_900, 11_500),
            point(13_000, 12_600),
            point(14_800, 14_400),
        ]);
        for (reading_mv, true_mv) in [(12_000, 11_600), (13_000, 12_600), (15_000, 14_600)] {
            assert_eq!(cal.apply(reading_mv), true_mv);
        }
        assert_eq!(cal.apply(0), 0);
        assert_eq!(cal.apply(u16::MAX), 65_135);
    }

    #[test]
    fn without_a_calibration_a_reading_stays_as_it_is() {
        let cal = VbatCalibration::new([UNSET; 3]);
        for mv in [0, 11_600, 12_600, 14_800, u16::MAX] {
            assert_eq!(cal.apply(mv), mv);
        }
    }

    #[test]
    fn points_that_cannot_be_right_fail_the_build() {
        let good = [
            point(11_900, 11_500),
            point(13_000, 12_600),
            point(14_800, 14_400),
        ];
        for (index, bad, what) in [
            (0, (Some(11_900), None), "half a point"),
            (0, UNSET, "one point missing"),
            (0, point(11_900, 1_150), "a digit missing"),
            (1, point(13_000, 14_450), "true values that do not rise"),
            (1, point(11_800, 12_600), "readings that do not rise"),
        ] {
            let mut points = good;
            points[index] = bad;
            assert!(
                catch_unwind(|| VbatCalibration::new(points)).is_err(),
                "{what}"
            );
        }
    }
}
