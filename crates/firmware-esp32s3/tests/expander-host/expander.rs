//! The MCP23017 driver and the bench console against a fake chip, in simulated time.
#![allow(dead_code)]

#[path = "../../src/bench.rs"]
mod bench;
#[path = "../../src/bench_console.rs"]
mod bench_console;
#[path = "../../src/bench_outputs.rs"]
mod bench_outputs;
#[path = "../../src/bench_rest.rs"]
mod bench_rest;
#[path = "../../src/bench_sense.rs"]
mod bench_sense;
mod clock;
mod console;
#[cfg(feature = "test-crash")]
#[path = "../../src/crash_test.rs"]
mod crash_test;
#[path = "../../src/mcp23017.rs"]
mod mcp23017;
mod rest;
#[path = "../../src/stop_tests.rs"]
mod stop_tests;
#[path = "../../src/testbuild.rs"]
mod testbuild;
#[path = "../../src/timed_i2c.rs"]
mod timed_i2c;
#[path = "../../src/woken.rs"]
mod woken;

use std::cell::RefCell;
use std::rc::Rc;

use embassy_time::{Duration, Instant, Timer};
use embedded_hal_async::i2c::{ErrorKind, ErrorType, I2c, NoAcknowledgeSource, Operation};
use rstart_core::{HalError, OutputMask, RelayOutputs, SelfTestFailure};

use clock::{run, CLOCK};
use console::{can_drivers, config, inputs_adc};
use mcp23017::{Channel, KillCheck, Mcp23017, IODIRB_VAL, MCP23017_ADDR};
use timed_i2c::TimedI2c;

// In place of the crate of that name: what the driver prints.
extern crate self as esp_println;

thread_local! {
    static PRINTED: RefCell<String> = const { RefCell::new(String::new()) };
}

macro_rules! print_line {
    () => { () };
    ($($arg:tt)+) => {
        crate::PRINTED.with_borrow_mut(|printed| *printed += &format!($($arg)+))
    };
}
pub(crate) use {print_line as print, print_line as println};

/// The two ways to hold `/RESET` low, in place of the pins.
mod failsafe {
    use std::cell::Cell;

    use embassy_time::{Duration, Instant};

    pub const LOOP_GAP_LIMIT_MS: u32 = 500;
    /// How long after the last heartbeat `/RESET` falls.
    pub const HEARTBEAT_DECAY: Duration = Duration::from_secs(2);

    thread_local! {
        static HEARTBEAT_STOPPED: Cell<Option<Instant>> = const { Cell::new(None) };
        static KILL: Cell<bool> = const { Cell::new(false) };
        static KILLS: Cell<u32> = const { Cell::new(0) };
        /// The KILL wire to `/RESET` is not connected.
        static KILL_WIRE_OPEN: Cell<bool> = const { Cell::new(false) };
        /// The heartbeat circuit holds `/RESET` high whatever the heartbeat does.
        static HEARTBEAT_WIRE_OPEN: Cell<bool> = const { Cell::new(false) };
    }

    pub struct KillPin;

    impl KillPin {
        pub fn assert(&mut self) {
            KILL.set(true);
            KILLS.set(KILLS.get() + 1);
        }
        pub fn release(&mut self) {
            KILL.set(false);
        }
        pub fn reset_line_high(&self) -> bool {
            !KILL.get()
        }
    }

    pub fn open_kill_wire() {
        KILL_WIRE_OPEN.set(true);
    }

    pub fn open_heartbeat_wire() {
        HEARTBEAT_WIRE_OPEN.set(true);
    }

    /// How often KILL was sent.
    pub fn kills() -> u32 {
        KILLS.get()
    }

    pub fn kick() {}

    pub fn take_max_kick_gap_ms() -> u32 {
        0
    }

    pub fn set_inhibited(inhibited: bool) {
        HEARTBEAT_STOPPED.set(inhibited.then(Instant::now));
    }

    pub fn set_kill_disabled(_: bool) {}

    pub fn is_inhibited() -> bool {
        HEARTBEAT_STOPPED.get().is_some()
    }

    pub fn reset_held() -> bool {
        let decayed = HEARTBEAT_STOPPED
            .get()
            .is_some_and(|stopped| stopped.elapsed() >= HEARTBEAT_DECAY);
        (decayed && !HEARTBEAT_WIRE_OPEN.get()) || (KILL.get() && !KILL_WIRE_OPEN.get())
    }
}

