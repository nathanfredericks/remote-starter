//! Counts the crashes in a row, so that a module that crashes at every start does not try the
//! same thing for ever.
//!
//! One word of memory that keeps its value through a reset holds how many starts in a row have
//! not proved themselves. Every start adds itself. A start that has run for [`GOOD_RUN_MS`], or
//! restarts on purpose, sets the word back to [`kept_word`]`(0)`; one that crashes leaves it.
//!
//! A second word of that memory guards the rests: [`resting_word`] stands there while the processor
//! sleeps, and [`RestHistory`] tells what a start makes of it.
//!
//! [`RestartGate`] holds back a restart on purpose until the relay has the alerts.

/// A start that has run this long did not crash at start-up (ms).
pub const GOOD_RUN_MS: u64 = 10 * 60 * 1_000;
/// The reduced mode ends with a normal start after this long (ms).
pub const REDUCED_MODE_MS: u64 = 60 * 60 * 1_000;
/// Before a hibernate sleep or a restart, unacknowledged alerts are given this long to
/// reach the relay (ms). They stay in the flash log either way.
pub const ALERT_SETTLE_MAX_MS: u64 = 60_000;
/// In hibernation an alert that the relay does not have brings an attempt to connect only this long
/// after the last save, and each attempt ends with one (s).
pub const ALERT_RETRY_S: u32 = 4 * 60 * 60;
/// This many crashes in a row bring the reduced mode.
const REDUCED_MODE_CRASHES: u32 = 3;
/// Upper half of the word. Memory that was never written, or that another image used for
/// something else, does not have it.
const TAG: u32 = 0x5253_0000;
const COUNT_MASK: u32 = 0xFFFF;

/// Upper half of the second word during a sleep. The lower half is the version of the image.
const RESTING_TAG: u32 = 0x5254_0000;
/// The same after a sleep that did not end as it should.
const NO_REST_TAG: u32 = 0x4E52_0000;

/// How many starts in a row have crashed, from the word the last start left and whether that
/// start ended by a watchdog or a software reset. Any other reset begins afresh.
pub const fn crashes_in_a_row(kept: u32, crash_reset: bool) -> u32 {
    if crash_reset && kept & !COUNT_MASK == TAG {
        kept & COUNT_MASK
    } else {
        0
    }
}

/// The word to keep for `count` starts in a row that have not proved themselves.
pub const fn kept_word(count: u32) -> u32 {
    TAG | if count > COUNT_MASK {
        COUNT_MASK
    } else {
        count
    }
}

/// The word to keep while the processor sleeps. It is 0 at any other time.
pub const fn resting_word(version: u32) -> u32 {
    RESTING_TAG | (version & COUNT_MASK)
}

/// Whether this image has slept well since the module got its power.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RestHistory {
    Fine,
    /// The last start ended in a sleep. That is no crash for the reduced mode.
    JustFailed,
    /// An earlier start did.
    FailedBefore,
}

impl RestHistory {
    /// From the word that the last start left, and from how it ended: by the RTC watchdog, which
    /// runs only during a sleep, or because the power went or dipped. Someone who cranks the engine
    /// does that, and it says nothing against the sleep. Any other reset during a sleep does.
    pub const fn at_start(kept: u32, version: u32, rtc_watchdog: bool, power_lost: bool) -> Self {
        if rtc_watchdog || (!power_lost && kept == resting_word(version)) {
            Self::JustFailed
        } else if kept == Self::JustFailed.word(version) {
            Self::FailedBefore
        } else {
            Self::Fine
        }
    }

    /// The word to keep from this start on. Another image, or memory without power, does not
    /// have it.
    pub const fn word(self, version: u32) -> u32 {
        match self {
            Self::Fine => 0,
            Self::JustFailed | Self::FailedBefore => NO_REST_TAG | (version & COUNT_MASK),
        }
    }

    pub const fn allows_rest(self) -> bool {
        matches!(self, Self::Fine)
    }
}

/// In the reduced mode no output is switched on, the car's buses stay off and the offline log
/// stays closed ([`opens_log`]). The link and updates work, so a better image can come in.
pub const fn is_reduced(crashes: u32) -> bool {
    crashes >= REDUCED_MODE_CRASHES
}

/// Whether a start opens the offline log. One that has just rolled an update back always does:
/// the log keeps the alert about it until the relay has it, now or after the restart.
pub const fn opens_log(reduced: bool, rolled_back: bool) -> bool {
    !reduced || rolled_back
}

