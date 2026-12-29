//! When the Wi-Fi radio of a development build is on. It takes current all the time, so it is on
//! only while the car is parked, and not for ever.

/// The longest search for the network, and for the relay behind it (ms).
const SEARCH_MS: u64 = 3 * 60_000;
/// The radio's rests after the first, second and every later search without success (ms).
const RESTS_MS: [u64; 3] = [2 * 60_000, 10 * 60_000, 30 * 60_000];
/// The longest time after a key drive that the radio is used (ms): 7 days.
const LONGEST_PARK_MS: u64 = 7 * 24 * 60 * 60_000;
/// The radio stays off once the battery at rest reads below this (mV).
const LOWEST_REST_MV: u16 = 12_250;

/// What [`ParkedRadioPolicy::is_wanted`] judges.
#[derive(Clone, Copy, Debug)]
pub struct ParkedRadioFacts {
    /// The owner drives on the key.
    pub driving: bool,
    /// A remote start or run is in progress.
    pub in_session: bool,
    /// The relay is connected over Wi-Fi.
    pub connected: bool,
    /// The battery's voltage after a long rest. `None` until it has rested for long enough.
    pub rested_mv: Option<u16>,
    /// The battery was too low for a start, now or before the last reset.
    pub start_locked_out: bool,
}

#[derive(Clone, Copy)]
enum Phase {
    Search { since_ms: u64 },
    Connected,
    Rest { until_ms: u64 },
}

/// Searches after parking, after a remote run and at boot, and then less and less often. Only a key
/// drive ends the time off after a long park or with a low battery.
pub struct ParkedRadioPolicy {
    phase: Phase,
    /// Searches without success in a row.
    failures: usize,
    /// The end of the last key drive, or the boot.
    parked_since_ms: u64,
    off_until_drive: bool,
}

impl ParkedRadioPolicy {
    /// `woke_from_sleep`: the module had gone to a deep sleep for a nearly empty battery.
    pub const fn new(now_ms: u64, woke_from_sleep: bool) -> Self {
        Self {
            phase: Phase::Search { since_ms: now_ms },
            failures: 0,
            parked_since_ms: now_ms,
            off_until_drive: woke_from_sleep,
        }
    }

    /// For every pass of the main loop: whether the radio should be on.
    pub fn is_wanted(&mut self, now_ms: u64, facts: ParkedRadioFacts) -> bool {
        if facts.driving {
            *self = Self::new(now_ms, false);
            return false;
        }
        let low = facts.start_locked_out || facts.rested_mv.is_some_and(|mv| mv < LOWEST_REST_MV);
        let long_parked = now_ms.saturating_sub(self.parked_since_ms) >= LONGEST_PARK_MS;
        self.off_until_drive |= low || long_parked;
        if self.off_until_drive {
            return false;
        }
        if facts.in_session {
            // A search begins with the end of the run. During it none gives up: a stop may follow.
            self.search(now_ms);
        } else if facts.connected {
            self.phase = Phase::Connected;
        }
        match self.phase {
            Phase::Connected if !facts.connected => self.search(now_ms),
            Phase::Search { since_ms } if now_ms.saturating_sub(since_ms) >= SEARCH_MS => {
                let rest_ms = RESTS_MS[self.failures.min(RESTS_MS.len() - 1)];
                self.failures += 1;
                let until_ms = now_ms.saturating_add(rest_ms);
                self.phase = Phase::Rest { until_ms };
            }
            Phase::Rest { until_ms } if now_ms >= until_ms => {
                self.phase = Phase::Search { since_ms: now_ms };
            }
            _ => {}
        }
        !matches!(self.phase, Phase::Rest { .. })
    }

