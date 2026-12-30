//! LilyGo T-SIM7080G-S3: ESP32-S3 with 16 MB Flash and 8 MB PSRAM, a `SIM7080G` modem and an
//! `AXP2101` power chip.
//!
//! # Pins (docs/build.md, "Pins")
//! | GPIO | Function |
//! |---|---|
//! | 1 / 2 | I2C SCL / SDA to the `MCP23017`; the board pulls them up from the power chip's ALDO2 |
//! | 8 / 9 / 10 | `START_SENSE` / `BRAKE_SENSE` / `VBAT_SENSE` (`ADC1`) |
//! | 11 / 13 | `TWAI` TX / RX (engine bus) |
//! | 14 / 17 / 18 / 47 | `MCP2515` SCK / MOSI / MISO / CS (body bus, receive only) |
//! | 16 | KY-028 cabin sensor output (`ADC2_CH5`), never driven |
//! | 21 | Heartbeat, a 20 Hz software toggle |
//! | 44 | `CAN_PWR_EN` (active low) |
//! | 48 | KILL: an input normally, output-low to kill, never driven high |
//!
//! Inside the board: power chip I2C SCL 7 and SDA 15, modem UART RX 4 and TX 5, PWRKEY 41,
//! DTR 42, RI 3 (not used).

use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, AdcPin, Attenuation};
use esp_hal::gpio::{AnyPin, Level, Output, OutputConfig};
use esp_hal::i2c::master::{Config as I2cConfig, I2c};
use esp_hal::peripherals::{
    ADC1, ADC2, GPIO10, GPIO15, GPIO16, GPIO21, GPIO41, GPIO42, GPIO48, GPIO7, GPIO8, GPIO9, I2C0,
    USB_DEVICE,
};
use esp_hal::uart::{Uart, UartRx};
#[cfg(feature = "bench")]
use esp_hal::usb::usb_serial_jtag::{UsbSerialJtag, UsbSerialJtagRx};
use esp_hal::{Async, Blocking};
use esp_println::println;
use rstart_proto::OtaBoard;

use crate::at::ModemConfig;
use crate::inputs_adc::CABIN_SAMPLES;
use crate::modem_uart::ModemUart;
use crate::timed_i2c::TimedI2c;

// The chips that only this board has.
#[path = "../axp2101.rs"]
mod axp2101;
#[path = "../sim7080g.rs"]
mod sim7080g;

use axp2101::{Axp2101, AXP2101_ADDR};
use sim7080g::Sim7080g;

/// Whose updates this board takes, and the marker in its images.
pub const OTA_BOARD: OtaBoard = OtaBoard::LilyGo;

pub type KillGpio = GPIO48<'static>;
pub type HeartbeatGpio = GPIO21<'static>;
pub type StartSenseGpio = GPIO8<'static>;
pub type BrakeSenseGpio = GPIO9<'static>;
pub type VbatSenseGpio = GPIO10<'static>;

/// Moves this board's pins and the peripherals that only it uses out of `$p`, which keeps the
/// others. It is a macro because a function cannot take a part of `$p`.
macro_rules! take_parts {
    ($p:ident) => {
        $crate::boards::Parts {
            kill: $p.GPIO48,
            heartbeat: $p.GPIO21,
            console: $p.USB_DEVICE,
            modem_power: $crate::boards::ModemPowerParts {
                i2c: $p.I2C0,
                scl: $p.GPIO7,
                sda: $p.GPIO15,
                pwrkey: $p.GPIO41,
                dtr: $p.GPIO42,
                rx: $p.GPIO4.into(),
                tx: $p.GPIO5.into(),
            },
            scl: $p.GPIO1.into(),
            sda: $p.GPIO2.into(),
            start_sense: $p.GPIO8,
            brake_sense: $p.GPIO9,
            vbat_sense: $p.GPIO10,
            cabin: ($p.ADC2, $p.GPIO16),
            can_power: $p.GPIO44.into(),
            can_tx: $p.GPIO11.into(),
            can_rx: $p.GPIO13.into(),
            sck: $p.GPIO14.into(),
            mosi: $p.GPIO17.into(),
            miso: $p.GPIO18.into(),
            cs: $p.GPIO47.into(),
        }
    };
}
pub(crate) use take_parts;

/// The chip's own USB port.
pub type ConsolePort = USB_DEVICE<'static>;
#[cfg(feature = "bench")]
pub type ConsoleRx = UsbSerialJtagRx<'static, Async>;

pub struct Console {
    #[cfg_attr(not(feature = "bench"), allow(dead_code))]
    usb: ConsolePort,
}

impl Console {
    /// The port prints without any setup.
    pub fn open(usb: ConsolePort) -> Self {
        Self { usb }
    }

    /// The receiving half, for the bench commands.
    #[cfg(feature = "bench")]
    pub fn into_rx(self) -> ConsoleRx {
        UsbSerialJtag::new(self.usb).into_async().split().0
    }
}

