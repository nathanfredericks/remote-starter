//! Wall clock: maps the monotonic millisecond clock to Unix time.
//!
//! The time comes from the relay (`Packet::TimeSync`), from GNSS UTC, or from the value saved
//! to flash before deep sleep. Until one of those arrives the wall time is unknown.

/// Where the wall clock was last set from.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClockSource {
    /// `TimeSync` from the relay over the authenticated session.
    Relay,
    /// UTC from a GNSS fix (`+CGNSINF`).
    Gnss,
    /// Saved Unix time plus the planned sleep length, after a timer wake from deep sleep.
    Restored,
}

/// Monotonic time at boot (2^40 ms, about 34.8 years). Times restored from before this boot (a
/// fix or fuel reading from flash) then map to positive values, and a 0 timestamp reads as
/// "very long ago".
pub const BOOT_BASE_MS: u64 = 1 << 40;

/// A monotonic time as people read it: milliseconds since boot.
pub const fn uptime_ms(now_ms: u64) -> u64 {
    now_ms.saturating_sub(BOOT_BASE_MS)
}

/// The seconds that alerts and records are stored with.
pub(crate) fn mono_s(now_ms: u64) -> u32 {
    u32::try_from(now_ms / 1000).unwrap_or(u32::MAX)
}

/// A GNSS time does not override a relay time set within this window.
pub const RELAY_PREFERRED_MS: u64 = 24 * 60 * 60 * 1000;

/// Earliest Unix time accepted from any source (2020-01-01T00:00:00Z).
pub const MIN_VALID_UNIX_S: u32 = 1_577_836_800;

/// Offset between the monotonic clock and Unix time, and where it came from.
#[derive(Copy, Clone, Debug, Default)]
pub struct WallClock {
    /// `unix_ms - now_ms`, or `None` while the wall time is unknown.
    offset_ms: Option<i64>,
    /// Source of the last set.
    source: Option<ClockSource>,
    /// Monotonic time of the last relay set, if any.
    last_relay_ms: Option<u64>,
}

impl WallClock {
    /// A clock with the wall time unknown.
    pub const fn new() -> Self {
        Self {
            offset_ms: None,
            source: None,
            last_relay_ms: None,
        }
    }

    /// Sets the wall time to `unix_s` at monotonic `now_ms`. Times before 2020 are ignored.
    pub fn set(&mut self, now_ms: u64, unix_s: u32, source: ClockSource) {
        if unix_s < MIN_VALID_UNIX_S {
            return;
        }
        self.offset_ms = Some(i64::from(unix_s) * 1000 - now_ms as i64);
        self.source = Some(source);
        if source == ClockSource::Relay {
            self.last_relay_ms = Some(now_ms);
        }
    }

    /// Whether a set from `source` at `now_ms` should be applied: a relay time always, a GNSS
    /// time only when no relay time was set in the last 24 h, a restored time only while the
    /// clock is unknown.
    pub fn should_accept(&self, now_ms: u64, source: ClockSource) -> bool {
        match source {
            ClockSource::Relay => true,
            ClockSource::Gnss => match self.last_relay_ms {
                Some(at) => now_ms.saturating_sub(at) >= RELAY_PREFERRED_MS,
                None => true,
            },
            ClockSource::Restored => !self.is_known(),
        }
    }

    /// Unix seconds at monotonic `now_ms`, or `None` while unknown.
    pub fn unix_s(&self, now_ms: u64) -> Option<u32> {
        let unix_ms = (now_ms as i64).checked_add(self.offset_ms?)?;
        u32::try_from(unix_ms.div_euclid(1000)).ok()
    }

    /// Converts a Unix time (normally in the past) into the monotonic domain, saturating at 0.
    /// `None` while the clock is unknown or `unix_s` is 0.
    pub fn mono_ms_for_unix(&self, unix_s: u32) -> Option<u64> {
        if unix_s == 0 {
            return None;
        }
        let mono = (i64::from(unix_s) * 1000).checked_sub(self.offset_ms?)?;
        Some(mono.max(0) as u64)
    }

    /// Whether the wall time is known.
    pub const fn is_known(&self) -> bool {
        self.offset_ms.is_some()
    }

    /// Source of the last set, if any.
    pub const fn source(&self) -> Option<ClockSource> {
        self.source
    }

