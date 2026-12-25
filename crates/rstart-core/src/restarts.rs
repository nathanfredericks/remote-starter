//! Counts the crashes in a row, so that a module that crashes at every start does not try the
//! same thing for ever.
//!
//! One word of memory that keeps its value through a reset holds how many starts in a row have
//! not proved themselves. Every start adds itself. A start that has run for [`GOOD_RUN_MS`], or
//! restarts on purpose, sets the word back to [`kept_word`]`(0)`; one that crashes leaves it.
//!
//! [`RestartGate`] holds back a restart on purpose until the relay has the alerts.

/// A start that has run this long did not crash at start-up (ms).
pub const GOOD_RUN_MS: u64 = 10 * 60 * 1_000;
/// The reduced mode ends with a normal start after this long (ms).
pub const REDUCED_MODE_MS: u64 = 60 * 60 * 1_000;
/// Before a hibernate sleep or a restart, unacknowledged alerts are given this long to
/// reach the relay (ms). They stay in the flash log either way.
pub const ALERT_SETTLE_MAX_MS: u64 = 60_000;
/// This many crashes in a row bring the reduced mode.
const REDUCED_MODE_CRASHES: u32 = 3;
/// Upper half of the word. Memory that was never written, or that another image used for
/// something else, does not have it.
const TAG: u32 = 0x5253_0000;
const COUNT_MASK: u32 = 0xFFFF;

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
    /// `true` while a restart is wanted.
    pub const fn waiting(&self) -> bool {
        self.since_ms.is_some()
    }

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
    fn a_restart_waits_for_the_alerts_for_a_minute_at_most() {
        const T: u64 = 1 << 40;
        let mut gate = RestartGate::default();
        assert!(!gate.waiting());
        assert!(!gate.alerts_done(T, false));
        assert!(gate.waiting());
        assert!(
            gate.alerts_done(T + 1_000, true),
            "every alert is acknowledged"
        );
        assert!(!gate.alerts_done(T + 59_999, false), "another one came");
        assert!(gate.alerts_done(T + 60_000, false));
        // Wanted again later: the wait begins again.
        gate.clear();
        assert!(!gate.waiting());
        assert!(!gate.alerts_done(T + 70_000, false));
    }
}
