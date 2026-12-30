//! Runs the commands of the bench console ([`crate::bench`]) at the end of the safety tick.
//!
//! `start` and `out <name> on` switch something on, the `modem` commands need the modem, and the
//! `rest` commands put the processor to sleep. They only wait here until the main loop runs them
//! between two passes ([`BenchConsole::take_waiting`]).

use embedded_hal_async::i2c::I2c;
use esp_println::println;
use rstart_core::control::{CarState, Drivers, TickHooks};
use rstart_core::OutputMask;
use rstart_proto::AlertEvent;

use crate::bench::{self, BenchCommand};
use crate::bench_outputs::{limit_ms, BenchOutputs};
use crate::bench_sense::{print_sense, LoopReport};
use crate::can_drivers::DualCanBus;
use crate::config::mono_now_ms;
use crate::failsafe;
use crate::inputs_adc::EspSafetyInputs;
use crate::mcp23017::{Channel, KillCheck, Mcp23017};
use crate::stop_tests::StopTests;
use crate::testbuild;

/// A command not run this long after it was typed is discarded (ms).
const COMMAND_MAX_AGE_MS: u64 = 2_000;
/// `can on` ends by itself after this long (ms).
const CAN_MAX_MS: u64 = 120_000;

/// A command, and when it was typed (ms).
type Typed = (BenchCommand, u64);

pub type AllDrivers<'a, I, SPI, PWR> =
    Drivers<'a, Mcp23017<I>, EspSafetyInputs, DualCanBus<SPI, PWR>>;

pub struct BenchConsole {
    /// For `sense`, kept by the main loop.
    pub main_loop: LoopReport,
    /// A command that only switches things off came since the last [`TickHooks::end_outputs`].
    pub cancelled: bool,
    /// The commands for the main loop, oldest first.
    waiting: heapless::Vec<Typed, 4>,
    outputs: BenchOutputs,
    can_until_ms: Option<u64>,
    /// When `hb stop` stopped the heartbeat, until the expander stops answering.
    heartbeat_stop_ms: Option<u64>,
    expander_answered: bool,
    stop_tests: StopTests,
}

impl BenchConsole {
    pub fn new() -> Self {
        Self {
            main_loop: LoopReport::default(),
            cancelled: false,
            waiting: heapless::Vec::new(),
            outputs: BenchOutputs::default(),
            can_until_ms: None,
            heartbeat_stop_ms: None,
            expander_answered: false,
            stop_tests: StopTests::new(),
        }
    }

    /// The oldest command for the main loop.
    pub fn take_waiting(&mut self) -> Option<BenchCommand> {
        self.waiting.retain(|typed| !is_too_old(typed));
        (!self.waiting.is_empty()).then(|| self.waiting.remove(0).0)
    }

    /// `out <name> on`.
    pub async fn switch_on<I: I2c>(
        &mut self,
        channel: Channel,
        state: &CarState,
        relays: &mut Mcp23017<I>,
    ) {
        match self.outputs.switch_on(channel, state, relays).await {
            Ok(()) => println!(
                "out {}: on ({} ms limit)",
                channel.name(),
                limit_ms(channel, state)
            ),
            Err(why) => println!("out {}: {}", channel.name(), why),
        }
    }

    /// Prints how long after `hb stop` the expander stopped answering.
    fn time_heartbeat_decay(&mut self, expander_ok: bool) {
        if expander_ok == self.expander_answered {
            return;
        }
        self.expander_answered = expander_ok;
        if let Some(t) = self.heartbeat_stop_ms.take().filter(|_| !expander_ok) {
            println!(
                "expander: no answer, {} ms after hb stop",
                mono_now_ms().saturating_sub(t)
            );
        }
    }

