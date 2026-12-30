//! Waveshare ESP32-S3-SIM7670G-4G, version 2 ("VER 2.0" on its back): ESP32-S3R8 with 16 MB Flash
//! and 8 MB PSRAM, a `SIM7670G` modem and a `CH343P` serial chip on the USB-C socket. No camera, no
//! SD card and no battery are fitted, and every switch on its back is off.
//!
//! # Pins (docs/build.md, "Pins")
//! The last column is the pin from a reset until the firmware sets it up.
//!
//! | GPIO | Function | From a reset |
//! |---|---|---|
//! | 2 | Supply of the GPS antenna: high during a search, low otherwise. May be left open. Never join it to the antenna while R69 is in place: about 0.3 A would flow into the low pin | floats: off |
//! | 4 | KILL: an input normally, output-low to kill, never driven high | floats: KILL is not sent |
//! | 5 | KY-028 cabin sensor output (`ADC1`), never driven | floats |
//! | 6 | Heartbeat, a 20 Hz software toggle | floats: no heartbeat, so `/RESET` falls |
//! | 7 / 12 / 14 / 41 | `MCP2515` MISO / MOSI / SCK / CS (body bus, receive only) | float |
//! | 8 / 9 / 10 | `START_SENSE` / `BRAKE_SENSE` / `VBAT_SENSE` (`ADC1`) | float |
//! | 11 / 13 | `TWAI` TX / RX (engine bus) | float |
//! | 39 | `CAN_PWR_EN` (active low) | pulled up: off |
//! | 42 / 1 | I2C SDA / SCL to the `MCP23017`; their pull-up resistors are on the logic board | float |
//!
//! GPIO 4, 5 and 6 also go to the SD socket, 7 to 14, 39, 41 and 42 to the camera socket. The cabin
//! sensor sits between KILL and the heartbeat, because a driven pin there could defeat both stops
//! through a solder bridge.
//!
//! Inside the board: modem UART RX 17 and TX 18, DTR 45, RI 40 (not used), modem supply 21, and the
//! serial chip on 43 and 44. GPIO 45 is also the strapping pin for the flash voltage and must be low
//! at a reset. GPIO 33 to 37 belong to the PSRAM. GPIO 0, 3 and 46 are strapping pins and stay
//! unused.

#[cfg(feature = "bench")]
use embedded_io_async::{ErrorType, Read};
use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, AdcPin, Attenuation};
use esp_hal::efuse;
use esp_hal::gpio::{AnyPin, DriveStrength, Flex, Level, Output, OutputConfig};
use esp_hal::peripherals::{
    ADC1, GPIO, GPIO10, GPIO2, GPIO21, GPIO4, GPIO43, GPIO44, GPIO45, GPIO5, GPIO6, GPIO8, GPIO9,
    UART0,
};
use esp_hal::uart::{Config as UartConfig, Uart, UartRx};
#[cfg(feature = "bench")]
use esp_hal::uart::{UartTx, WakeupConfig};
use esp_hal::{Async, Blocking};
use esp_println::println;
use rstart_proto::OtaBoard;

use crate::at::ModemConfig;
use crate::inputs_adc::CABIN_SAMPLES;
use crate::modem_uart::ModemUart;
#[cfg(feature = "bench")]
use crate::rest;

// The modem that only this board has.
#[path = "../sim7670g.rs"]
mod sim7670g;

use sim7670g::Sim7670g;

/// Whose updates this board takes, and the marker in its images.
pub const OTA_BOARD: OtaBoard = OtaBoard::Waveshare;

pub type KillGpio = GPIO4<'static>;
pub type HeartbeatGpio = GPIO6<'static>;
pub type StartSenseGpio = GPIO8<'static>;
pub type BrakeSenseGpio = GPIO9<'static>;
pub type VbatSenseGpio = GPIO10<'static>;