const IODIRA: usize = 0x00;
const IODIRB: usize = 0x01;
const OLATA: usize = 0x14;

/// What goes wrong in one I2C transaction.
#[derive(Copy, Clone)]
enum Glitch {
    /// The transaction is not acknowledged.
    Nack,
    /// The chip was reset just before it.
    Reset,
    /// The chip took it, but the driver is told that it failed.
    LateError,
    /// The driver reads one bit wrong.
    Garbled,
}

struct FakeChip {
    registers: [u8; 0x16],
    transactions: usize,
    /// The transaction, counted from 0, that goes wrong.
    glitch: Option<(usize, Glitch)>,
    /// SDA or SCL is held low: no transaction ever ends.
    bus_held: bool,
    /// Every write of a register fails; reads work.
    refuses_writes: bool,
}

impl FakeChip {
    fn reset(&mut self) {
        self.registers = [0; 0x16];
        self.registers[IODIRA] = 0xFF;
        self.registers[IODIRB] = 0xFF;
    }
}

#[derive(Clone)]
struct Bus(Rc<RefCell<FakeChip>>);

impl ErrorType for Bus {
    type Error = ErrorKind;
}

impl I2c for Bus {
    async fn transaction(
        &mut self,
        _address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), ErrorKind> {
        const NACK: ErrorKind = ErrorKind::NoAcknowledge(NoAcknowledgeSource::Address);
        if self.0.borrow().bus_held {
            std::future::pending::<()>().await;
        }
        let mut chip = self.0.borrow_mut();
        let index = chip.transactions;
        chip.transactions += 1;
        if failsafe::reset_held() {
            chip.reset();
            return Err(NACK);
        }
        match chip.glitch {
            Some((at, Glitch::Nack)) if at == index => return Err(NACK),
            Some((at, Glitch::Reset)) if at == index => chip.reset(),
            _ => {}
        }
        if chip.refuses_writes && matches!(operations, [Operation::Write(_)]) {
            return Err(NACK);
        }
        let late_error = matches!(chip.glitch, Some((at, Glitch::LateError)) if at == index);
        let garbled = matches!(chip.glitch, Some((at, Glitch::Garbled)) if at == index);
        let mut register = 0;
        for operation in operations {
            match operation {
                Operation::Write(bytes) => {
                    register = usize::from(bytes[0]);
                    for byte in &bytes[1..] {
                        chip.registers[register] = *byte;
                        register += 1;
                    }
                }
                Operation::Read(bytes) => {
                    for byte in bytes.iter_mut() {
                        *byte = chip.registers[register] ^ u8::from(garbled);
                        register += 1;
                    }
                }
            }
        }
        if late_error {
            return Err(NACK);
        }
        Ok(())
    }
}

/// A driver for a chip fresh from reset, and that chip.
fn new_driver(glitch: Option<(usize, Glitch)>) -> (Mcp23017<TimedI2c<Bus>>, Bus) {
    let mut chip = FakeChip {
        registers: [0; 0x16],
        transactions: 0,
        glitch,
        bus_held: false,
        refuses_writes: false,
    };
    chip.reset();
    let bus = Bus(Rc::new(RefCell::new(chip)));
    let driver = Mcp23017::new_with_addr(TimedI2c(bus.clone()), failsafe::KillPin, MCP23017_ADDR);
    (driver, bus)
}

impl Bus {
    /// Makes the next transaction go wrong.
    fn glitch_next(&self, glitch: Glitch) {
        let mut chip = self.0.borrow_mut();
        chip.glitch = Some((chip.transactions, glitch));
    }
}

/// Runs the self-test with `glitch`; returns its result and how many transactions it took.
fn self_test(glitch: Option<(usize, Glitch)>) -> (Result<(), SelfTestFailure>, usize) {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(glitch);
    let result = run(driver.fail_safe_self_test());
    let transactions = bus.0.borrow().transactions;
    (result, transactions)
}

/// Transactions after the 200 ms watch: the KILL check, the answer, the reset proof and the
/// six of an init.
const AFTER_WATCH: usize = 9;

#[test]
fn a_single_bus_error_never_fails_the_self_test() {
    let (result, transactions) = self_test(None);
    assert_eq!(result, Ok(()));
    let failed: Vec<_> = (0..transactions)
        .filter_map(|at| Some((at, self_test(Some((at, Glitch::Nack))).0.err()?)))
        .collect();
    assert_eq!(failed, []);
}

