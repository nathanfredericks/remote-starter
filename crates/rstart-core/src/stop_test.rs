//! Scores the stop-path tests of the firmware's test builds: does one way of
//! switching the outputs off, used alone, end START?

/// KILL is sent this long after START-on.
const KILL_AFTER_START_MS: u64 = 1_000;
/// A stop that has not acted this long after START-on has failed, and the other path is used.
const FALLBACK_MS: u64 = 5_000;

/// The way to switch the outputs off that is tested.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StopPath {
    /// KILL, sent [`KILL_AFTER_START_MS`] after START-on.
    Kill,
    /// The heartbeat, stopped at START-on.
    Heartbeat,
}

impl StopPath {
    /// When the stop comes, from START-on (ms).
    const fn stop_after_ms(self) -> u64 {
        match self {
            Self::Kill => KILL_AFTER_START_MS,
            Self::Heartbeat => 0,
        }
    }

    /// The longest the stop may take to end START (ms), the pass limits in docs/checks.md, "The
    /// three runs".
    const fn limit_ms(self) -> u64 {
        match self {
            Self::Kill => 1_000,
            Self::Heartbeat => 3_500,
        }
    }
}

/// What the firmware must do now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StopTestStep {
    /// Use this path to switch the outputs off, and no other.
    Stop(StopPath),
    /// Print the result, make both paths work again and end the session.
    Over(Verdict),
}

/// The result of a test, `after_ms` after the stop.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The stop ended START in time.
    Pass { after_ms: u64 },
    /// The stop ended START, but later than it may.
    TooSlow { after_ms: u64 },
    /// START is still on.
    Fail { after_ms: u64 },
    /// The supervisor switched START off before the stop was seen to act, so the START wire
    /// says nothing about the stop.
    StartReleased { after_ms: u64 },
    /// The session ended before the stop was used.
    NotTested,
}

/// Tests one stop path in every session.
pub struct StopTest {
    path: StopPath,
    phase: Phase,
}

enum Phase {
    NoSession,
    BeforeStart,
    /// START is on and the stop is still to come.
    StartOn {
        start_ms: u64,
    },
    /// The stop was used. `live`: the START wire has read high, so it can be seen to die.
    Stopping {
        start_ms: u64,
        stop_ms: u64,
        live: bool,
    },
    /// The verdict has been given and the session is not over yet.
    Over,
}

impl StopTest {
    pub const fn new(path: StopPath) -> Self {
        Self {
            path,
            phase: Phase::NoSession,
        }
    }

    /// The heartbeat is stopped, and its verdict is still to come.
    pub fn is_timing_heartbeat(&self) -> bool {
        self.path == StopPath::Heartbeat && matches!(self.phase, Phase::Stopping { .. })
    }

    /// Call on every tick. `start_on` is what the supervisor commands, `wire_high` the START
    /// wire on the car side of the relays.
    pub fn update(
        &mut self,
        now_ms: u64,
        in_session: bool,
        start_on: bool,
        wire_high: bool,
    ) -> Option<StopTestStep> {
        if matches!(self.phase, Phase::NoSession) && in_session {
            self.phase = Phase::BeforeStart;
        }
        if matches!(self.phase, Phase::BeforeStart) && start_on {
            self.phase = Phase::StartOn { start_ms: now_ms };
        }
        let verdict = match self.phase {
            Phase::BeforeStart | Phase::StartOn { .. } if !in_session => Verdict::NotTested,
            Phase::StartOn { start_ms }
                if now_ms.saturating_sub(start_ms) >= self.path.stop_after_ms() =>
            {
                self.phase = Phase::Stopping {
                    start_ms,
                    stop_ms: now_ms,
                    live: wire_high,
                };
                return Some(StopTestStep::Stop(self.path));
            }
            Phase::Stopping {
                start_ms,
                stop_ms,
                live,
            } => {
                let after_ms = now_ms.saturating_sub(stop_ms);
                let in_time = after_ms <= self.path.limit_ms();
                // The crank cap may release START first. A wire that is still high after the
                // limit is a failure all the same.
                let gave_up =
                    now_ms.saturating_sub(start_ms) >= FALLBACK_MS || (!start_on && !in_time);
                if wire_high && gave_up {
                    Verdict::Fail { after_ms }
                } else if !start_on {
                    Verdict::StartReleased { after_ms }
                } else if live && !wire_high && in_time {
                    Verdict::Pass { after_ms }
                } else if live && !wire_high {
                    Verdict::TooSlow { after_ms }
                } else {
                    self.phase = Phase::Stopping {
                        start_ms,
                        stop_ms,
                        live: live || wire_high,
                    };
                    return None;
                }
            }
            Phase::Over if !in_session => {
                self.phase = Phase::NoSession;
                return None;
            }
            _ => return None,
        };
        self.phase = Phase::Over;
        Some(StopTestStep::Over(verdict))
    }
}

