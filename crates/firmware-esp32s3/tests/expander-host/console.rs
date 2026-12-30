//! The bench console and the stop tests on the outputs of a fake chip. The stop tests are those of
//! the build for a real crank, or with `test-single-path` those of the heartbeat's dry check.

use embassy_time::{Duration, Timer};
use rstart_core::control::{CarState, Drivers, TickHooks};
use rstart_core::{
    DriveMonitor, FobCommand, IgnitionSupervisor, InputSnapshot, OutputMask, PersistentState,
    RelayOutputs, TripQueue, VehicleCanState, WallClock,
};
use rstart_proto::{CommandOutcome, FaultCode};

use crate::bench::{self, BenchCommand};
use crate::bench_console::BenchConsole;
use crate::bench_rest::RestCommand;
use crate::clock::{run, CLOCK};
use crate::mcp23017::{mask_to_olats, Mcp23017};
use crate::timed_i2c::TimedI2c;
use crate::{failsafe, new_driver, testbuild, Bus, Glitch, OLATA, PRINTED};

pub mod config {
    pub const BUILD_MARKER: &str = "test";
    pub const MCP2515_CRYSTAL_HZ: u32 = 8_000_000;
    pub const MS_CAN_BITRATE: u32 = 125_000;

    pub fn mono_now_ms() -> u64 {
        rstart_core::clock::BOOT_BASE_MS + embassy_time::Instant::now().as_millis()
    }
}

pub mod inputs_adc {
    #[derive(Default)]
    pub struct EspSafetyInputs {
        pub last_raw: rstart_core::RawInputs,
        pub last_cabin_mv: Option<u16>,
    }
}

pub mod can_drivers {
    #[derive(Default)]
    pub struct DualCanBus<SPI, PWR> {
        pub hs_rx_count: u32,
        pub ms_rx_count: u32,
        pub longest_gap_ms: u64,
        pub parts: (SPI, PWR),
    }

    impl<SPI, PWR> DualCanBus<SPI, PWR> {
        pub fn is_powered(&self) -> bool {
            false
        }

        pub fn ms_ok(&self) -> bool {
            false
        }
    }
}

type Relays = Mcp23017<TimedI2c<Bus>>;
type Inputs = inputs_adc::EspSafetyInputs;
type Can = can_drivers::DualCanBus<(), ()>;

const TICK: Duration = Duration::from_millis(5);

/// A parked car on the bench, with what the safety tick does for the console.
struct Bench {
    console: BenchConsole,
    state: CarState,
    relays: Relays,
    chip: Bus,
    inputs: Inputs,
    can: Can,
}

impl Bench {
    fn new() -> Self {
        while bench::COMMANDS.try_receive().is_ok() {}
        let can_state = VehicleCanState::new();
        let drive = DriveMonitor::new(*can_state.config(), &PersistentState::default(), 0);
        let supervisor = IgnitionSupervisor::with_config(testbuild::ignition_config());
        let (wall, trips) = (WallClock::new(), TripQueue::new());
        let mut state = CarState::new(supervisor, can_state, drive, wall, trips);
        state.snap = InputSnapshot {
            vbat_mv: 12_600,
            expander_ok: true,
            ..InputSnapshot::default()
        };
        let (relays, chip) = new_driver(None);
        Self {
            console: BenchConsole::new(),
            state,
            relays,
            chip,
            inputs: Inputs::default(),
            can: Can::default(),
        }
    }

    /// The console as the safety tick and the main loop see it, and what its calls need.
    fn hooks(
        &mut self,
    ) -> (
        &mut impl TickHooks<Relays, Inputs, Can>,
        &CarState,
        &mut Relays,
    ) {
        (&mut self.console, &self.state, &mut self.relays)
    }

    async fn tick(&mut self, in_guard: bool) {
        let now_ms = config::mono_now_ms();
        self.state.snap.start_sense = self.outputs().contains(OutputMask::START);
        self.state.engine.last_listen_ms = Some(now_ms);
        let (snap, engine) = (self.state.snap, self.state.engine);
        let supervisor = &mut self.state.supervisor;
        supervisor
            .poll(now_ms, snap, engine, &mut self.relays)
            .await;
        self.state.expander_ok = self.relays.probe().await.is_ok();
        let drivers = Drivers {
            outputs: &mut self.relays,
            inputs: &self.inputs,
            can: &self.can,
        };
        self.console
            .after_tick(now_ms, in_guard, &mut self.state, drivers)
            .await;
        Timer::after(TICK).await;
    }

