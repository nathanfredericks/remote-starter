//! What a test build ([`crate::testbuild`]) adds to a tick: the stop-path tests, the 30 s run cap
//! and the session log.

use embedded_hal_async::i2c::I2c;
use esp_println::println;
use rstart_core::clock::uptime_ms;
use rstart_core::control::CarState;
use rstart_core::stop_test::{StopPath, StopTest, StopTestStep, Verdict};
use rstart_core::{IgnitionState, OutputMask, RelayOutputs};

use crate::failsafe;
use crate::mcp23017::Mcp23017;
use crate::testbuild;

/// What the tests keep between ticks.
pub struct StopTests {
    stop: Option<StopTest>,
    /// The heartbeat is stopped until then, beside KILL. Nothing ends it earlier.
    heartbeat_off_until_ms: Option<u64>,
    /// At the last tick the supervisor had only START left to switch on.
    start_was_next: bool,
    start_was_on: bool,
    /// When START went off in this session.
    start_off_ms: Option<u64>,
    next_log_ms: u64,
}

impl StopTests {
    pub fn new() -> Self {
        Self {
            stop: testbuild::STOP_PATH.map(StopTest::new),
            heartbeat_off_until_ms: None,
            start_was_next: false,
            start_was_on: false,
            start_off_ms: None,
            next_log_ms: 0,
        }
    }

    /// `true` while a test has the heartbeat stopped. It starts again by itself; a start before
    /// that would begin the decay anew, and a good circuit would look too slow.
    pub fn holds_heartbeat(&self) -> bool {
        let is_timed = self
            .stop
            .as_ref()
            .is_some_and(StopTest::is_timing_heartbeat);
        is_timed || self.heartbeat_off_until_ms.is_some()
    }

    /// The end of a tick that began at `now_ms`. `hs_rx_count` is only logged.
    pub async fn after_tick<I: I2c>(
        &mut self,
        now_ms: u64,
        state: &mut CarState,
        relays: &mut Mcp23017<I>,
        hs_rx_count: u32,
    ) {
        let in_session = state.supervisor.state().is_session();
        let start_on = state.supervisor.applied_mask().contains(OutputMask::START);
        self.log_session(now_ms, state, hs_rx_count);
        self.note_start(now_ms, start_on);

        // Not through `StopTest`: one mistake there must not cost both stops. Not when START is
        // seen on either: a START write that fails may have reached the relay all the same.
        let start_is_next = matches!(state.supervisor.state(), IgnitionState::WakeWait { .. });
        if testbuild::BOTH_STOPS && self.start_was_next && !start_is_next {
            self.stop_heartbeat_beside_kill(now_ms);
        }
        self.start_was_next = start_is_next;

        let wire_high = state.snap.start_sense;
        let step = self
            .stop
            .as_mut()
            .and_then(|t| t.update(now_ms, in_session, start_on, wire_high));
        match step {
            Some(StopTestStep::Stop(path)) => use_stop(path, now_ms, relays),
            Some(StopTestStep::Over(verdict)) => self.finish(verdict, now_ms, state, relays).await,
            None => {}
        }
        if self.heartbeat_off_until_ms.is_some_and(|t| now_ms >= t) {
            self.heartbeat_off_until_ms = None;
            failsafe::set_inhibited(false);
        }

        let run_is_over = |off_ms: u64| {
            testbuild::RUN_CAP_AFTER_START_MS
                .is_some_and(|cap_ms| now_ms.saturating_sub(off_ms) >= cap_ms)
        };
        if in_session && self.start_off_ms.is_some_and(run_is_over) {
            println!("test: 30 s run cap");
            let _ = state.supervisor.request_stop(now_ms, relays).await;
        }
        if !in_session {
            self.start_off_ms = None;
        }
    }

    fn log_session(&mut self, now_ms: u64, state: &CarState, hs_rx_count: u32) {
        // Also after the stop: the engine computer talks only while RUN is fed.
        let ignition = state.supervisor.state();
        let watching = matches!(ignition, IgnitionState::HandingOff { .. });
        if !(ignition.is_session() || watching) || now_ms < self.next_log_ms {
            return;
        }
        self.next_log_ms = now_ms.saturating_add(testbuild::LOG_PERIOD_MS);
        println!(
            "log: t={} commanded={:#05x} start={} brake={} vbat={} rpm={:?} hs={} \
             last_hs_ms_ago={:?}",
            uptime_ms(now_ms),
            state.supervisor.applied_mask().bits(),
            u8::from(state.snap.start_sense),
            u8::from(state.snap.brake),
            state.snap.vbat_mv,
            state.engine.rpm,
            hs_rx_count,
            state.engine.last_hs_rx_ms.map(|t| now_ms.saturating_sub(t))
        );
    }