#[cfg(test)]
mod tests {
    use core::ops::Range;

    use super::*;

    const NEVER: u64 = u64::MAX;
    const TICK_MS: u64 = 5;

    /// One START, turned on at 0 ms.
    struct Start {
        /// The START wire reads high during this time.
        wire_high: Range<u64>,
        /// The supervisor commands START until then.
        released_ms: u64,
        /// The session ends then, and START with it.
        session_ends_ms: u64,
    }

    impl Default for Start {
        fn default() -> Self {
            Self {
                wire_high: 20..NEVER,
                released_ms: NEVER,
                session_ends_ms: NEVER,
            }
        }
    }

    /// When the stop was used, and the verdict. At most one of each is asked for.
    fn test(path: StopPath, start: Start) -> (Option<u64>, Option<Verdict>) {
        let mut test = StopTest::new(path);
        let (mut stopped_ms, mut verdict) = (None, None);
        for now_ms in (0..10_000).step_by(TICK_MS as usize) {
            let in_session = now_ms < start.session_ends_ms;
            let start_on = in_session && now_ms < start.released_ms;
            let wire_high = start.wire_high.contains(&now_ms);
            match test.update(now_ms, in_session, start_on, wire_high) {
                Some(StopTestStep::Stop(used)) => {
                    assert_eq!((used, stopped_ms), (path, None));
                    stopped_ms = Some(now_ms);
                }
                Some(StopTestStep::Over(v)) => {
                    assert_eq!(verdict, None);
                    verdict = Some(v);
                }
                None => {}
            }
        }
        (stopped_ms, verdict)
    }

    #[test]
    fn a_stop_that_ends_start_passes() {
        for (path, stopped_ms, after_ms) in
            [(StopPath::Kill, 1_000, 20), (StopPath::Heartbeat, 0, 2_000)]
        {
            let start = Start {
                wire_high: 20..stopped_ms + after_ms,
                ..Start::default()
            };
            assert_eq!(
                test(path, start),
                (Some(stopped_ms), Some(Verdict::Pass { after_ms }))
            );
        }
    }

    #[test]
    fn a_stop_that_takes_longer_than_the_design_allows_is_too_slow() {
        // 1 s after KILL, 3.5 s after the heartbeat stops.
        for (path, stop_ms, limit_ms) in [
            (StopPath::Kill, 1_000, 1_000),
            (StopPath::Heartbeat, 0, 3_500),
        ] {
            for (after_ms, verdict) in [
                (limit_ms, Verdict::Pass { after_ms: limit_ms }),
                (
                    limit_ms + TICK_MS,
                    Verdict::TooSlow {
                        after_ms: limit_ms + TICK_MS,
                    },
                ),
            ] {
                let start = Start {
                    wire_high: 20..stop_ms + after_ms,
                    ..Start::default()
                };
                assert_eq!(test(path, start), (Some(stop_ms), Some(verdict)));
            }
        }
    }

    #[test]
    fn a_wire_that_start_has_not_yet_reached_is_no_pass() {
        // The START wire rises a few ticks after START-on, and the stop never acts.
        let (stopped_ms, verdict) = test(StopPath::Heartbeat, Start::default());
        assert_eq!(stopped_ms, Some(0));
        assert_eq!(verdict, Some(Verdict::Fail { after_ms: 5_000 }));
    }

    #[test]
    fn a_wire_that_was_dead_before_the_stop_is_no_pass() {
        let start = Start {
            wire_high: 20..700,
            ..Start::default()
        };
        assert_eq!(test(StopPath::Kill, start), (Some(1_000), None));
    }