    /// A tick in which the engine computer, once it has power, says that the engine stands still.
    async fn tick_in_session(&mut self) {
        if self.state.supervisor.wants_engine_poll() {
            (self.state.engine.rpm, self.state.engine.speed_kmh) = (Some(0), Some(0));
        }
        self.tick(false).await;
    }

    /// Types `line`. The tick reads it, and the main loop then switches on what it asks for.
    async fn type_line(&mut self, line: &str) {
        type_only(line);
        self.tick(false).await;
        self.run_waiting().await;
    }

    async fn run_waiting(&mut self) {
        while let Some(cmd) = self.console.take_waiting() {
            let BenchCommand::Output(channel, true) = cmd else {
                panic!("{cmd:?} is not for a test without a session");
            };
            self.console
                .switch_on(channel, &self.state, &mut self.relays)
                .await;
        }
    }

    /// What the main loop calls before a command acts on the outputs.
    async fn end_outputs(&mut self) -> u64 {
        let (hooks, state, relays) = self.hooks();
        hooks.end_outputs(state, relays).await
    }

    fn request_start(&mut self) -> CommandOutcome {
        let (snap, engine) = (self.state.snap, self.state.engine);
        self.state.supervisor.request_start_with_fuel(
            config::mono_now_ms(),
            snap,
            engine,
            false,
            Some(100),
            900,
        )
    }

    /// What the chip has switched on.
    fn outputs(&self) -> OutputMask {
        if failsafe::reset_held() {
            return OutputMask::NONE;
        }
        let chip = self.chip.0.borrow();
        let latches = (chip.registers[OLATA], chip.registers[OLATA + 1]);
        let mut on = OutputMask::NONE;
        for channel in crate::mcp23017::Channel::ALL {
            let (a, b) = mask_to_olats(channel.mask());
            if latches.0 & a != 0 || latches.1 & b != 0 {
                on.insert(channel.mask());
            }
        }
        on
    }
}

fn type_only(line: &str) {
    let typed = (bench::parse(line), config::mono_now_ms());
    bench::COMMANDS.try_send(typed).unwrap();
}

/// A console port that reports an error at every read.
struct BrokenPort;

impl embedded_io_async::ErrorType for BrokenPort {
    type Error = embedded_io_async::ErrorKind;
}

impl embedded_io_async::Read for BrokenPort {
    async fn read(&mut self, _: &mut [u8]) -> Result<usize, Self::Error> {
        Err(Self::Error::Other)
    }
}

#[test]
fn a_console_line_that_always_fails_leaves_time_for_the_rest() {
    let _clock = CLOCK.lock().unwrap();
    let reading = embassy_time::with_timeout(TICK, bench::read_commands(BrokenPort));
    assert!(run(reading).is_err());
}

/// A console port that has one text to give.
struct OneText(&'static [u8]);

impl embedded_io_async::ErrorType for OneText {
    type Error = embedded_io_async::ErrorKind;
}

impl embedded_io_async::Read for OneText {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        if self.0.is_empty() {
            std::future::pending::<()>().await;
        }
        let (now, later) = self.0.split_at(self.0.len().min(buf.len()));
        buf[..now.len()].copy_from_slice(now);
        self.0 = later;
        Ok(now.len())
    }
}

#[test]
fn whoever_types_is_noticed_and_empty_lines_count_but_are_no_command() {
    let _clock = CLOCK.lock().unwrap();
    while bench::COMMANDS.try_receive().is_ok() {}
    run(Timer::after(Duration::from_secs(40)));
    assert!(!bench::typed_within(30_000));
    let lines = bench::lines_typed();
    let reading =
        embassy_time::with_timeout(TICK, bench::read_commands(OneText(b"\n\nrest off\n")));
    assert!(run(reading).is_err());
    assert!(bench::typed_within(30_000));
    assert_eq!(bench::lines_typed(), lines + 3);
    let (command, _) = bench::COMMANDS.try_receive().unwrap();
    assert_eq!(command, BenchCommand::Rest(RestCommand::Allow(false)));
    assert!(bench::COMMANDS.try_receive().is_err());
    run(Timer::after(Duration::from_secs(30)));
    assert!(!bench::typed_within(30_000));
}