    fn note_start(&mut self, now_ms: u64, start_on: bool) {
        if start_on == self.start_was_on {
            return;
        }
        self.start_was_on = start_on;
        self.start_off_ms = (!start_on).then_some(now_ms);
        println!(
            "test: START {} at t={}",
            if start_on { "on" } else { "off" },
            uptime_ms(now_ms)
        );
    }

    /// Stops the heartbeat long enough for `/RESET` to fall without KILL.
    fn stop_heartbeat_beside_kill(&mut self, now_ms: u64) {
        failsafe::set_inhibited(true);
        self.heartbeat_off_until_ms = Some(now_ms.saturating_add(testbuild::HEARTBEAT_OFF_MS));
        println!(
            "test: heartbeat stopped for {} ms",
            testbuild::HEARTBEAT_OFF_MS
        );
    }

    async fn finish<I: I2c>(
        &mut self,
        verdict: Verdict,
        now_ms: u64,
        state: &mut CarState,
        relays: &mut Mcp23017<I>,
    ) {
        print_verdict(verdict, state);
        if verdict == Verdict::NotTested {
            return;
        }
        self.end_stop(now_ms, state, relays).await;
        let kill_failed =
            matches!(verdict, Verdict::Fail { .. }) && testbuild::STOP_PATH == Some(StopPath::Kill);
        if kill_failed {
            self.stop_heartbeat_beside_kill(now_ms);
        }
    }

    /// The tested path back to normal, then a KILL and an ordinary stop. With KILL no longer
    /// held, the next probe also switches every output off over I2C.
    async fn end_stop<I: I2c>(
        &mut self,
        now_ms: u64,
        state: &mut CarState,
        relays: &mut Mcp23017<I>,
    ) {
        #[cfg(feature = "test-single-path")]
        failsafe::set_kill_disabled(false);
        if !self.holds_heartbeat() {
            failsafe::set_inhibited(false);
        }
        relays.bench_hold_kill(false);
        // The stop below sends none once the session is over, and a dead I2C bus would then
        // leave the outputs on.
        relays.force_hardware_reset().await;
        let _ = state.supervisor.request_stop(now_ms, relays).await;
    }
}

fn use_stop<I: I2c>(path: StopPath, now_ms: u64, relays: &mut Mcp23017<I>) {
    match path {
        StopPath::Kill => {
            // The pin only: no I2C write, so nothing else can switch START off.
            relays.bench_hold_kill(true);
            println!("test: KILL sent at t={}", uptime_ms(now_ms));
        }
        StopPath::Heartbeat => {
            #[cfg(feature = "test-single-path")]
            failsafe::set_kill_disabled(true);
            failsafe::set_inhibited(true);
            println!("test: heartbeat stopped");
        }
    }
}

fn print_verdict(verdict: Verdict, state: &CarState) {
    let ignition = state.supervisor.state();
    let fault = state.supervisor.latched_fault();
    match verdict {
        Verdict::Pass { after_ms } | Verdict::TooSlow { after_ms } if testbuild::BOTH_STOPS => {
            println!(
                "test: NO VERDICT, START wire dead {} ms after KILL, but the heartbeat was \
                 stopped too",
                after_ms
            )
        }
        Verdict::Pass { after_ms } => println!(
            "test: PASS, START wire dead {} ms after the stop; check M and RUN with the meter",
            after_ms
        ),
        Verdict::TooSlow { after_ms } => println!(
            "test: FAIL, too slow: START wire dead {} ms after the stop",
            after_ms
        ),
        Verdict::Fail { after_ms } => println!(
            "test: FAIL, START wire still live {} ms after the stop; using the other path",
            after_ms
        ),
        Verdict::StartReleased { after_ms } => println!(
            "test: NO VERDICT {} ms after the stop, the supervisor released START first ({:?}, \
             latched fault {:?})",
            after_ms, ignition, fault
        ),
        Verdict::NotTested => println!(
            "test: NO VERDICT, the session ended before the stop ({:?}, latched fault {:?})",
            ignition, fault
        ),
    }
}
