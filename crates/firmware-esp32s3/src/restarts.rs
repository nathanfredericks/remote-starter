//! Why the chip started, and the crash count of [`rstart_core::restarts`] in RTC memory, which
//! keeps its value through a watchdog or software reset.

use esp_hal::rtc_cntl::SocResetReason;
use esp_println::println;
use rstart_core::restarts::{crashes_in_a_row, kept_word};

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut KEPT: u32 = 0;

fn keep(count: u32) {
    // SAFETY: only the main task calls this module.
    unsafe { (&raw mut KEPT).write_volatile(kept_word(count)) }
}

/// Counts this start and prints why it came about. Call it once per boot. Returns how many
/// starts in a row have crashed before it.
pub fn count_start() -> u32 {
    let reason = esp_hal::system::reset_reason();
    // A panic ends in a software reset, a hang in the watchdog. A restart on purpose is taken
    // out by `forget_crashes`.
    let crash_reset = matches!(
        reason,
        Some(SocResetReason::CoreMwdt0 | SocResetReason::CoreSw)
    );
    // SAFETY: as in `keep`.
    let kept = unsafe { (&raw const KEPT).read_volatile() };
    let crashes = crashes_in_a_row(kept, crash_reset);
    keep(crashes + 1);
    println!("reset reason: {:?}, crashes in a row: {}", reason, crashes);
    crashes
}

/// The next start counts afresh: this one did not crash early, it ends on purpose, or the next
/// one runs another image.
pub fn forget_crashes() {
    keep(0);
}
