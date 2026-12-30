//! Heartbeat and KILL: the two hardware paths that pull the
//! `MCP23017` `/RESET` pin low and switch every output off (docs/build.md,
//! "Logic board: expander and heartbeat").
//!
//! # Heartbeat
//! The heartbeat pin drives a charge pump that holds `/RESET` high only while the pin keeps toggling.
//! The toggle is a plain GPIO write from an executor task, 20 times a second. It is **never**
//! produced by LEDC, RMT or any other peripheral that keeps running by itself, so it stops
//! when the firmware stops:
//! - the CPU hangs or runs with interrupts off: the executor never runs the task (a panic does
//!   not wait for that, see [`crate::crash`]);
//! - the supervisory loop stops reporting in ([`kick`]) for [`LOOP_GAP_LIMIT_MS`]: the task
//!   keeps running but no longer toggles;
//! - a self-test or bench command asks for it ([`set_inhibited`]).
//!
//! After the toggling stops, `/RESET` falls within about 0.6 to 1.6 s with the pin left high
//! and 1.2 to 3.1 s with it left low (measured on one board).
//!
//! # KILL
//! The KILL pin is wired straight to `/RESET`. It is an input normally and an output driven low
//! to kill. It is never driven high: [`KillPin`] has no code path that does so.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_time::{Duration, Instant, Ticker, Timer};
use esp_hal::gpio::{Flex, InputConfig, Level, Output, OutputConfig, Pull};

use crate::boards::{HeartbeatGpio, KillGpio};
use crate::mcp23017::KILL_HOLD_MS;

/// Half period of the heartbeat: one edge every 25 ms is a 20 Hz square wave.
pub const HEARTBEAT_HALF_PERIOD_MS: u64 = 25;
/// Longest gap between two [`kick`] calls before the heartbeat stops toggling.
pub const LOOP_GAP_LIMIT_MS: u32 = 500;

static LAST_KICK_MS: AtomicU32 = AtomicU32::new(0);
static INHIBITED: AtomicBool = AtomicBool::new(false);
/// The KILL pin is driven low.
static KILLED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "test-single-path")]
static KILL_DISABLED: AtomicBool = AtomicBool::new(false);

/// Test build only (heartbeat-only dry check): while `true`, [`KillPin::assert`] leaves
/// the pin an input.
#[cfg(feature = "test-single-path")]
pub fn set_kill_disabled(disabled: bool) {
    KILL_DISABLED.store(disabled, Ordering::Relaxed);
}

#[inline]
fn now_ms32() -> u32 {
    Instant::now().as_millis() as u32
}

/// Longest gap between two [`kick`] calls since the last [`take_max_kick_gap_ms`] (bench).
#[cfg(feature = "bench")]
static MAX_KICK_GAP_MS: AtomicU32 = AtomicU32::new(0);
/// The next gap is not measured: it spans boot or a requested stop, not a stall.
#[cfg(feature = "bench")]
static SKIP_NEXT_GAP: AtomicBool = AtomicBool::new(true);

/// Reports that the supervisory loop is alive. Call at least every [`LOOP_GAP_LIMIT_MS`].
#[inline]
pub fn kick() {
    let now = now_ms32();
    #[cfg_attr(not(feature = "bench"), allow(unused_variables))]
    let prev = LAST_KICK_MS.swap(now, Ordering::Relaxed);
    #[cfg(feature = "bench")]
    {
        if is_inhibited() {
            SKIP_NEXT_GAP.store(true, Ordering::Relaxed);
        } else if !SKIP_NEXT_GAP.swap(false, Ordering::Relaxed) {
            MAX_KICK_GAP_MS.fetch_max(now.wrapping_sub(prev), Ordering::Relaxed);
        }
    }
}

/// The longest gap between two [`kick`] calls since the last call, then starts again
/// (bench `sense`). It must stay below [`LOOP_GAP_LIMIT_MS`]; gaps spanning a requested stop
/// (`hb stop`, the session self-test) are left out.
#[cfg(feature = "bench")]
pub fn take_max_kick_gap_ms() -> u32 {
    MAX_KICK_GAP_MS.swap(0, Ordering::Relaxed)
}

/// Stops (`true`) or resumes (`false`) the toggling. Used by the session self-test and by
/// the heartbeat-stop bench command.
#[inline]
pub fn set_inhibited(inhibited: bool) {
    #[cfg(feature = "bench")]
    if inhibited {
        SKIP_NEXT_GAP.store(true, Ordering::Relaxed);
    }
    INHIBITED.store(inhibited, Ordering::Relaxed);
}