/// Moves this board's pins and the peripherals that only it uses out of `$p`, which keeps the
/// others. It is a macro because a function cannot take a part of `$p`.
macro_rules! take_parts {
    ($p:ident) => {
        $crate::boards::Parts {
            kill: $p.GPIO4,
            heartbeat: $p.GPIO6,
            console: $crate::boards::ConsolePort {
                uart: $p.UART0,
                tx: $p.GPIO43,
                rx: $p.GPIO44,
            },
            modem_power: $crate::boards::ModemPowerParts {
                supply: $p.GPIO21,
                antenna: $p.GPIO2,
                dtr: $p.GPIO45,
                rx: $p.GPIO17.into(),
                tx: $p.GPIO18.into(),
            },
            scl: $p.GPIO1.into(),
            sda: $p.GPIO42.into(),
            start_sense: $p.GPIO8,
            brake_sense: $p.GPIO9,
            vbat_sense: $p.GPIO10,
            cabin: $p.GPIO5,
            can_power: $p.GPIO39.into(),
            can_tx: $p.GPIO11.into(),
            can_rx: $p.GPIO13.into(),
            sck: $p.GPIO14.into(),
            mosi: $p.GPIO12.into(),
            miso: $p.GPIO7.into(),
            cs: $p.GPIO41.into(),
        }
    };
}
pub(crate) use take_parts;

/// Speed of the console. A line is printed with the interrupts off, and the next safety tick waits
/// for it: 200 characters take 2.2 ms at this speed, and 17 ms at the usual 115200.
const CONSOLE_BAUD: u32 = 921_600;

/// `UART0` with the serial chip behind it. Nothing holds up its sending half, so a line takes the
/// same time with no computer connected.
pub struct ConsolePort {
    pub uart: UART0<'static>,
    pub tx: GPIO43<'static>,
    pub rx: GPIO44<'static>,
}

/// `println!` writes to `UART0` by itself. It needs the speed and the clock of this driver, which
/// must therefore never be dropped.
pub struct Console {
    #[cfg_attr(not(feature = "bench"), allow(dead_code))]
    uart: Uart<'static, Blocking>,
}

impl Console {
    pub fn open(port: ConsolePort) -> Self {
        let config = UartConfig::default().with_baudrate(CONSOLE_BAUD);
        let uart = Uart::new(port.uart, config).expect("UART0 init");
        Self {
            uart: uart.with_rx(port.rx).with_tx(port.tx),
        }
    }

    /// The receiving half, for the bench commands.
    #[cfg(feature = "bench")]
    pub fn into_rx(self) -> ConsoleRx {
        let (mut rx, tx) = self.uart.into_async().split();
        // The few bytes that end a sleep are lost.
        if rest::POSSIBLE && rx.enable_wakeup(&WakeupConfig::default()).is_err() {
            println!("bench: the console cannot wake the processor");
        }
        ConsoleRx { rx, _tx: tx }
    }
}

/// The receiving half of the console. It keeps the sending half for `println!`.
#[cfg(feature = "bench")]
pub struct ConsoleRx {
    rx: UartRx<'static, Async>,
    _tx: UartTx<'static, Async>,
}

#[cfg(feature = "bench")]
impl ErrorType for ConsoleRx {
    type Error = <UartRx<'static, Async> as ErrorType>::Error;
}

#[cfg(feature = "bench")]
impl Read for ConsoleRx {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        Read::read(&mut self.rx, buf).await
    }
}

/// The pins that reach the modem.
pub struct ModemPowerParts {
    pub supply: GPIO21<'static>,
    pub antenna: GPIO2<'static>,
    pub dtr: GPIO45<'static>,
    /// The modem's UART, as the ESP32 sees it.
    pub rx: AnyPin<'static>,
    pub tx: AnyPin<'static>,
}

pub type Modem = Sim7670g<'static, ModemUart, Output<'static>, Flex<'static>>;

/// The switch of the modem's supply, which is on while its pin is high. `None` on a board that is
/// not this one: its modem stays off and none of these pins is driven.
pub struct ModemPower(Option<ModemPins>);

struct ModemPins {
    supply: Output<'static>,
    antenna: Flex<'static>,
    rx: AnyPin<'static>,
    tx: AnyPin<'static>,
}

/// GPIO 21, which switches the modem's supply, in the register of the output levels.
const SUPPLY_BIT: u32 = 1 << 21;

/// Whether the modem's supply is switched on, from the level that its pin is driven to.
pub fn is_modem_supplied() -> bool {
    GPIO::regs().out().read().bits() & SUPPLY_BIT != 0
}

