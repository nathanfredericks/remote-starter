//! The console's `sense` report.

use embedded_hal_async::i2c::I2c;
use esp_println::{print, println};
use rstart_core::control::CarState;
use rstart_core::OutputMask;

use crate::bench_console::AllDrivers;
use crate::can_drivers::DualCanBus;
use crate::config::{BUILD_MARKER, MCP2515_CRYSTAL_HZ, MS_CAN_BITRATE};
use crate::failsafe;
use crate::inputs_adc::EspSafetyInputs;
use crate::mcp23017::{Channel, Mcp23017};
use crate::testbuild;

/// What only the main loop knows.
#[derive(Default)]
pub struct LoopReport {
    /// Cabin temperature in tenths of a degree C.
    pub cabin_c_x10: Option<i16>,
    /// Turning eDRX off failed.
    pub edrx_failed: bool,
    /// Longest main-loop pass since the last report (ms).
    pub longest_pass_ms: u64,
    /// The share of time asleep since `rest on` (%). `None` while that is off.
    pub asleep_pct: Option<u64>,
}

/// Prints everything. `held` are the outputs the console holds on.
pub fn print_sense<I: I2c, SPI, PWR>(
    state: &CarState,
    held: OutputMask,
    main_loop: &mut LoopReport,
    drivers: &AllDrivers<'_, I, SPI, PWR>,
) {
    println!("--- sense ---");
    print_build(state);
    print_inputs(state, drivers.inputs);
    print_cabin(main_loop.cabin_c_x10, drivers.inputs.last_cabin_mv);
    print_outputs(state, held, drivers.outputs);
    print_can(state, drivers.can);
    println!(
        "modem edrx: {}",
        if main_loop.edrx_failed {
            "turning it off failed"
        } else {
            "off (or not yet set)"
        }
    );
    println!(
        "longest supervisory gap since last sense: {} ms (must stay below {} ms)",
        failsafe::take_max_kick_gap_ms(),
        failsafe::LOOP_GAP_LIMIT_MS
    );
    println!(
        "longest main-loop pass since last sense: {} ms (modem and GNSS waits included)",
        core::mem::take(&mut main_loop.longest_pass_ms)
    );
    match main_loop.asleep_pct {
        Some(pct) => println!("rest: on, asleep {} % of the time", pct),
        None => println!("rest: off"),
    }
    println!("--- end ---");
}

fn print_build(state: &CarState) {
    println!("{}", BUILD_MARKER);
    if state.supervisor.reduced {
        println!("reduced mode after repeated crashes: no outputs, no CAN, no offline log");
    }
    if testbuild::ACTIVE {
        println!("TEST BUILD {:?}: never ship", testbuild::NAMES);
    }
}

fn print_inputs(state: &CarState, inputs: &EspSafetyInputs) {
    let (snap, pin) = (state.snap, inputs.last_raw);
    println!(
        "battery: {}.{:02} V (pin {} mV)",
        snap.vbat_mv / 1000,
        (snap.vbat_mv % 1000) / 10,
        pin.vbat_mv
    );
    println!(
        "brake: {} (pin {} mV)",
        if snap.brake { "pressed" } else { "released" },
        pin.brake_mv
    );
    println!(
        "start sense: {} (pin {} mV)",
        if snap.start_sense { "high" } else { "low" },
        pin.start_mv
    );
}

fn print_cabin(c_x10: Option<i16>, pin_mv: Option<u16>) {
    match c_x10 {
        Some(c) => print!(
            "cabin: {}{}.{} C",
            if c < 0 { "-" } else { "" },
            c.unsigned_abs() / 10,
            c.unsigned_abs() % 10
        ),
        None => print!("cabin: unavailable"),
    }
    match pin_mv {
        Some(mv) => println!(" (pin {} mV)", mv),
        None => println!(),
    }
}

fn print_outputs<I: I2c>(state: &CarState, held: OutputMask, relays: &Mcp23017<I>) {
    println!(
        "expander: {}",
        if state.expander_ok {
            "answers"
        } else {
            "no answer"
        }
    );
    println!(
        "reset line (pin 18): {}",
        if relays.is_kill_held() {
            "not measured (this board drives KILL low)"
        } else if relays.reset_line_high() {
            "high"
        } else {
            "low"
        }
    );
    println!(
        "heartbeat: {}",
        if failsafe::is_inhibited() {
            "stopped"
        } else {
            "running"
        }
    );
    println!(
        "kill: {}",
        if relays.is_kill_held() {
            "held"
        } else {
            "released"
        }
    );
    if held == OutputMask::NONE {
        println!("bench output: none");
    }
    for channel in Channel::ALL {
        if held.contains(channel.mask()) {
            println!("bench output: {} on", channel.name());
        }
    }
    println!("state: {:?}", state.supervisor.state());
    match state.supervisor.latched_fault() {
        Some(code) => println!("latched fault: {:?}", code),
        None => println!("latched fault: none"),
    }
}

fn print_can<SPI, PWR>(state: &CarState, can: &DualCanBus<SPI, PWR>) {
    println!("can power: {}", if can.is_powered() { "on" } else { "off" });
    println!("engine bus frames: {}", can.hs_rx_count);
    println!(
        "body bus frames: {} (set for a {} Hz crystal, {} bit/s){}",
        can.ms_rx_count,
        MCP2515_CRYSTAL_HZ,
        MS_CAN_BITRATE,
        if can.is_powered() && !can.ms_ok() {
            " (MCP2515 did not answer)"
        } else {
            ""
        }
    );
    println!("longest gap between frames: {} ms", can.longest_gap_ms);
    match state.engine.rpm {
        Some(rpm) => println!("rpm: {}", rpm),
        None => println!("rpm: no reply"),
    }
    match state.engine.speed_kmh {
        Some(v) => println!("speed: {} km/h", v),
        None => println!("speed: no reply"),
    }
}