#[test]
fn a_chip_reset_while_the_heartbeat_runs_fails_the_self_test() {
    let (_, transactions) = self_test(None);
    let during_watch = transactions - AFTER_WATCH - 10;
    assert_eq!(
        self_test(Some((during_watch, Glitch::Reset))).0,
        Err(SelfTestFailure::ResetWhilePumping)
    );
}

#[test]
fn every_output_switches_the_pin_that_the_build_names_for_it_and_no_other() {
    const DESIGN: &str = include_str!("../../../../docs/build.md");
    // The port and bit of the row `| GPA4 | BYPASS trigger |`, for `bypass`.
    let pin_of = |output: &str| {
        let rows = DESIGN.lines().filter_map(|line| {
            let (pin, function) = line.strip_prefix("| GP")?.split_once(" | ")?;
            let first_word = function.split(' ').next()?;
            first_word.eq_ignore_ascii_case(output).then_some(pin)
        });
        let [pin] = rows.collect::<Vec<_>>()[..] else {
            panic!("not one pin for {output}");
        };
        let (port, bit) = pin.split_at(1);
        (port.to_owned(), bit.parse::<u8>().unwrap())
    };

    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    for channel in Channel::ALL {
        run(driver.bench_set_mask(channel.mask())).unwrap();
        let (port, bit) = pin_of(channel.name());
        let latches = if port == "A" {
            [1 << bit, 0]
        } else {
            [0, 1 << bit]
        };
        let chip = bus.0.borrow();
        let directions = [chip.registers[IODIRA], chip.registers[IODIRB]];
        assert_eq!(chip.registers[OLATA..], latches, "{channel:?}");
        let inputs = [directions[0] & latches[0], directions[1] & latches[1]];
        assert_eq!(inputs, [0, 0], "{channel:?} is an output");
    }
}

#[test]
fn a_fob_output_with_another_one_or_with_start_never_reaches_the_chip() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    let session = OutputMask::M | OutputMask::RUN | OutputMask::START;
    for mask in [
        OutputMask::LOCK | OutputMask::UNLOCK,
        session | OutputMask::HORN,
    ] {
        let refused = Err(HalError::InvalidOutputMask);
        assert_eq!(run(driver.set_outputs(mask)), refused, "{mask:?}");
        assert_eq!(run(driver.bench_set_mask(mask)), refused, "{mask:?}");
    }
    assert_eq!(bus.0.borrow().transactions, 0);
}

#[test]
fn an_output_write_that_reads_back_wrong_ends_in_kill() {
    let _clock = CLOCK.lock().unwrap();
    // After the write come the directions and the latches.
    for read_back in [1, 2] {
        let (mut driver, bus) = new_driver(None);
        run(async {
            driver.init().await.unwrap();
            let first = bus.0.borrow().transactions;
            bus.0.borrow_mut().glitch = Some((first + read_back, Glitch::Garbled));
            let kills = failsafe::kills();
            let written = driver.set_outputs(OutputMask::LOCK).await;
            assert_eq!(written, Err(HalError::BusFault), "{read_back}");
            assert_eq!(failsafe::kills(), kills + 1, "{read_back}");
        });
    }
}

#[test]
fn a_cabin_supply_write_that_only_seemed_to_fail_does_not_fail_the_next_output_write() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        bus.glitch_next(Glitch::LateError);
        assert!(driver.set_aux_power(true).await.is_err());
        assert_eq!(driver.set_outputs(OutputMask::LOCK).await, Ok(()));

        // The supply is on, so the main loop must be told, or it never switches it off.
        assert_eq!(driver.probe().await, Ok(()));
        assert!(driver.is_aux_on());
    });
}