/// `true` while the toggling is stopped on request.
#[inline]
pub fn is_inhibited() -> bool {
    INHIBITED.load(Ordering::Relaxed)
}

/// `true` when the supervisory loop has reported in recently enough.
#[inline]
fn loop_alive() -> bool {
    now_ms32().wrapping_sub(LAST_KICK_MS.load(Ordering::Relaxed)) <= LOOP_GAP_LIMIT_MS
}

/// `true` while KILL holds the expander in reset.
pub fn is_killed() -> bool {
    KILLED.load(Ordering::Relaxed)
}

/// Creates the heartbeat output, starting low. It takes the [`KillPin`] as proof
/// that KILL came first: a heartbeat would keep alive what the expander still holds.
pub fn heartbeat_pin(gpio: HeartbeatGpio, _after_kill: &KillPin) -> Output<'static> {
    Output::new(gpio, Level::Low, OutputConfig::default())
}

/// Toggles the heartbeat pin every [`HEARTBEAT_HALF_PERIOD_MS`] while the supervisory loop
/// is alive and the heartbeat is not inhibited.
///
/// A requested stop parks the pin low. That is the slower of the two stopped levels: with
/// the pin low, D2 conducts and R_up charges C1 as well as C2, so the
/// self-test and `hb stop` always measure the worst case. A hang leaves the pin at either
/// level.
#[embassy_executor::task]
pub async fn heartbeat_task(mut pin: Output<'static>) {
    let mut ticker = Ticker::every(Duration::from_millis(HEARTBEAT_HALF_PERIOD_MS));
    loop {
        ticker.next().await;
        if is_inhibited() {
            pin.set_low();
            // The edges that did not come are not made up for afterwards.
            ticker.reset();
        } else if loop_alive() {
            pin.toggle();
        }
    }
}

/// The KILL pin, tied to the `MCP23017` `/RESET` pin.
///
/// The output latch is set low once, before the output driver is ever enabled, and is never
/// changed again. The only thing that changes afterwards is whether the driver is enabled.
///
/// Outside a panic the only way to get one is [`KillPin::at_boot`], and both the heartbeat and
/// the expander driver need one. So nothing can switch an output on before the KILL at boot.
pub struct KillPin {
    pin: Flex<'static>,
}

impl KillPin {
    /// Takes the pin and pulls `/RESET` low for [`KILL_HOLD_MS`]. After a fast MCU reset (a
    /// brownout while cranking) the expander can still hold its old output latches.
    pub async fn at_boot(gpio: KillGpio) -> Self {
        let mut kill = Self::new(gpio);
        kill.assert();
        Timer::after(Duration::from_millis(KILL_HOLD_MS)).await;
        kill.release();
        kill
    }

    /// Takes the pin from whoever has it. Only the panic handler has a [`PanicInfo`].
    pub fn for_panic(_: &PanicInfo) -> Self {
        // SAFETY: the firmware does not go on, so the pin has no other user any more.
        Self::new(unsafe { KillGpio::steal() })
    }

    /// Takes the pin as an input with no pull resistor and the output latch low.
    fn new(gpio: KillGpio) -> Self {
        let mut pin = Flex::new(gpio);
        pin.set_output_enable(false);
        pin.set_level(Level::Low);
        pin.apply_output_config(&OutputConfig::default().with_pull(Pull::None));
        pin.apply_input_config(&InputConfig::default().with_pull(Pull::None));
        pin.set_input_enable(true);
        Self { pin }
    }

    /// KILL: drives `/RESET` low.
    #[inline]
    pub fn assert(&mut self) {
        #[cfg(feature = "test-single-path")]
        if KILL_DISABLED.load(Ordering::Relaxed) {
            return;
        }
        self.pin.set_level(Level::Low);
        self.pin.set_output_enable(true);
        KILLED.store(true, Ordering::Relaxed);
    }

    /// Stops driving the pin. `/RESET` then follows the heartbeat circuit again.
    #[inline]
    pub fn release(&mut self) {
        KILLED.store(false, Ordering::Relaxed);
        self.pin.set_output_enable(false);
    }

    /// Reads the `/RESET` line: `true` means the expander is out of reset.
    #[cfg(feature = "bench")]
    #[inline]
    pub fn reset_line_high(&self) -> bool {
        self.pin.is_high()
    }
}