/// A restart that is wanted, for a staged update, a rollback or the end of the reduced mode, and
/// since when it has waited.
#[derive(Default)]
pub struct RestartGate {
    since_ms: Option<u64>,
}

impl RestartGate {
    /// No restart is wanted any more.
    pub fn clear(&mut self) {
        self.since_ms = None;
    }

    /// A restart is wanted; the wait begins with the first call. `true` once every alert is
    /// acknowledged (`settled`) or has had its time ([`ALERT_SETTLE_MAX_MS`]).
    pub fn alerts_done(&mut self, now_ms: u64, settled: bool) -> bool {
        let since_ms = *self.since_ms.get_or_insert(now_ms);
        settled || now_ms.saturating_sub(since_ms) >= ALERT_SETTLE_MAX_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The module's memory: what each start leaves for the next one.
    struct Module(u32);

    impl Module {
        /// A start after a reset; returns the crashes in a row it finds.
        fn start(&mut self, crash_reset: bool) -> u32 {
            let crashes = crashes_in_a_row(self.0, crash_reset);
            self.0 = kept_word(crashes + 1);
            crashes
        }

        fn ran_well(&mut self) {
            self.0 = kept_word(0);
        }
    }

    #[test]
    fn three_crashes_in_a_row_bring_the_reduced_mode() {
        let mut module = Module(0);
        assert_eq!(module.start(false), 0);
        for (crashes, reduced) in [(1, false), (2, false), (3, true), (4, true)] {
            assert_eq!(module.start(true), crashes);
            assert_eq!(is_reduced(crashes), reduced, "{crashes} crashes");
        }
        assert_eq!(module.start(false), 0, "power-up");
    }

    #[test]
    fn crashes_with_good_runs_between_them_never_add_up() {
        let mut module = Module(0);
        module.start(false);
        for _ in 0..10 {
            module.ran_well();
            assert_eq!(module.start(true), 0);
            assert_eq!(module.start(true), 1);
        }
    }

    #[test]
    fn memory_that_was_never_written_counts_as_nothing() {
        // The first start of an update that brings this count: the old image left anything here.
        for kept in [0, 7, 0xFFFF_FFFF, 0xDEAD_BEEF] {
            assert_eq!(crashes_in_a_row(kept, true), 0, "{kept:#x}");
        }
        assert_eq!(crashes_in_a_row(kept_word(u32::MAX), true), COUNT_MASK);
    }

    #[test]
    fn after_a_sleep_that_did_not_end_no_start_of_that_image_rests() {
        const V: u32 = 7;
        let start = |kept, rtc_watchdog, power_lost| {
            let history = RestHistory::at_start(kept, V, rtc_watchdog, power_lost);
            (history, history.word(V))
        };
        assert_eq!(start(0, false, false), (RestHistory::Fine, 0));
        assert_eq!(start(0, false, true), (RestHistory::Fine, 0));

        // The RTC watchdog, also without the word, or any other reset during the sleep.
        for (kept, rtc_watchdog) in [(resting_word(V), true), (0, true), (resting_word(V), false)] {
            let (history, word) = start(kept, rtc_watchdog, false);
            assert_eq!(history, RestHistory::JustFailed);
            assert!(!history.allows_rest());
            // Later starts, whatever ended the one before.
            for power_lost in [false, true] {
                let later = start(word, false, power_lost);
                assert_eq!(later, (RestHistory::FailedBefore, word));
                assert!(!later.0.allows_rest());
            }
            let updated = RestHistory::at_start(word, V + 1, false, false);
            assert!(updated.allows_rest(), "an update may try again");
        }
    }

    #[test]
    fn a_voltage_dip_during_a_sleep_does_not_end_the_rests() {
        let history = RestHistory::at_start(resting_word(7), 7, false, true);
        assert_eq!((history, history.word(7)), (RestHistory::Fine, 0));
    }

    #[test]
    fn a_restart_waits_for_the_alerts_for_a_minute_at_most() {
        const T: u64 = 1 << 40;
        let mut gate = RestartGate::default();
        assert!(!gate.alerts_done(T, false));
        assert!(
            gate.alerts_done(T + 1_000, true),
            "every alert is acknowledged"
        );
        assert!(!gate.alerts_done(T + 59_999, false), "another one came");
        assert!(gate.alerts_done(T + 60_000, false));
        // Wanted again later: the wait begins again.
        gate.clear();
        assert!(!gate.alerts_done(T + 70_000, false));
    }
}
