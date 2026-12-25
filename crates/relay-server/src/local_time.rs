//! Local clock time: the configured one, and Halifax for the Nova Scotia price page.

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// How the local clocks stand to UTC. Daylight saving follows the North American rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    /// Minutes from UTC to local standard time.
    pub utc_offset_minutes: i32,
    /// Whether the clocks are one hour ahead from 02:00 on the second Sunday of March to 02:00
    /// on the first Sunday of November.
    pub daylight_saving: bool,
}

/// Halifax: UTC-4 (AST), or UTC-3 (ADT) in daylight saving.
pub(crate) const HALIFAX: LocalTime = LocalTime {
    utc_offset_minutes: -240,
    daylight_saving: true,
};

impl Default for LocalTime {
    fn default() -> Self {
        HALIFAX
    }
}

impl LocalTime {
    /// Local calendar day number (days since 1970-01-01) and hour of day (0 to 23).
    pub(crate) fn day_and_hour(self, unix: i64) -> (i64, u8) {
        let local = unix + self.offset_secs(unix);
        (
            local.div_euclid(86_400),
            (local.rem_euclid(86_400) / 3600) as u8,
        )
    }

    /// Seconds to add to Unix time for local time.
    fn offset_secs(self, unix: i64) -> i64 {
        let standard = i64::from(self.utc_offset_minutes) * 60;
        if !self.daylight_saving {
            return standard;
        }
        let day = unix.div_euclid(86_400);
        // Civil year of `day` (Howard Hinnant's algorithm).
        let z = day + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        let nth_sunday = |month: i64, n: i64| {
            let first = days_from_civil(y, month, 1);
            let wd = (first + 4).rem_euclid(7); // 1970-01-01 was a Thursday; Sunday = 0
            first + (7 - wd) % 7 + 7 * (n - 1)
        };
        // The clocks change at 02:00 local: standard time in March, daylight time in November.
        let dst_start = nth_sunday(3, 2) * 86_400 + 2 * 3600 - standard;
        let dst_end = nth_sunday(11, 1) * 86_400 + 3600 - standard;
        if unix >= dst_start && unix < dst_end {
            standard + 3600
        } else {
            standard
        }
    }
}

/// Unix seconds at midnight in Halifax, when the local calendar day `day` begins.
pub(crate) fn halifax_midnight(day: i64) -> i64 {
    let midnight_utc = day * 86_400;
    // The clocks change at 02:00, so what holds at 04:00 UTC holds at midnight in Halifax too.
    midnight_utc - HALIFAX.offset_secs(midnight_utc + 4 * 3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halifax_offset_follows_daylight_saving() {
        // 2026: DST starts Sunday March 8 at 06:00 UTC and ends Sunday November 1 at 05:00 UTC.
        let unix = |y: i64, m: i64, d: i64, h: i64| days_from_civil(y, m, d) * 86_400 + h * 3600;
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 3, 8, 5)),
            -4 * 3600
        );
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 3, 8, 6)),
            -3 * 3600
        );
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 10, 31, 12)),
            -3 * 3600
        );
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 11, 1, 4)),
            -3 * 3600
        );
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 11, 1, 5)),
            -4 * 3600
        );
        assert_eq!(
            LocalTime::default().offset_secs(unix(2026, 12, 15, 12)),
            -4 * 3600
        );
        // 2026-12-15 23:30 AST is the next UTC day but the same Halifax day.
        let (day, hour) = HALIFAX.day_and_hour(unix(2026, 12, 16, 3) + 1800);
        assert_eq!((day, hour), (days_from_civil(2026, 12, 15), 23));
    }

    #[test]
    fn another_offset_changes_clocks_at_02_00_local() {
        let unix = |m: i64, d: i64, h: i64| days_from_civil(2026, m, d) * 86_400 + h * 3600;
        let toronto = LocalTime {
            utc_offset_minutes: -300,
            daylight_saving: true,
        };
        assert_eq!(toronto.offset_secs(unix(3, 8, 7) - 1), -5 * 3600);
        assert_eq!(toronto.offset_secs(unix(3, 8, 7)), -4 * 3600);
        assert_eq!(toronto.offset_secs(unix(11, 1, 6) - 1), -4 * 3600);
        assert_eq!(toronto.offset_secs(unix(11, 1, 6)), -5 * 3600);
        let newfoundland = LocalTime {
            utc_offset_minutes: -210,
            daylight_saving: true,
        };
        assert_eq!(newfoundland.offset_secs(unix(7, 1, 0)), -150 * 60);
        // 2026-07-01 00:00 UTC is 20:00 the day before in Toronto's summer.
        assert_eq!(
            toronto.day_and_hour(unix(7, 1, 0)),
            (days_from_civil(2026, 6, 30), 20)
        );
    }

    #[test]
    fn without_daylight_saving_the_offset_never_changes() {
        let regina = LocalTime {
            utc_offset_minutes: -360,
            daylight_saving: false,
        };
        for day in days_from_civil(2026, 1, 1)..days_from_civil(2027, 1, 1) {
            assert_eq!(regina.offset_secs(day * 86_400), -6 * 3600);
        }
    }

    #[test]
    fn every_hour_of_ten_years_belongs_to_the_day_that_began_at_midnight() {
        for day in days_from_civil(2026, 1, 1)..days_from_civil(2036, 1, 1) {
            let (begin, end) = (halifax_midnight(day), halifax_midnight(day + 1));
            assert_eq!(HALIFAX.day_and_hour(begin), (day, 0));
            for unix in (begin..end).step_by(3600) {
                assert_eq!(HALIFAX.day_and_hour(unix).0, day, "{unix}");
            }
        }
    }
}
