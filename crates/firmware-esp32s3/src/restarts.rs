//! Why the chip started, and the two words of [`rstart_core::restarts`] in RTC memory, which
//! keep their values through a watchdog or software reset. `esp-hal` clears them at power-up.

use esp_hal::rtc_cntl::SocResetReason;
use esp_println::println;
use rstart_core::restarts::{crashes_in_a_row, kept_word, resting_word, RestHistory};

use crate::config::FIRMWARE_VERSION;

#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut KEPT: u32 = 0;

/// [`resting_word`] while the processor sleeps, otherwise what [`RestHistory::word`] says.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut SLEEP: u32 = 0;

fn keep_sleep(word: u32) {
    // SAFETY: as in `keep`.
    unsafe { (&raw mut SLEEP).write_volatile(word) }
}

/// Right before a sleep that a parked module may take (`true`), and right after it.
pub fn note_sleep(sleeps: bool) {
    keep_sleep(if sleeps {
        resting_word(FIRMWARE_VERSION)
    } else {
        RestHistory::Fine.word(FIRMWARE_VERSION)
    });
}

/// How the last start ended.
pub struct LastStart {
    /// How many starts in a row have crashed.
    pub crashes: u32,
    pub rests: RestHistory,
    /// For the report of `rest hang`.
    #[cfg(feature = "bench")]
    pub by_rtc_watchdog: bool,
    #[cfg(feature = "bench")]
    pub sleep_was_marked: bool,
}

fn keep(count: u32) {
    // SAFETY: only the main task calls this module.
    unsafe { (&raw mut KEPT).write_volatile(kept_word(count)) }
}

/// Counts this start and prints why it came about. Call it once per boot.
pub fn count_start() -> LastStart {
    let reason = esp_hal::system::reset_reason();
    // A panic ends in a software reset, a hang in the watchdog. A restart on purpose is taken
    // out by `forget_crashes`.
    let crash_reset = matches!(
        reason,
        Some(SocResetReason::CoreMwdt0 | SocResetReason::CoreSw)
    );
    // It runs only during a sleep, and in the bootloader.
    let by_rtc_watchdog = matches!(
        reason,
        Some(SocResetReason::CoreRtcWdt | SocResetReason::SysRtcWdt)
    );
    let power_lost = matches!(
        reason,
        None | Some(
            SocResetReason::ChipPowerOn
                | SocResetReason::SysBrownOut
                | SocResetReason::CorePwrGlitch
                | SocResetReason::CoreDeepSleep
        )
    );
    // SAFETY: as in `keep`.
    let (kept, slept) = unsafe {
        (
            (&raw const KEPT).read_volatile(),
            (&raw const SLEEP).read_volatile(),
        )
    };
    let rests = RestHistory::at_start(slept, FIRMWARE_VERSION, by_rtc_watchdog, power_lost);
    keep_sleep(rests.word(FIRMWARE_VERSION));
    let crashes = crashes_in_a_row(kept, crash_reset && rests != RestHistory::JustFailed);
    keep(crashes + 1);
    println!("reset reason: {:?}, crashes in a row: {}", reason, crashes);
    if !rests.allows_rest() {
        println!("rest: off until the next power-up or update, because a sleep did not end");
    }
    LastStart {
        crashes,
        rests,
        #[cfg(feature = "bench")]
        by_rtc_watchdog,
        #[cfg(feature = "bench")]
        sleep_was_marked: slept == resting_word(FIRMWARE_VERSION),
    }
}

/// The next start counts afresh: this one did not crash early, it ends on purpose, or the next
/// one runs another image.
pub fn forget_crashes() {
    keep(0);
}