#[test]
fn a_reset_is_reported_once_whatever_the_bus_did_before_it() {
    let _clock = CLOCK.lock().unwrap();
    // The reset comes before one of these transactions: a cabin supply write, its read-back, a
    // probe that is not answered, and the probe after it.
    for reset_at in 0..4 {
        let (mut driver, bus) = new_driver(None);
        run(async {
            driver.init().await.unwrap();
            driver.set_outputs(OutputMask::LOCK).await.unwrap();
            let first = bus.0.borrow().transactions;
            bus.0.borrow_mut().glitch = Some((first + reset_at, Glitch::Reset));
            let _ = driver.set_aux_power(true).await;
            if reset_at == 3 {
                bus.0.borrow_mut().glitch = Some((first + 2, Glitch::Nack));
                assert_eq!(driver.probe().await, Err(HalError::BusFault));
                bus.glitch_next(Glitch::Reset);
            }
            assert_eq!(
                driver.probe().await,
                Err(HalError::OutputsReset),
                "{reset_at}"
            );
            assert_eq!(driver.probe().await, Ok(()), "{reset_at}");
        });
    }
}

#[test]
fn one_wrong_reading_is_not_a_reset() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        driver.set_outputs(OutputMask::LOCK).await.unwrap();
        bus.glitch_next(Glitch::Garbled);
        assert_eq!(driver.probe().await, Ok(()));
        assert_eq!(bus.0.borrow().registers[OLATA], 1 << 5, "LOCK is still on");
    });
}

#[test]
fn a_cabin_supply_write_that_went_wrong_is_repaired_with_the_outputs_left_on() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        driver.set_outputs(OutputMask::LOCK).await.unwrap();
        // Supply on, and the unused GPB1 an output.
        bus.0.borrow_mut().registers[IODIRB] = 0xE4;
        assert_eq!(driver.probe().await, Ok(()));
        assert!(!driver.is_aux_on());
        assert_eq!(bus.0.borrow().registers[IODIRB], IODIRB_VAL);
        assert_eq!(bus.0.borrow().registers[OLATA], 1 << 5, "LOCK is still on");
        assert_eq!(driver.set_outputs(OutputMask::NONE).await, Ok(()));
    });
}

#[test]
fn an_output_pin_that_became_an_input_is_reported_like_a_reset() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        driver.set_outputs(OutputMask::LOCK).await.unwrap();
        // The START pin.
        bus.0.borrow_mut().registers[IODIRA] = 0x84;
        assert_eq!(driver.probe().await, Err(HalError::OutputsReset));
        assert_eq!(driver.probe().await, Ok(()));
        assert_eq!(bus.0.borrow().registers[OLATA], 0, "nothing comes back on");
        assert_eq!(driver.set_outputs(OutputMask::LOCK).await, Ok(()));
    });
}

#[test]
fn a_held_bus_delays_a_probe_by_no_more_than_the_limit() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        bus.0.borrow_mut().bus_held = true;
        let began = Instant::now();
        assert_eq!(driver.probe().await, Err(HalError::BusFault));
        assert!(began.elapsed() <= Duration::from_millis(20));

        bus.0.borrow_mut().bus_held = false;
        assert_eq!(driver.probe().await, Ok(()));
    });
}

#[test]
fn a_held_bus_fails_the_self_test_in_under_two_seconds() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    bus.0.borrow_mut().bus_held = true;
    let began = Instant::now();
    assert_eq!(
        run(driver.fail_safe_self_test()),
        Err(SelfTestFailure::HeartbeatDidNotRecover)
    );
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
}

#[test]
fn a_failed_self_test_prints_what_failed() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    bus.0.borrow_mut().bus_held = true;
    assert!(run(driver.fail_safe_self_test()).is_err());
    assert!(PRINTED.take().contains("HeartbeatDidNotRecover"));
}

#[test]
fn a_probe_while_kill_is_held_says_whether_the_chip_answers() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, _bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        driver.bench_hold_kill(true);
        assert_eq!(driver.probe().await, Err(HalError::BusFault));
        failsafe::open_kill_wire();
        assert_eq!(driver.probe().await, Ok(()));
    });
}

#[test]
fn a_kill_that_works_reports_how_long_the_chip_took_to_stop_answering() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, _bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        assert_eq!(driver.bench_kill().await, KillCheck::Acted { after_ms: 0 });
        assert!(driver.is_kill_held());
    });
}

#[test]
fn a_dead_bus_before_kill_does_not_prove_that_kill_works() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    failsafe::open_kill_wire();
    run(async {
        driver.init().await.unwrap();
        bus.0.borrow_mut().bus_held = true;
        assert_eq!(driver.bench_kill().await, KillCheck::NotChecked);
        assert!(driver.is_kill_held());
    });
}