/// The size of the PSRAM in the chip as its eFuses tell it: 1 is 8 MB. The first version of this
/// board has 2 MB, and there the supply switch is on another pin.
const PSRAM_8_MB: u8 = 1;

impl ModemPower {
    /// Takes the modem's pins, with its supply off.
    pub async fn up(parts: ModemPowerParts) -> Self {
        let psram = efuse::read_field_le::<u8>(efuse::PSRAM_CAP)
            | efuse::read_field_le::<u8>(efuse::PSRAM_CAP_3) << 2;
        if psram != PSRAM_8_MB {
            println!("modem: stays off, this is no version 2 board (PSRAM code {psram}, not 1)");
            return Self(None);
        }
        let supply = Output::new(parts.supply, Level::Low, OutputConfig::default());
        // Low for good. The modem ignores it, but its own pull-up must not reach this strapping pin
        // at a reset. An `Output` leaves its pin as it is when it is dropped.
        let _ = Output::new(parts.dtr, Level::Low, OutputConfig::default());
        // An output that can read its own level, with the most current that a pin can give.
        let mut antenna = Flex::new(parts.antenna);
        antenna.set_low();
        antenna.apply_output_config(
            &OutputConfig::default().with_drive_strength(DriveStrength::_40mA),
        );
        antenna.set_output_enable(true);
        antenna.set_input_enable(true);
        Self(Some(ModemPins {
            supply,
            antenna,
            rx: parts.rx,
            tx: parts.tx,
        }))
    }

    /// The modem's driver on `uart`, and the receiving half for its task. The modem stays off
    /// until the driver's `power_on`.
    pub fn modem(
        self,
        uart: Uart<'static, Blocking>,
        cfg: ModemConfig<'static>,
    ) -> (UartRx<'static, Async>, Modem) {
        let (uart, supply, antenna) = match self.0 {
            Some(pins) => (
                uart.with_rx(pins.rx).with_tx(pins.tx),
                Some(pins.supply),
                Some(pins.antenna),
            ),
            None => (uart, None, None),
        };
        let (rx, tx) = uart.into_async().split();
        (rx, Sim7670g::new(ModemUart(tx), supply, antenna, cfg))
    }
}

pub const CAN_REST: bool = true;

/// Must stay `false` until these bench checks have passed on this board: the watchdog restarts a
/// module that does not wake, within 20 s and with every output off; its mark in RTC memory outlasts
/// that restart; 120,000 short sleeps end as they should; brake, START and battery read the same
/// after a sleep as before; a byte from the modem ends a sleep; and the pins of the modem's supply,
/// CAN's supply and KILL keep their levels in it. The console's `rest` commands are these checks.
/// Then, with `rest on`: the expander answers within 1.5 s of every rest, also in the cold, and the
/// 5 V supply stays at 4.5 V or more while the modem sends right after one (docs/checks.md, "Sleep
/// tests").
pub const PARKED_REST: bool = false;

/// `ADC1` can also be read while Wi-Fi is on.
pub const HAS_CABIN_SENSOR: bool = true;

pub type CabinParts = GPIO5<'static>;

/// The KY-028 cabin sensor output on `ADC1`, 11 dB attenuation (about 0 to 3.1 V).
pub struct Cabin {
    pin: AdcPin<GPIO5<'static>, ADC1<'static>, AdcCalCurve<ADC1<'static>>>,
}

impl Cabin {
    /// Adds the pin, which is never driven, to those that `ADC1` reads.
    pub fn new(pin: CabinParts, adc1: &mut AdcConfig<ADC1<'static>>) -> Self {
        Self {
            pin: adc1.enable_pin_with_cal(pin, Attenuation::_11dB),
        }
    }

    /// The pin voltage in mV, averaged over [`CABIN_SAMPLES`].
    pub fn read_mv(&mut self, adc1: &mut Adc<'static, ADC1<'static>, Blocking>) -> Option<u16> {
        let sum: u32 = (0..CABIN_SAMPLES)
            .map(|_| u32::from(adc1.read_blocking(&mut self.pin)))
            .sum();
        Some(((sum + CABIN_SAMPLES / 2) / CABIN_SAMPLES) as u16)
    }
}