/// The power chip's bus, and the modem's pins.
pub struct ModemPowerParts {
    pub i2c: I2C0<'static>,
    pub scl: GPIO7<'static>,
    pub sda: GPIO15<'static>,
    pub pwrkey: GPIO41<'static>,
    pub dtr: GPIO42<'static>,
    /// The modem's UART, as the ESP32 sees it.
    pub rx: AnyPin<'static>,
    pub tx: AnyPin<'static>,
}

type PmuBus = TimedI2c<I2c<'static, Async>>;

pub type Modem = Sim7080g<'static, ModemUart, Output<'static>, Output<'static>, PmuBus>;

/// The power chip, which supplies the modem and the I2C pull-ups of the expander's bus.
pub struct ModemPower {
    pmu: Axp2101<PmuBus>,
    pwrkey: GPIO41<'static>,
    dtr: GPIO42<'static>,
    rx: AnyPin<'static>,
    tx: AnyPin<'static>,
}

impl ModemPower {
    /// Sets the power chip up. The expander cannot be reached before that.
    pub async fn up(parts: ModemPowerParts) -> Self {
        let bus = I2c::new(parts.i2c, I2cConfig::default())
            .expect("I2C0 init")
            .with_sda(parts.sda)
            .with_scl(parts.scl)
            .into_async();
        let mut pmu = Axp2101::new_with_addr(TimedI2c(bus), AXP2101_ADDR);
        let pmu_ok = pmu.init().await.is_ok();
        println!("pmu: {}", if pmu_ok { "ok" } else { "setup failed" });
        Self {
            pmu,
            pwrkey: parts.pwrkey,
            dtr: parts.dtr,
            rx: parts.rx,
            tx: parts.tx,
        }
    }

    /// The modem's driver on `uart`, and the receiving half for its task. The modem stays as it is
    /// until the driver's `power_on`.
    pub fn modem(
        self,
        uart: Uart<'static, Blocking>,
        cfg: ModemConfig<'static>,
    ) -> (UartRx<'static, Async>, Modem) {
        let uart = uart.with_rx(self.rx).with_tx(self.tx);
        let (rx, tx) = uart.into_async().split();
        // PWRKEY goes through an inverting NPN stage: the pin must rest LOW (released).
        let pwrkey = Output::new(self.pwrkey, Level::Low, OutputConfig::default());
        let dtr = Output::new(self.dtr, Level::Low, OutputConfig::default());
        let modem = Sim7080g::new(ModemUart(tx), pwrkey, dtr, self.pmu, cfg);
        (rx, modem)
    }
}

/// Only a rest needs to know, and this board has none.
pub fn is_modem_supplied() -> bool {
    true
}

/// This board never rests: nothing was built or measured for it.
pub const CAN_REST: bool = false;
pub const PARKED_REST: bool = false;

/// `ADC2` cannot be read while Wi-Fi is on, so the `wifi-dev` build has no cabin reading.
pub const HAS_CABIN_SENSOR: bool = !cfg!(feature = "wifi-dev");

pub type CabinParts = (ADC2<'static>, GPIO16<'static>);

/// Polls of the conversion-done flag allowed per sample before the reading is given up
/// (each poll is a few register reads; a conversion takes tens of microseconds).
const CABIN_MAX_POLLS: u32 = 10_000;

/// The KY-028 cabin sensor output on `ADC2`, 11 dB attenuation (about 0 to 3.1 V).
pub struct Cabin {
    adc: Adc<'static, ADC2<'static>, Blocking>,
    pin: AdcPin<GPIO16<'static>, ADC2<'static>, AdcCalCurve<ADC2<'static>>>,
}

impl Cabin {
    /// Takes `ADC2` and the pin, which is never driven. `ADC1` is not needed.
    pub fn new((adc2, pin): CabinParts, _adc1: &mut AdcConfig<ADC1<'static>>) -> Self {
        let mut cfg = AdcConfig::new();
        let pin = cfg.enable_pin_with_cal::<_, AdcCalCurve<ADC2<'static>>>(pin, Attenuation::_11dB);
        Self {
            adc: Adc::new(adc2, cfg),
            pin,
        }
    }

    /// The pin voltage in mV, averaged over [`CABIN_SAMPLES`]; `None` if a conversion did not
    /// finish (the wait is bounded, so it can never stall the supervisory loop).
    pub fn read_mv(&mut self, _adc1: &mut Adc<'static, ADC1<'static>, Blocking>) -> Option<u16> {
        let mut sum = 0u32;
        for _ in 0..CABIN_SAMPLES {
            let mut polls = 0u32;
            let mv = loop {
                match self.adc.read_oneshot(&mut self.pin) {
                    Ok(mv) => break mv,
                    // Not finished yet (`WouldBlock`); the driver has no other error.
                    Err(_) if polls < CABIN_MAX_POLLS => polls += 1,
                    Err(_) => return None,
                }
            };
            sum += u32::from(mv);
        }
        Some(((sum + CABIN_SAMPLES / 2) / CABIN_SAMPLES) as u16)
    }
}