#[test]
fn a_chip_that_the_stopped_heartbeat_resets_does_not_prove_that_kill_works() {
    let _clock = CLOCK.lock().unwrap();
    failsafe::open_kill_wire();
    // Before KILL, and while it is held.
    let decay = failsafe::HEARTBEAT_DECAY;
    for stopped_for in [decay, decay - Duration::from_millis(10)] {
        let (mut driver, _bus) = new_driver(None);
        failsafe::set_inhibited(false);
        run(async {
            driver.init().await.unwrap();
            failsafe::set_inhibited(true);
            Timer::after(stopped_for).await;
            assert_eq!(driver.bench_kill().await, KillCheck::NotChecked);
        });
    }
}

#[test]
fn a_kill_that_does_not_reach_the_chip_is_reported_and_the_outputs_go_off_anyway() {
    let _clock = CLOCK.lock().unwrap();
    failsafe::open_kill_wire();
    // One transaction that fails, wherever it comes, neither passes KILL nor leaves an output on.
    for failed_at in 0..40 {
        let (mut driver, bus) = new_driver(None);
        run(async {
            driver.init().await.unwrap();
            driver.set_outputs(OutputMask::LOCK).await.unwrap();
            let first = bus.0.borrow().transactions;
            bus.0.borrow_mut().glitch = Some((first + failed_at, Glitch::Nack));
            assert_eq!(
                driver.bench_kill().await,
                KillCheck::Failed { outputs_off: true },
                "{failed_at}"
            );
            assert_eq!(bus.0.borrow().registers[OLATA], 0, "{failed_at}");
        });
    }
}

#[test]
fn outputs_that_neither_kill_nor_a_write_switches_off_are_reported_and_tried_again() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, bus) = new_driver(None);
    failsafe::open_kill_wire();
    run(async {
        driver.init().await.unwrap();
        driver.set_outputs(OutputMask::LOCK).await.unwrap();
        bus.0.borrow_mut().refuses_writes = true;
        assert_eq!(
            driver.bench_kill().await,
            KillCheck::Failed { outputs_off: false }
        );
        assert_eq!(bus.0.borrow().registers[OLATA], 1 << 5, "LOCK is still on");

        bus.0.borrow_mut().refuses_writes = false;
        assert_eq!(driver.probe().await, Ok(()));
        assert_eq!(bus.0.borrow().registers[OLATA], 0);
    });
}

#[test]
fn a_rest_holds_the_chip_in_reset_both_ways_and_nothing_can_come_on() {
    let _clock = CLOCK.lock().unwrap();
    // Either way to hold `/RESET` is enough by itself.
    for open_wire in [|| {}, failsafe::open_kill_wire] {
        open_wire();
        let (mut driver, bus) = new_driver(None);
        run(async {
            driver.init().await.unwrap();
            driver.set_aux_power(true).await.unwrap();
            driver.hold_reset(true);
            assert!(failsafe::is_inhibited());
            assert!(!driver.is_aux_on());
            Timer::after(failsafe::HEARTBEAT_DECAY).await;
            let refused = Err(HalError::BusFault);
            assert_eq!(driver.set_outputs(OutputMask::LOCK).await, refused);
            assert_eq!(driver.set_aux_power(true).await, refused);
            driver.force_hardware_reset().await;
            assert_eq!(driver.probe().await, refused);
            assert!(driver.fail_safe_self_test().await.is_err());
            assert!(!driver.reset_line_high(), "KILL still holds it");

            bus.0.borrow_mut().reset();
            driver.hold_reset(false);
            assert!(!failsafe::reset_held());
            assert_eq!(driver.probe().await, Ok(()), "and no reset is reported");
            assert_eq!(bus.0.borrow().registers[OLATA..], [0, 0]);
            assert_eq!(bus.0.borrow().registers[IODIRB], IODIRB_VAL);
            assert_eq!(driver.set_outputs(OutputMask::LOCK).await, Ok(()));
        });
    }
}

#[test]
fn the_end_of_a_rest_leaves_the_kill_of_the_bench_alone() {
    let _clock = CLOCK.lock().unwrap();
    let (mut driver, _bus) = new_driver(None);
    run(async {
        driver.init().await.unwrap();
        driver.bench_hold_kill(true);
        driver.hold_reset(true);
        driver.hold_reset(false);
        assert!(failsafe::reset_held());
        driver.bench_hold_kill(false);
        assert_eq!(driver.probe().await, Ok(()));
    });
}