#[test]
fn no_output_that_kill_ended_comes_back_with_the_next_one() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("out m on").await;
        bench.type_line("out run on").await;
        assert_eq!(bench.outputs(), OutputMask::M | OutputMask::RUN);
        // No tick sees the silent expander in between.
        type_only("kill");
        type_only("release");
        bench.type_line("out acc on").await;
        assert_eq!(bench.outputs(), OutputMask::ACC);
    });
}

#[test]
fn no_output_that_ended_without_the_heartbeat_comes_back_with_the_next_one() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("out m on").await;
        bench.type_line("hb stop").await;
        Timer::after(failsafe::HEARTBEAT_DECAY).await;
        bench.tick(false).await;
        bench.type_line("hb start").await;
        bench.type_line("out acc on").await;
        assert_eq!(bench.outputs(), OutputMask::ACC);
    });
}

#[test]
fn no_output_that_a_failed_write_ended_comes_back_with_the_next_one() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("out m on").await;
        type_only("out run on");
        bench.tick(false).await;
        bench.chip.glitch_next(Glitch::Nack);
        bench.run_waiting().await;
        assert!(!bench.hooks().0.outputs_on());
        bench.type_line("out acc on").await;
        assert_eq!(bench.outputs(), OutputMask::ACC);
    });
}

#[test]
fn a_command_that_switches_off_always_runs_and_cancels_the_waiting_ones() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("out m on").await;
        // As many as can wait.
        for line in ["out run on", "out acc on", "out bypass on", "start"] {
            type_only(line);
        }
        bench.tick(false).await;
        type_only("out off");
        bench.tick(false).await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
        assert!(bench.console.cancelled);
        assert_eq!(bench.console.take_waiting(), None);
    });
}

#[test]
fn a_stop_cancels_a_start_that_the_main_loop_has_already_taken() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        type_only("start");
        bench.tick(false).await;
        assert_eq!(bench.console.take_waiting(), Some(BenchCommand::Start));
        bench.end_outputs().await;
        assert!(!bench.console.cancelled);
        type_only("stop");
        bench.tick(true).await;
        assert!(bench.console.cancelled);

        // But not the next one.
        bench.end_outputs().await;
        assert!(!bench.console.cancelled);
    });
}

#[test]
fn a_modem_or_sleep_test_waits_for_the_main_loop_and_is_refused_while_the_modem_is_busy() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        for (line, cmd) in [
            ("modem volts", BenchCommand::ModemVolts),
            ("modem dns", BenchCommand::ModemDns),
            ("rest count", BenchCommand::Rest(RestCommand::Count)),
        ] {
            type_only(line);
            bench.tick(true).await;
            assert_eq!(bench.console.take_waiting(), None);
            type_only(line);
            bench.tick(false).await;
            assert_eq!(bench.console.take_waiting(), Some(cmd));
        }
    });
}

#[test]
fn stop_and_kill_end_a_session() {
    let _clock = CLOCK.lock().unwrap();
    // KILL stays held, so it comes last.
    for line in ["stop", "kill"] {
        let mut bench = Bench::new();
        run(async {
            assert_eq!(bench.request_start(), CommandOutcome::Confirmed);
            bench.tick(false).await;
            assert!(bench.state.supervisor.state().is_session());
            type_only(line);
            bench.tick(true).await;
            assert!(!bench.state.supervisor.state().is_session(), "{line}");
        });
    }
}

/// Asks for a start and runs the session to its end, which must come without any output.
fn start_that_its_self_test_refuses(why: &str) {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        assert_eq!(bench.request_start(), CommandOutcome::Confirmed);
        bench.tick_in_session().await;
        while bench.state.supervisor.state().is_session() {
            assert_eq!(bench.outputs(), OutputMask::NONE);
            bench.tick_in_session().await;
        }
        assert_eq!(bench.outputs(), OutputMask::NONE);
    });
    let fault = bench.state.supervisor.latched_fault();
    assert_eq!(fault, Some(FaultCode::FailSafeSelfTestFailed));
    let printed = PRINTED.take();
    assert!(printed.contains(why), "{printed}");
}

