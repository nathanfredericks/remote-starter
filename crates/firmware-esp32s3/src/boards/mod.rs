//! The boards that the firmware runs on, one file each. The feature `board-lilygo` (the default)
//! or `board-waveshare` picks one, and only this file asks which.
//!
//! Every board file provides the same names, so one that is missing does not compile:
//!
//! | Name | What it is |
//! |---|---|
//! | `OTA_BOARD` | Whose updates the board takes, and the marker in its images |
//! | `KillGpio`, `HeartbeatGpio` | The two pins of [`crate::failsafe`] |
//! | `StartSenseGpio`, `BrakeSenseGpio`, `VbatSenseGpio` | The sense inputs, all on `ADC1` |
//! | `take_parts!` | Moves this board's pins and own peripherals into [`Parts`] |
//! | `ConsolePort`, `Console`, `ConsoleRx` | Where the log goes and the bench commands come from |
//! | `ModemPowerParts`, `ModemPower`, `Modem` | The modem with its pins, its supply and its driver |
//! | `is_modem_supplied` | Whether the modem may have something to say |
//! | `CabinParts`, `Cabin`, `HAS_CABIN_SENSOR` | The input of the cabin sensor |
//! | `CAN_REST` | Whether [`crate::rest`] was written for the board: the modem's line can end a sleep |
//! | `PARKED_REST` | Whether the processor may sleep for a few seconds at a time while parked. A bench build needs `rest on` besides |
//!
//! A board file also declares the drivers of the chips that only its board has. Its
//! `Console::into_rx` must keep the sending half of a UART: dropping that disconnects the pin,
//! and nothing would print any more.

use esp_hal::gpio::AnyPin;

#[cfg(all(feature = "board-lilygo", feature = "board-waveshare"))]
compile_error!(
    "two boards are picked: board-waveshare needs --no-default-features, which drops board-lilygo"
);
#[cfg(not(any(feature = "board-lilygo", feature = "board-waveshare")))]
compile_error!("no board is picked: add board-lilygo or board-waveshare");

#[cfg(feature = "board-lilygo")]
mod lilygo;
#[cfg(feature = "board-lilygo")]
pub use lilygo::*;

#[cfg(all(feature = "board-waveshare", not(feature = "board-lilygo")))]
mod waveshare;
#[cfg(all(feature = "board-waveshare", not(feature = "board-lilygo")))]
pub use waveshare::*;

/// What the board brings to the drivers. Nothing in it is set up: KILL comes first.
pub struct Parts {
    pub kill: KillGpio,
    pub heartbeat: HeartbeatGpio,
    pub console: ConsolePort,
    pub modem_power: ModemPowerParts,
    /// The expander's I2C bus.
    pub scl: AnyPin<'static>,
    pub sda: AnyPin<'static>,
    pub start_sense: StartSenseGpio,
    pub brake_sense: BrakeSenseGpio,
    pub vbat_sense: VbatSenseGpio,
    pub cabin: CabinParts,
    /// `CAN_PWR_EN`, active low.
    pub can_power: AnyPin<'static>,
    /// The engine bus.
    pub can_tx: AnyPin<'static>,
    pub can_rx: AnyPin<'static>,
    /// The `MCP2515` of the body bus.
    pub sck: AnyPin<'static>,
    pub mosi: AnyPin<'static>,
    pub miso: AnyPin<'static>,
    pub cs: AnyPin<'static>,
}