    #[test]
    fn a_start_released_by_the_supervisor_gets_no_pass() {
        // The 500 ms pulse: KILL is sent 1 s after START-on all the same.
        for (path, stopped_ms, after_ms) in
            [(StopPath::Kill, 1_000, 5), (StopPath::Heartbeat, 0, 500)]
        {
            let start = Start {
                wire_high: 20..510,
                released_ms: 500,
                ..Start::default()
            };
            assert_eq!(
                test(path, start),
                (Some(stopped_ms), Some(Verdict::StartReleased { after_ms }))
            );
        }
    }

    #[test]
    fn a_session_that_ends_right_after_the_stop_still_ends_the_test() {
        // The brake, before the wire is seen to die. Only a verdict makes both paths work again.
        let start = Start {
            session_ends_ms: 1_010,
            ..Start::default()
        };
        assert_eq!(
            test(StopPath::Kill, start),
            (Some(1_000), Some(Verdict::StartReleased { after_ms: 10 }))
        );
    }

    #[test]
    fn a_stop_that_does_not_act_fails_after_5_s() {
        // With and without the crank cap in the same tick.
        for session_ends_ms in [NEVER, 5_000] {
            let start = Start {
                session_ends_ms,
                ..Start::default()
            };
            assert_eq!(
                test(StopPath::Kill, start),
                (Some(1_000), Some(Verdict::Fail { after_ms: 4_000 }))
            );
        }
    }

    #[test]
    fn a_crank_cap_before_the_fallback_does_not_hide_a_stop_that_failed() {
        let capped = || Start {
            session_ends_ms: 3_000,
            ..Start::default()
        };
        assert_eq!(
            test(StopPath::Kill, capped()),
            (Some(1_000), Some(Verdict::Fail { after_ms: 2_000 }))
        );
        // The heartbeat had 0.5 s left.
        assert_eq!(
            test(StopPath::Heartbeat, capped()),
            (Some(0), Some(Verdict::StartReleased { after_ms: 3_000 }))
        );
    }

    #[test]
    fn a_session_that_ends_before_the_stop_is_not_tested() {
        // START never on (no RPM reply), on for a moment (its sense wire is open), and on until
        // the tick in which KILL was due.
        for (released_ms, session_ends_ms) in [(0, 800), (NEVER, 150), (NEVER, 1_000)] {
            let start = Start {
                released_ms,
                session_ends_ms,
                ..Start::default()
            };
            assert_eq!(
                test(StopPath::Kill, start),
                (None, Some(Verdict::NotTested))
            );
        }
    }

    #[test]
    fn the_heartbeat_is_timed_from_its_stop_to_the_verdict() {
        for (path, while_stopped) in [(StopPath::Heartbeat, true), (StopPath::Kill, false)] {
            let mut test = StopTest::new(path);
            assert!(!test.is_timing_heartbeat());
            test.update(0, true, true, true);
            test.update(1_000, true, true, true);
            assert_eq!(test.is_timing_heartbeat(), while_stopped);
            let step = test.update(1_500, true, true, false);
            assert!(matches!(
                step,
                Some(StopTestStep::Over(Verdict::Pass { .. }))
            ));
            assert!(!test.is_timing_heartbeat());
        }
    }

    #[test]
    fn every_session_is_tested_afresh() {
        let mut test = StopTest::new(StopPath::Heartbeat);
        for start_ms in [0, 30_000] {
            // Each tick: in session, START on, wire high, and what must be done.
            for (now_ms, in_session, start_on, wire_high, step) in [
                (0, true, false, false, None),
                (
                    5,
                    true,
                    true,
                    false,
                    Some(StopTestStep::Stop(StopPath::Heartbeat)),
                ),
                (30, true, true, true, None),
                (
                    2_005,
                    true,
                    true,
                    false,
                    Some(StopTestStep::Over(Verdict::Pass { after_ms: 2_000 })),
                ),
                (2_010, false, false, false, None),
                (2_015, false, false, false, None),
            ] {
                assert_eq!(
                    test.update(start_ms + now_ms, in_session, start_on, wire_high),
                    step
                );
            }
        }
    }
}