#[test]
fn nothing_comes_on_when_the_heartbeat_cannot_reset_the_chip() {
    failsafe::open_heartbeat_wire();
    start_that_its_self_test_refuses("self-test: failed (HeartbeatDidNotReset)");
}

#[test]
fn nothing_comes_on_when_kill_cannot_reset_the_chip() {
    failsafe::open_kill_wire();
    start_that_its_self_test_refuses("self-test: failed (KillDidNotReset)");
}

#[test]
fn the_reduced_mode_switches_no_output_on() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    bench.state.supervisor.reduced = true;
    run(async {
        bench.type_line("out m on").await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
    });
}

#[test]
fn nothing_is_switched_on_while_the_main_loop_waits() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        for line in ["start", "out m on", "can on"] {
            type_only(line);
        }
        bench.tick(true).await;
        assert_eq!(bench.console.take_waiting(), None);
        assert!(bench.hooks().0.wants_can(config::mono_now_ms()));
        assert!(PRINTED.take().contains("Start: busy"));
    });
}

#[test]
fn an_old_command_runs_only_if_it_switches_off() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        for line in ["can on", "hb stop"] {
            type_only(line);
        }
        Timer::after(Duration::from_millis(2_001)).await;
        bench.tick(false).await;
        assert!(!bench.hooks().0.wants_can(config::mono_now_ms()));
        assert!(failsafe::is_inhibited());

        // One that waits for the main loop gets old, too.
        type_only("start");
        bench.tick(false).await;
        Timer::after(Duration::from_millis(2_001)).await;
        assert_eq!(bench.console.take_waiting(), None);
    });
}

#[test]
fn fob_outputs_keep_their_gap() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    let gap_ms = bench.state.supervisor.config().fob_gap_ms;
    run(async {
        bench.type_line("out lock on").await;
        bench.type_line("out unlock on").await;
        assert_eq!(bench.outputs(), OutputMask::LOCK);

        assert_eq!(bench.end_outputs().await, gap_ms);
        bench.type_line("out unlock on").await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
        Timer::after(Duration::from_millis(gap_ms)).await;
        assert_eq!(bench.end_outputs().await, 0);
        bench.type_line("out unlock on").await;
        assert_eq!(bench.outputs(), OutputMask::UNLOCK);
    });
}

#[test]
fn only_out_off_ends_a_press_of_the_supervisor_and_the_gap_follows() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    let gap_ms = bench.state.supervisor.config().fob_gap_ms;
    run(async {
        let supervisor = &mut bench.state.supervisor;
        supervisor
            .request_fob(config::mono_now_ms(), FobCommand::Lock, &mut bench.relays)
            .await;
        for line in ["out m on", "out m off"] {
            bench.type_line(line).await;
            assert_eq!(bench.outputs(), OutputMask::LOCK, "{line}");
        }
        bench.type_line("out off").await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
        assert!(!bench.state.supervisor.fob_busy());

        bench.type_line("out unlock on").await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
        Timer::after(Duration::from_millis(gap_ms)).await;
        bench.type_line("out unlock on").await;
        assert_eq!(bench.outputs(), OutputMask::UNLOCK);
    });
}

#[test]
fn an_output_ends_by_itself() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    let crank_cap = Duration::from_millis(bench.state.supervisor.config().crank_cap_ms);
    run(async {
        bench.type_line("out m on").await;
        bench.type_line("out start on").await;
        Timer::after(crank_cap - TICK).await;
        bench.tick(false).await;
        assert_eq!(bench.outputs(), OutputMask::M | OutputMask::START);
        bench.tick(false).await;
        assert_eq!(bench.outputs(), OutputMask::M);
        assert!(bench.hooks().0.outputs_on());
        Timer::after(Duration::from_secs(30) - crank_cap).await;
        bench.tick(false).await;
        assert_eq!(bench.outputs(), OutputMask::NONE);
        assert!(!bench.hooks().0.outputs_on());
    });
}