    /// Runs what was typed since the last tick. A command that only switches things off always
    /// runs, and cancels every waiting one.
    async fn run_typed<I: I2c, SPI, PWR>(
        &mut self,
        in_guard: bool,
        state: &mut CarState,
        drivers: &mut AllDrivers<'_, I, SPI, PWR>,
    ) {
        while let Ok(typed) = bench::COMMANDS.try_receive() {
            if typed.0.switches_off() {
                self.cancel_waiting();
            }
            if !is_too_old(&typed) {
                self.run(typed, in_guard, state, drivers).await;
            }
        }
    }

    fn cancel_waiting(&mut self) {
        self.cancelled = true;
        for (cmd, _) in &self.waiting {
            println!("{:?}: cancelled, not run", cmd);
        }
        self.waiting.clear();
    }

    async fn run<I: I2c, SPI, PWR>(
        &mut self,
        typed: Typed,
        in_guard: bool,
        state: &mut CarState,
        drivers: &mut AllDrivers<'_, I, SPI, PWR>,
    ) {
        let relays = &mut *drivers.outputs;
        match typed.0 {
            cmd @ (BenchCommand::Start
            | BenchCommand::Output(_, true)
            | BenchCommand::ModemVolts
            | BenchCommand::ModemDns
            | BenchCommand::Rest(_)) => {
                // Nothing new is energised while a slow modem step runs.
                if in_guard {
                    println!(
                        "{:?}: busy (modem or GNSS step running), not run; try again",
                        cmd
                    );
                } else if self.waiting.push(typed).is_err() {
                    println!("{:?}: queue full, not run", cmd);
                }
            }
            BenchCommand::Output(channel, false) => {
                match self.outputs.switch_off(channel, state, relays).await {
                    Ok(()) => println!("out {}: off", channel.name()),
                    Err(why) => println!("out {}: {}", channel.name(), why),
                }
            }
            BenchCommand::AllOff => self.run_all_off(state, relays).await,
            BenchCommand::Kill(true) => self.run_kill(state, relays).await,
            BenchCommand::Kill(false) => {
                relays.bench_hold_kill(false);
                println!("kill: released");
            }
            BenchCommand::HeartbeatStop(stop) => self.run_heartbeat(stop),
            BenchCommand::Can(on) => {
                self.can_until_ms = on.then(|| mono_now_ms().saturating_add(CAN_MAX_MS));
                println!("can: {}", if on { "on (2 min limit)" } else { "off" });
            }
            BenchCommand::Stop => {
                let outcome = state.supervisor.request_stop(mono_now_ms(), relays).await;
                println!("stop: {:?}", outcome);
            }
            BenchCommand::ClearFault => {
                state.supervisor.clear_latched_fault();
                println!("latched fault: cleared");
            }
            BenchCommand::Sense => {
                print_sense(state, self.outputs.held(), &mut self.main_loop, drivers)
            }
            #[cfg(feature = "test-crash")]
            BenchCommand::Crash(crash) => self.run_crash(crash),
            BenchCommand::Help => {
                println!("{}", bench::HELP);
                #[cfg(feature = "test-crash")]
                println!("this build only: crash <panic|load|stack>");
            }
            BenchCommand::Unknown => println!("unknown command; {}", bench::HELP),
        }
    }

    async fn run_all_off<I: I2c>(&mut self, state: &mut CarState, relays: &mut Mcp23017<I>) {
        state.supervisor.cancel_fob(mono_now_ms(), relays).await;
        let written = self.outputs.all_off(state, relays).await;
        if state.supervisor.state().is_session() {
            println!("out: a session is running; use stop to end it");
        } else if written.is_ok() {
            println!("out: all off");
        } else {
            println!("out: the expander did not take the write (KILL sent or held)");
        }
    }

