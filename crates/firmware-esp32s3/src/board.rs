//! The real drivers, as the core's [`Car`](rstart_core::control::Car) takes them.

use core::fmt::Arguments;

use embassy_time::{Duration, Timer};
use esp_hal::gpio::Output;
use esp_hal::i2c::master::I2c;
use esp_hal::peripherals::TIMG0;
use esp_hal::rng::Rng;
use esp_hal::spi::master::Spi;
use esp_hal::Async;
use esp_println::println;
use rstart_core::control::Board;
use rstart_core::{Clock, Csprng, HardwareWatchdog};

use crate::ble_driver::EspBleRadio;
use crate::can_drivers::{CsSpiDevice, DualCanBus};
use crate::flash_ota::{AsyncFlashAdapter, EspWatchdog, RawFlash};
use crate::inputs_adc::EspSafetyInputs;
#[cfg(feature = "wifi-dev")]
use crate::link::DualLink;
use crate::mcp23017::Mcp23017;
use crate::modem_uart::ModemUart;
use crate::ota_storage::EspOtaStorage;
#[cfg(not(feature = "wifi-dev"))]
use crate::sim7080g::Sim7080g;
use crate::timed_i2c::TimedI2c;
use crate::{config, failsafe, restarts};

type I2cBus = TimedI2c<I2c<'static, Async>>;

pub struct EspBoard;

impl Board for EspBoard {
    type Clock = EmbassyClock;
    type Outputs = Mcp23017<I2cBus>;
    type Inputs = EspSafetyInputs;
    type Can = DualCanBus<CsSpiDevice<Spi<'static, Async>, Output<'static>>, Output<'static>>;
    type Alive = EspAlive;
    #[cfg(not(feature = "wifi-dev"))]
    type Modem = Sim7080g<'static, ModemUart, Output<'static>, Output<'static>, I2cBus>;
    #[cfg(feature = "wifi-dev")]
    type Modem = DualLink<'static, ModemUart, Output<'static>, Output<'static>, I2cBus>;
    type Radio = EspBleRadio;
    type Flash = AsyncFlashAdapter<'static>;
    type Slots = EspOtaStorage<RawFlash<'static>>;
    type Rng = EspCsprng;
    #[cfg(feature = "bench")]
    type Hooks = crate::bench_console::BenchConsole;
    #[cfg(not(feature = "bench"))]
    type Hooks = rstart_core::control::NoHooks;

    fn print(line: Arguments<'_>) {
        println!("{}", line);
    }

    fn forget_crashes() {
        restarts::forget_crashes();
    }
}

/// Monotonic millisecond clock: the uptime plus [`rstart_core::clock::BOOT_BASE_MS`], so times
/// restored from before this boot are representable.
#[derive(Clone)]
pub struct EmbassyClock;

impl Clock for EmbassyClock {
    fn now_ms(&self) -> u64 {
        config::mono_now_ms()
    }

    async fn sleep_ms(&self, ms: u64) {
        Timer::after(Duration::from_millis(ms)).await;
    }
}

/// The heartbeat, which stops when it is no longer kicked, and the hardware watchdog.
pub struct EspAlive(pub EspWatchdog<TIMG0<'static>>);

impl HardwareWatchdog for EspAlive {
    fn feed(&mut self) {
        failsafe::kick();
        self.0.feed();
    }
}

/// The hardware random number generator.
pub struct EspCsprng(pub Rng);

impl Csprng for EspCsprng {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        self.0.read(dest);
    }
}