    /// Whether this boot's UTC anchor should be logged now: once, and once more when a real
    /// time replaces the estimate it was first logged with. `logged_from` is the
    /// [`Self::source`] at the last one (`None` = none logged yet).
    pub fn anchor_due(&self, logged_from: Option<ClockSource>) -> bool {
        match logged_from {
            None => self.is_known(),
            Some(from) => {
                from == ClockSource::Restored && self.source() != Some(ClockSource::Restored)
            }
        }
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's days-from-civil).
const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const fn is_leap(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

const fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Parses the `+CGNSINF` UTC field (`yyyyMMddhhmmss.sss`) into Unix seconds, dropping the
/// fraction. Rejects empty, short, non-digit, out-of-range, and pre-2020 values.
pub fn utc_from_cgnsinf(field: &str) -> Option<u32> {
    let b = field.trim().as_bytes();
    if b.len() < 14 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<u32> {
        let mut v = 0u32;
        for &c in &b[from..from + len] {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + u32::from(c - b'0');
        }
        Some(v)
    };
    let (y, mo, d) = (num(0, 4)?, num(4, 2)?, num(6, 2)?);
    let (h, mi, s) = (num(8, 2)?, num(10, 2)?, num(12, 2)?);
    let rest = &b[14..];
    if !rest.is_empty() && (rest[0] != b'.' || !rest[1..].iter().all(u8::is_ascii_digit)) {
        return None;
    }
    if y < 2020 || !(1..=12).contains(&mo) || d == 0 || d > days_in_month(y, mo) {
        return None;
    }
    if h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let secs = days_from_civil(i64::from(y), mo, d) * 86_400
        + i64::from(h) * 3600
        + i64::from(mi) * 60
        + i64::from(s.min(59));
    u32::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 1 << 40;

    #[test]
    fn parses_known_times() {
        assert_eq!(utc_from_cgnsinf("20200101000000.000"), Some(1_577_836_800));
        assert_eq!(utc_from_cgnsinf("20261211153000.000"), Some(1_797_003_000));
        assert_eq!(utc_from_cgnsinf("20261231235959"), Some(1_798_761_599));
        assert_eq!(utc_from_cgnsinf("20270101000000.5"), Some(1_798_761_600));
    }

    #[test]
    fn handles_leap_day() {
        let feb28 = utc_from_cgnsinf("20280228000000.000").unwrap();
        let feb29 = utc_from_cgnsinf("20280229000000.000").unwrap();
        let mar1 = utc_from_cgnsinf("20280301000000.000").unwrap();
        assert_eq!(feb29, 1_835_395_200);
        assert_eq!(feb29 - feb28, 86_400);
        assert_eq!(mar1 - feb29, 86_400);
        assert_eq!(utc_from_cgnsinf("20270229000000.000"), None);
        assert_eq!(utc_from_cgnsinf("21000229000000.000"), None);
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "2026",
            "2026121115300",
            "2026121115300x",
            "20261311153000",
            "20261200153000",
            "20261131153000",
            "20261211243000",
            "20261211156000",
            "20191231235959.000",
            "20261211153000,000",
            "20261211153000.0a0",
            "-2026121115300",
        ] {
            assert_eq!(utc_from_cgnsinf(bad), None, "{bad}");
        }
    }

    #[test]
    fn set_and_read_back_with_large_base() {
        let mut c = WallClock::new();
        assert!(!c.is_known());
        assert_eq!(c.unix_s(BASE), None);
        assert_eq!(c.mono_ms_for_unix(1_797_000_000), None);
        c.set(BASE + 5_000, 1_797_000_000, ClockSource::Relay);
        assert!(c.is_known());
        assert_eq!(c.source(), Some(ClockSource::Relay));
        assert_eq!(c.unix_s(BASE + 5_000), Some(1_797_000_000));
        assert_eq!(c.unix_s(BASE + 65_999), Some(1_797_000_060));
        // A time one hour before the set maps one hour back on the monotonic clock.
        assert_eq!(
            c.mono_ms_for_unix(1_797_000_000 - 3600),
            Some(BASE + 5_000 - 3_600_000)
        );
        // Before the monotonic epoch saturates at 0.
        let mut early = WallClock::new();
        early.set(5_000, 1_797_000_000, ClockSource::Gnss);
        assert_eq!(early.mono_ms_for_unix(1_797_000_000 - 3600), Some(0));
        assert_eq!(c.mono_ms_for_unix(0), None);
    }

    #[test]
    fn ignores_pre_2020_times() {
        let mut c = WallClock::new();
        c.set(BASE, 1000, ClockSource::Relay);
        assert!(!c.is_known());
    }

    #[test]
    fn gnss_does_not_override_recent_relay() {
        let mut c = WallClock::new();
        assert!(c.should_accept(BASE, ClockSource::Gnss));
        assert!(c.should_accept(BASE, ClockSource::Restored));
        c.set(BASE, 1_797_000_000, ClockSource::Relay);
        assert!(!c.should_accept(BASE + 60_000, ClockSource::Gnss));
        assert!(!c.should_accept(BASE + RELAY_PREFERRED_MS - 1, ClockSource::Gnss));
        assert!(c.should_accept(BASE + RELAY_PREFERRED_MS, ClockSource::Gnss));
        assert!(c.should_accept(BASE + 60_000, ClockSource::Relay));
        assert!(!c.should_accept(BASE + 60_000, ClockSource::Restored));
    }

    #[test]
    fn gnss_set_keeps_relay_preference_window() {
        let mut c = WallClock::new();
        c.set(BASE, 1_797_000_000, ClockSource::Gnss);
        assert_eq!(c.source(), Some(ClockSource::Gnss));
        assert!(c.should_accept(BASE + 1000, ClockSource::Gnss));
        c.set(BASE + 1000, 1_797_000_001, ClockSource::Relay);
        assert!(!c.should_accept(BASE + 2000, ClockSource::Gnss));
    }

    #[test]
    fn an_estimated_anchor_is_logged_again_once_the_time_is_real() {
        let mut c = WallClock::new();
        assert!(!c.anchor_due(None), "time unknown");
        c.set(BASE, 1_797_000_000, ClockSource::Restored);
        assert!(c.anchor_due(None));
        assert!(!c.anchor_due(Some(ClockSource::Restored)));
        c.set(BASE + 1000, 1_797_000_100, ClockSource::Relay);
        assert!(c.anchor_due(Some(ClockSource::Restored)));
        // A real time stays; the relay time that comes with every keepalive is no reason for
        // another anchor.
        c.set(BASE + 2000, 1_797_000_101, ClockSource::Relay);
        assert!(!c.anchor_due(Some(ClockSource::Relay)));
        assert!(!c.anchor_due(Some(ClockSource::Gnss)));
    }
}
