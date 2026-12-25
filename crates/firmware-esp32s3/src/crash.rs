//! What a crash does: every output off at once, then a restart, in about a second. A hardware
//! exception and a write past the end of a stack end here too, since `esp-hal` panics on both.
//! If this code hangs, the hardware watchdog resets the chip, with KILL held until then.
//!
//! The reset of the chip ends KILL, and `/RESET` may rise again while the heartbeat pump is
//! still charged. The outputs stay off all the same: KILL made every expander pin an input, and
//! the next boot asserts KILL again before it starts the heartbeat.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, RawMutex};
use esp_backtrace::Backtrace;
use esp_hal::delay::Delay;
use esp_println::println;

use crate::failsafe::KillPin;
use crate::mcp23017::KILL_HOLD_MS;

/// Printing can crash as well, for example after a stack overflow. It is tried once.
static PRINTED: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut kill = KillPin::for_panic(info);
    kill.assert();
    CriticalSectionRawMutex::new().lock(|| {
        // Until the interrupts were off, another thread could still release KILL.
        kill.assert();
        if !PRINTED.swap(true, Ordering::Relaxed) {
            println!("*** PANIC: {}", info);
            for frame in Backtrace::capture().frames() {
                println!("0x{:x}", frame.program_counter());
            }
        }
        // The expander resets within 1 µs. The hold also outlasts an I2C frame that was under
        // way, and gives the last line time to leave the UART.
        Delay::new().delay_millis(KILL_HOLD_MS as u32);
        esp_hal::system::software_reset()
    })
}