    /// Begins the searches afresh.
    fn search(&mut self, now_ms: u64) {
        self.phase = Phase::Search { since_ms: now_ms };
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    const MINUTE_MS: u64 = 60_000;
    const HOUR_MS: u64 = 60 * MINUTE_MS;
    const DAY_MS: u64 = 24 * HOUR_MS;
    const PARKED: ParkedRadioFacts = ParkedRadioFacts {
        driving: false,
        in_session: false,
        connected: false,
        rested_mv: None,
        start_locked_out: false,
    };
    const CONNECTED: ParkedRadioFacts = ParkedRadioFacts {
        connected: true,
        ..PARKED
    };
    const DRIVING: ParkedRadioFacts = ParkedRadioFacts {
        driving: true,
        ..PARKED
    };
    const REMOTE_RUN: ParkedRadioFacts = ParkedRadioFacts {
        in_session: true,
        ..PARKED
    };

    /// The minutes from `from` to `to` at which the radio is switched.
    fn switches(
        policy: &mut ParkedRadioPolicy,
        from: u64,
        to: u64,
        facts: ParkedRadioFacts,
    ) -> Vec<(u64, bool)> {
        let mut seen = Vec::new();
        for minute in from..to {
            let on = policy.is_wanted(minute * MINUTE_MS, facts);
            if seen.last().is_none_or(|&(_, was_on)| was_on != on) {
                seen.push((minute, on));
            }
        }
        seen
    }

    #[test]
    fn a_search_without_success_is_repeated_less_and_less_often() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        let expected = [
            (0, true),
            (3, false),
            (5, true),
            (8, false),
            (18, true),
            (21, false),
            (51, true),
            (54, false),
            (84, true),
            (87, false),
        ];
        assert_eq!(switches(&mut policy, 0, 100, PARKED), expected);
    }

    #[test]
    fn the_radio_is_off_while_driving_and_searches_afresh_after_it() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        switches(&mut policy, 0, 60, PARKED);
        assert_eq!(switches(&mut policy, 60, 90, DRIVING), [(60, false)]);
        let after = switches(&mut policy, 90, 96, PARKED);
        assert_eq!(after, [(90, true), (92, false), (94, true)]);
    }

    #[test]
    fn a_lost_network_is_searched_for_at_once_and_from_the_start_of_the_schedule() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        switches(&mut policy, 0, 19, PARKED);
        assert_eq!(switches(&mut policy, 19, 100, CONNECTED), [(19, true)]);
        let after = switches(&mut policy, 100, 106, PARKED);
        assert_eq!(after, [(100, true), (103, false), (105, true)]);
    }

    #[test]
    fn a_remote_run_never_gives_up_and_a_search_follows_it() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        assert_eq!(switches(&mut policy, 0, 60, REMOTE_RUN), [(0, true)]);
        let after = switches(&mut policy, 60, 65, PARKED);
        assert_eq!(after, [(60, true), (62, false), (64, true)]);
    }

    #[test]
    fn seven_days_after_a_drive_the_radio_is_off_until_the_next_one() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        assert!(!policy.is_wanted(DAY_MS, DRIVING));
        assert!(policy.is_wanted(8 * DAY_MS - 1, CONNECTED));
        assert!(!policy.is_wanted(8 * DAY_MS, CONNECTED));
        assert!(!policy.is_wanted(9 * DAY_MS, REMOTE_RUN));
        assert!(!policy.is_wanted(9 * DAY_MS, PARKED));
        assert!(!policy.is_wanted(10 * DAY_MS, DRIVING));
        assert!(policy.is_wanted(10 * DAY_MS + 1, PARKED));
    }

    #[test]
    fn a_remote_run_does_not_begin_the_seven_days_again() {
        let mut policy = ParkedRadioPolicy::new(0, false);
        assert!(policy.is_wanted(6 * DAY_MS, REMOTE_RUN));
        assert!(policy.is_wanted(6 * DAY_MS + HOUR_MS, CONNECTED));
        assert!(!policy.is_wanted(7 * DAY_MS, CONNECTED));
    }

    #[test]
    fn a_low_battery_keeps_the_radio_off_until_the_next_drive() {
        let reads = |mv| ParkedRadioFacts {
            rested_mv: Some(mv),
            ..CONNECTED
        };
        let locked_out = ParkedRadioFacts {
            start_locked_out: true,
            ..PARKED
        };
        // 0: a broken sense wire.
        for low in [reads(12_249), reads(0), locked_out] {
            let mut policy = ParkedRadioPolicy::new(0, false);
            assert!(policy.is_wanted(0, reads(12_250)));
            assert!(!policy.is_wanted(1, low));
            assert!(!policy.is_wanted(2, reads(12_700)));
            assert!(!policy.is_wanted(3, DRIVING));
            assert!(policy.is_wanted(4, PARKED));
        }
    }

    #[test]
    fn a_wake_from_the_deep_sleep_does_not_switch_the_radio_on() {
        let mut policy = ParkedRadioPolicy::new(0, true);
        assert_eq!(switches(&mut policy, 0, 600, PARKED), [(0, false)]);
        assert!(!policy.is_wanted(600 * MINUTE_MS, DRIVING));
        assert!(policy.is_wanted(601 * MINUTE_MS, PARKED));
    }
}