    async fn run_kill<I: I2c>(&mut self, state: &mut CarState, relays: &mut Mcp23017<I>) {
        // KILL ends a heartbeat decay being timed.
        self.heartbeat_stop_ms = None;
        // First, while the expander still takes the write.
        state.supervisor.cancel_fob(mono_now_ms(), relays).await;
        let check = relays.bench_kill().await;
        // A later write must not bring any output back.
        let _ = self.outputs.all_off(state, relays).await;
        if state.supervisor.state().is_session() {
            let _ = state.supervisor.request_stop(mono_now_ms(), relays).await;
            println!("kill: session ended");
        }
        match check {
            KillCheck::Acted { after_ms } => println!(
                "kill: held, the expander stopped answering after {} ms",
                after_ms
            ),
            KillCheck::NotChecked => println!(
                "kill: held, but NOT CHECKED: the expander was silent before it or the \
                 heartbeat is stopped; type release and hb start, then kill again"
            ),
            KillCheck::Failed { outputs_off } => println!(
                "kill: FAILED and released, the expander still answers (KILL wire to pin \
                 18 open?); {}",
                if outputs_off {
                    "outputs switched off over I2C"
                } else {
                    "switching off over I2C failed too: outputs may still be ON"
                }
            ),
        }
    }

    /// Crashes here, in the safety tick. Without an output on, the test would show nothing.
    #[cfg(feature = "test-crash")]
    fn run_crash(&self, crash: crate::crash_test::Crash) {
        if self.outputs.held() == OutputMask::NONE {
            println!("crash: not run, no output is on; type out m on first");
            return;
        }
        println!("crash test: {:?}", crash);
        crate::crash_test::crash_now(crash);
    }

    fn run_heartbeat(&mut self, stop: bool) {
        // The decay is timed from the first `hb stop`.
        if stop && failsafe::is_inhibited() {
            println!("heartbeat: already stopped");
        } else if !stop && self.stop_tests.holds_heartbeat() {
            println!("heartbeat: stopped by the test build, starts again by itself");
        } else {
            failsafe::set_inhibited(stop);
            self.heartbeat_stop_ms = stop.then(mono_now_ms);
            println!("heartbeat: {}", if stop { "stopped" } else { "running" });
        }
    }
}

impl<I: I2c, SPI, PWR> TickHooks<Mcp23017<I>, EspSafetyInputs, DualCanBus<SPI, PWR>>
    for BenchConsole
{
    fn outputs_on(&self) -> bool {
        self.outputs.held() != OutputMask::NONE
    }

    fn wants_can(&mut self, now_ms: u64) -> bool {
        if self.can_until_ms.is_some_and(|t| now_ms >= t) {
            self.can_until_ms = None;
            println!("bench: can off (2 min limit)");
        }
        self.can_until_ms.is_some()
    }

    fn on_alert(&mut self, alert: &AlertEvent) {
        println!("alert: {:?}", alert);
    }

    async fn after_tick(
        &mut self,
        now_ms: u64,
        in_guard: bool,
        state: &mut CarState,
        mut drivers: AllDrivers<'_, I, SPI, PWR>,
    ) {
        self.outputs.expire(now_ms, state, drivers.outputs).await;
        if testbuild::ACTIVE {
            self.stop_tests
                .after_tick(now_ms, state, drivers.outputs, drivers.can.hs_rx_count)
                .await;
        }
        self.time_heartbeat_decay(state.expander_ok);
        self.run_typed(in_guard, state, &mut drivers).await;
    }

    async fn end_outputs(&mut self, state: &CarState, relays: &mut Mcp23017<I>) -> u64 {
        self.cancelled = false;
        if self.outputs.held() != OutputMask::NONE {
            let _ = self.outputs.all_off(state, relays).await;
        }
        self.outputs.fob_wait_ms(state)
    }

    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

/// `true` for a command that has waited too long to act now, which this also prints.
fn is_too_old(&(cmd, typed_ms): &Typed) -> bool {
    let waited_ms = mono_now_ms().saturating_sub(typed_ms);
    let too_old = !cmd.switches_off() && waited_ms > COMMAND_MAX_AGE_MS;
    if too_old {
        println!("{:?}: waited {} ms, too old: not run", cmd, waited_ms);
    }
    too_old
}