#[test]
fn a_key_drive_ends_every_output() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("out m on").await;
        bench.state.engine.rpm = Some(800);
        while !bench.state.supervisor.state().is_driving_key() {
            assert_eq!(bench.outputs(), OutputMask::M);
            bench.tick(false).await;
        }
        assert_eq!(bench.outputs(), OutputMask::NONE);
        assert!(!bench.hooks().0.outputs_on());
    });
}

#[test]
fn the_time_the_heartbeat_takes_to_stop_the_chip_is_printed() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    run(async {
        bench.type_line("hb stop").await;
        while bench.state.expander_ok {
            bench.tick(false).await;
        }
    });
    let printed = PRINTED.take();
    let expected = "expander: no answer, 2000 ms after hb stop";
    assert!(printed.contains(expected), "{printed}");
}

/// A start of the heartbeat would begin the decay anew, and a good circuit would look too slow.
#[cfg(feature = "test-single-path")]
#[test]
fn the_console_does_not_disturb_the_heartbeat_test() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    let start_on = |bench: &Bench| bench.outputs().contains(OutputMask::START);
    run(async {
        assert_eq!(bench.request_start(), CommandOutcome::Confirmed);
        while !start_on(&bench) {
            bench.tick_in_session().await;
        }
        let start_ms = config::mono_now_ms();
        while config::mono_now_ms() < start_ms + 1_000 {
            bench.tick_in_session().await;
        }
        type_only("hb start");
        type_only("hb stop");
        while start_on(&bench) {
            bench.tick_in_session().await;
        }
        // The verdict comes with the tick that sees the dead wire.
        bench.tick_in_session().await;
    });
    let printed = PRINTED.take();
    let expected = "PASS, START wire dead 2000 ms after the stop";
    assert!(printed.contains(expected), "{printed}");
    assert!(!failsafe::is_inhibited());
}

/// In the car, an engine that keeps cranking must be ended by either stop, whatever became of
/// the other.
#[cfg(all(feature = "test-kill-1s", feature = "test-hb-starve"))]
#[test]
fn both_stops_act_on_a_real_crank_and_then_let_go() {
    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    let (mut start_ms, mut killed_ms) = (None, None);
    run(async {
        assert_eq!(bench.request_start(), CommandOutcome::Confirmed);

        let released = |bench: &Bench| !failsafe::is_inhibited() && !bench.relays.is_kill_held();
        while start_ms.is_none() || !released(&bench) {
            bench.tick_in_session().await;
            let now_ms = config::mono_now_ms();
            if bench.outputs().contains(OutputMask::START) {
                // From the tick that switched START on.
                assert!(failsafe::is_inhibited());
                if start_ms.is_none() {
                    type_only("hb start"); // refused
                }
                start_ms.get_or_insert(now_ms);
            }
            if start_ms.is_some() && bench.outputs() == OutputMask::NONE {
                killed_ms.get_or_insert(now_ms);
            }
        }
    });
    let after_start = |ms: Option<u64>| ms.unwrap() - start_ms.unwrap();
    assert_eq!(after_start(killed_ms), 1_000);
    assert_eq!(
        after_start(Some(config::mono_now_ms())),
        testbuild::HEARTBEAT_OFF_MS
    );
}

#[cfg(not(feature = "test-crash"))]
#[test]
fn only_the_crash_test_build_can_crash_on_command() {
    assert_eq!(bench::parse("crash panic"), BenchCommand::Unknown);
    assert!(!testbuild::NAMES.contains(&"crash"));
}

/// The other two crashes would take the tests with them.
#[cfg(feature = "test-crash")]
#[test]
fn a_crash_happens_in_the_tick_and_only_with_an_output_on() {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    let _clock = CLOCK.lock().unwrap();
    let mut bench = Bench::new();
    for crash in ["crash panic", "crash load", "crash stack"] {
        run(bench.type_line(crash));
        let printed = PRINTED.take();
        assert!(printed.contains("crash: not run"), "{printed}");
    }
    assert_eq!(bench::parse("crash"), BenchCommand::Unknown);

    run(bench.type_line("out m on"));
    type_only("crash panic");
    let tick = catch_unwind(AssertUnwindSafe(|| run(bench.tick(false))));
    assert_eq!(tick.unwrap_err().downcast_ref(), Some(&"crash test"));
    assert_eq!(bench.outputs(), OutputMask::M);
    assert!(testbuild::ACTIVE);
}
