//! The sleeps of the processor: the short ones of a parked module
//! ([`Next::Rest`](rstart_core::control::Next::Rest)), and the long one that spares a nearly empty
//! battery ([`Next::Sleep`](rstart_core::control::Next::Sleep)).
//!
//! # The short sleep
//! A light sleep. The memory and every pin keep their state, and the CPU, both serial lines and the
//! timers stand still. Afterwards `esp-hal` moves the clock on by the time that the RTC timer
//! counted. The timer or a byte from the modem ends it, in a bench build one from the console too.
//! What woke the chip, and what comes until it is awake, is lost.
//!
//! The heartbeat stands still as well, and the KILL pin stays low. `MWDT0` has no clock, so the RTC
//! watchdog guards the sleep and nothing else: after [`WATCHDOG_S`] it resets everything but the RTC
//! part of the chip, and should that not help, all of it [`WATCHDOG_LAST_S`] later. Every pin is an
//! input after either, and the boot begins with KILL.

use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, RawMutex};
use esp_hal::peripherals::{LPWR, RTC_TIMER};
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};
use esp_hal::rtc_cntl::{wakeup_cause, Rtc, Rwdt, RwdtStage, RwdtStageAction, WakeupSource};
use esp_hal::time::{Duration, Instant};

use crate::woken::Woken;
use crate::{ble_driver, boards, failsafe, modem_uart, restarts};

/// Whether this build can sleep for a moment: Wi-Fi does not outlast it, and the dry check of the
/// heartbeat takes KILL away.
pub const POSSIBLE: bool = boards::CAN_REST
    && (boards::PARKED_REST || cfg!(feature = "bench"))
    && !cfg!(feature = "wifi-dev")
    && !cfg!(feature = "test-single-path");

/// Three times the longest rest.
const WATCHDOG_S: u64 = 15;
/// Both together, and the boot after them, stay under 20 s.
const WATCHDOG_LAST_S: u64 = 2;
/// Opens the registers of the RTC watchdog.
const WATCHDOG_KEY: u32 = 0x50D8_3AA1;

/// Everything that sleeps goes through here.
pub struct Sleeper {
    lpwr: LowPower<'static>,
    rtc: Rtc<'static>,
}

impl Sleeper {
    pub fn new(lpwr: LPWR<'static>, timer: RTC_TIMER<'static>) -> Self {
        Self {
            lpwr: LowPower::new(lpwr),
            rtc: Rtc::new(timer),
        }
    }

    /// Sleeps for `max_ms` at most. Only for a parked module with KILL held.
    pub fn rest(&mut self, max_ms: u64) -> Woken {
        self.light_sleep(Duration::from_millis(max_ms), false)
    }

    /// The same sleep, with nothing to end it but the watchdog.
    #[cfg(feature = "bench")]
    pub fn hang(&mut self) -> Woken {
        self.light_sleep(Duration::from_secs(3_600), true)
    }

    /// The RTC timer, which counts through every sleep and every reset but the one at power-up.
    #[cfg(feature = "bench")]
    pub fn rtc_time(&self) -> Duration {
        self.rtc.time_since_power_up()
    }

    fn light_sleep(&mut self, max: Duration, only_timer: bool) -> Woken {
        CriticalSectionRawMutex::new().lock(|| {
            // Looked at with the interrupts off, so nothing changes before the sleep begins.
            if !failsafe::is_killed() || ble_driver::is_radio_on() || modem_uart::data_waits() {
                return Woken::NoSleep;
            }
            let began = Instant::now();
            self.lpwr.set_wakeup_deadline(began + max);
            let sources = wakeup_sources();
            if only_timer {
                set_wakeup_sources(1 << WakeupSource::Timer as u32);
            }
            restarts::note_sleep(true);
            start_watchdog(&mut self.rtc.rwdt);
            self.lpwr.sleep_light(RtcSleepConfig::default());
            self.rtc.rwdt.disable();
            restarts::note_sleep(false);
            set_wakeup_sources(sources);
            // The timer behind every `Timer` stood still.
            esp_rtos::rearm_alarm();
            let cause = wakeup_cause();
            Woken::after(
                began.elapsed().as_millis(),
                cause.contains(WakeupSource::Uart1),
                cause.contains(WakeupSource::Uart0),
            )
        })
    }

    /// The deep sleep. Its end is a boot.
    pub fn hibernate(&mut self, secs: u32) -> ! {
        // A light sleep leaves the PLL forced on, which `esp-hal` does not take back.
        LPWR::regs().options0().modify(|_, w| {
            w.bbpll_force_pu().clear_bit();
            w.bbpll_i2c_force_pu().clear_bit()
        });
        // The serial lines have no power in it.
        set_wakeup_sources(0);
        self.lpwr
            .set_wakeup_deadline(Instant::now() + Duration::from_secs(secs.into()));
        self.lpwr.sleep_deep(RtcSleepConfig::deep())
    }
}

/// The RTC watchdog, which `esp-hal` would stop during a sleep.
fn start_watchdog(rwdt: &mut Rwdt) {
    rwdt.set_timeout(RwdtStage::Stage0, Duration::from_secs(WATCHDOG_S));
    // `esp-hal` halves the time of every stage, but the chip doubles only that of the first.
    rwdt.set_timeout(RwdtStage::Stage1, Duration::from_secs(2 * WATCHDOG_LAST_S));
    rwdt.enable();
    rwdt.set_stage_action(RwdtStage::Stage0, RwdtStageAction::ResetCore);
    rwdt.set_stage_action(RwdtStage::Stage1, RwdtStageAction::ResetSystem);
    let regs = LPWR::regs();
    // SAFETY: the key and 0 are the two values that this register is meant for.
    regs.wdtwprotect()
        .write(|w| unsafe { w.bits(WATCHDOG_KEY) });
    regs.wdtconfig0()
        .modify(|_, w| w.wdt_pause_in_slp().clear_bit());
    // SAFETY: as above.
    regs.wdtwprotect().write(|w| unsafe { w.bits(0) });
    rwdt.feed();
}

/// The bits of [`WakeupSource`] that may end a sleep.
fn wakeup_sources() -> u32 {
    LPWR::regs().wakeup_state().read().wakeup_ena().bits()
}

fn set_wakeup_sources(sources: u32) {
    // SAFETY: only bits that `esp-hal` has set itself, or that its `WakeupSource` names.
    LPWR::regs()
        .wakeup_state()
        .modify(|_, w| unsafe { w.wakeup_ena().bits(sources) });
}
