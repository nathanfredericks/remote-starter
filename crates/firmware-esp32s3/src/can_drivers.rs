//! Dual-bus CAN driver (docs/build.md, "CAN power switch and CAN boards"):
//! - **Engine bus (HS-CAN, 500 kbit/s)**: the ESP32-S3 `TWAI` controller, TX on pin D and RX on
//!   pin R of SN65HVD230 #1. The only frames ever sent are the OBD/UDS requests from
//!   [`rstart_core::VehicleCanState`].
//! - **Body bus (MS-CAN)**: a Microchip `MCP2515` on SPI, **receive only**. Its transceiver
//!   (SN65HVD230 #2) has pin D tied to its own VCC, so it cannot transmit, and this driver has
//!   no transmit code and never leaves listen-only mode (`CANCTRL = 0x60`). `INT` is not
//!   connected: the receive status is polled.
//! - **CAN power switch (`CAN_PWR_EN`)**: active low (AO3401A, 10 kΩ gate pull-up, so the rail
//!   is off at reset). It switches the `3V3_CAN` rail of both transceivers and the `MCP2515`.
//!
//! # Power sequencing
//! No pin may drive an unpowered chip. Powering down stops `TWAI`, turns the output drivers
//! of the [`CanPins`] off, and only then switches the rail off. Powering up
//! does the reverse: rail on, wait, `TWAI`, then SPI with CS idle high.
//!
//! While the rail is off, pull-downs in the ESP32 keep the pins from floating; they cannot feed the
//! unpowered chips. `TWAI` TX has none: the transceiver holds it with its own pull-up resistor to the
//! rail, and a low level there while the rail falls would send a pulse to the car's bus.

use core::task::Poll;

use embassy_futures::poll_once;
use embassy_time::{with_timeout, Duration, Instant, Timer};
use embedded_can::Frame;
use embedded_hal::digital::OutputPin;
use embedded_hal_async::spi::{Operation, SpiBus, SpiDevice};
use esp_hal::twai::{EspTwaiFrame, StandardId, Twai, TwaiConfiguration};
use rstart_core::{CanBus, CanBusId, CanFrame, HalError};

/// `GPIO` numbers of the pins at the CAN chips, except the body bus's MISO, whose pull-down is
/// always on.
pub struct CanPins {
    pub twai_tx: u8,
    pub twai_rx: u8,
    /// The body bus's SPI pins.
    pub sck: u8,
    pub mosi: u8,
    pub cs: u8,
}

/// Switches the pull-down resistor of one pin.
fn set_pull_down(gpio: u8, on: bool) {
    esp_hal::peripherals::IO_MUX::regs()
        .gpio(usize::from(gpio))
        .modify(|_, w| w.fun_wpd().bit(on));
}

/// Turns the output driver of one pin on or off without touching what is routed to it.
///
/// With the driver off the pin is high-impedance, whatever the peripheral behind it does:
/// `OEN_SEL` then makes `GPIO_ENABLE` decide. esp-hal leaves it to the peripheral, which would
/// go on driving the pin.
fn set_pin_drive(gpio: u8, on: bool) {
    let regs = esp_hal::peripherals::GPIO::regs();
    if gpio < 32 {
        let mask = 1u32 << gpio;
        if on {
            regs.enable_w1ts().write(|w| unsafe { w.bits(mask) });
        } else {
            regs.enable_w1tc().write(|w| unsafe { w.bits(mask) });
        }
    } else {
        let mask = 1u32 << (gpio - 32);
        if on {
            regs.enable1_w1ts().write(|w| unsafe { w.bits(mask) });
        } else {
            regs.enable1_w1tc().write(|w| unsafe { w.bits(mask) });
        }
    }
    regs.func_out_sel_cfg(usize::from(gpio))
        .modify(|_, w| w.oen_sel().bit(!on));
}

/// Minimal zero-allocation `SpiDevice` wrapper pairing an async `SpiBus` with a `CS` output pin.
pub struct CsSpiDevice<BUS, CS> {
    bus: BUS,
    cs: CS,
}

impl<BUS, CS: OutputPin> CsSpiDevice<BUS, CS> {
    /// Creates a new SPI device wrapper with `CS` de-asserted (HIGH).
    pub fn new(bus: BUS, mut cs: CS) -> Self {
        let _ = cs.set_high();
        Self { bus, cs }
    }
}

impl<BUS, CS> embedded_hal::spi::ErrorType for CsSpiDevice<BUS, CS>
where
    BUS: embedded_hal::spi::ErrorType,
{
    type Error = BUS::Error;
}

impl<BUS, CS> SpiDevice for CsSpiDevice<BUS, CS>
where
    BUS: SpiBus,
    CS: OutputPin,
{
    async fn transaction(
        &mut self,
        operations: &mut [Operation<'_, u8>],
    ) -> Result<(), Self::Error> {
        let _ = self.cs.set_low();
        let mut res = Ok(());
        for op in operations {
            res = match op {
                Operation::Read(buf) => self.bus.read(buf).await,
                Operation::Write(buf) => self.bus.write(buf).await,
                Operation::Transfer(read, write) => self.bus.transfer(read, write).await,
                Operation::TransferInPlace(buf) => self.bus.transfer_in_place(buf).await,
                Operation::DelayNs(_) => Ok(()),
            };
            if res.is_err() {
                break;
            }
        }
        let _ = self.bus.flush().await;
        let _ = self.cs.set_high();
        res
    }
}

/// Microchip `MCP2515` SPI instruction opcodes (Datasheet DS20001801J, Table 12-1).
pub mod mcp_cmd {
    /// Resets internal registers to default state and enters Configuration mode.
    pub const RESET: u8 = 0xC0;
    /// Reads data from the register beginning at the selected address.
    pub const READ: u8 = 0x03;
    /// Writes data to the register beginning at the selected address.
    pub const WRITE: u8 = 0x02;
    /// Quick polling command returning RX/TX status bits.
    pub const READ_STATUS: u8 = 0xA0;
    /// Reads Receive Buffer 0 starting at `RXB0SIDH` (`0x61`) and auto-clears `RX0IF`.
    pub const READ_RX_BUF0: u8 = 0x90;
    /// Reads Receive Buffer 1 starting at `RXB1SIDH` (`0x71`) and auto-clears `RX1IF`.
    pub const READ_RX_BUF1: u8 = 0x94;
}

/// Microchip `MCP2515` register addresses.
pub mod mcp_reg {
    /// `0x0E`: CAN Status register (`OPMOD[7:5]` reflects current operating mode).
    pub const CANSTAT: u8 = 0x0E;
    /// `0x0F`: CAN Control register (`REQOP[7:5]` requests operating mode).
    pub const CANCTRL: u8 = 0x0F;
    /// `0x28`: Configuration Register 3 (`PHSEG2[2:0]`, `WAKFIL`, `SOF`).
    pub const CNF3: u8 = 0x28;
    /// `0x29`: Configuration Register 2 (`BTLMODE`, `SAM`, `PHSEG1[5:3]`, `PRSEG[2:0]`).
    pub const CNF2: u8 = 0x29;
    /// `0x2A`: Configuration Register 1 (`SJW[7:6]`, `BRP[5:0]`).
    pub const CNF1: u8 = 0x2A;
    /// `0x2B`: CAN Interrupt Enable. Written `0x00`: `INT` is not connected.
    pub const CANINTE: u8 = 0x2B;
    /// `0x2C`: CAN Interrupt Flag (`bit 0` = `RX0IF`, `bit 1` = `RX1IF`).
    pub const CANINTF: u8 = 0x2C;
    /// `0x60`: Receive Buffer 0 Control (`RXM[6:5] = 0b11` receive any, `BUKT[2] = 1` rollover).
    pub const RXB0CTRL: u8 = 0x60;
    /// `0x70`: Receive Buffer 1 Control (`RXM[6:5] = 0b11` receive any).
    pub const RXB1CTRL: u8 = 0x70;
}

/// `CANCTRL.REQOP = 0b100`: Configuration mode (required to write `CNF1..CNF3`).
pub const CANCTRL_CONFIG_MODE: u8 = 0x80;
/// `CANCTRL.REQOP = 0b011`: Listen-Only mode (`0x60`). The `MCP2515` never drives the bus
/// and never acknowledges a frame. This driver uses no other operating mode.
pub const CANCTRL_LISTEN_ONLY: u8 = 0x60;

/// `MCP2515` bit timing (`CNF1`, `CNF2`, `CNF3`) for a crystal and a bit rate.
///
/// One time quantum is `TQ = 2 * (BRP + 1) / F_OSC`. Two layouts are tried, both sampling
/// at 62.5 %:
/// - 16 TQ per bit: Sync 1 + Prop 2 + PS1 7 + PS2 6 (`CNF2 = 0xB1`, `CNF3 = 0x05`);
/// - 8 TQ per bit: Sync 1 + Prop 1 + PS1 3 + PS2 3 (`CNF2 = 0x90`, `CNF3 = 0x02`).
///
/// 8 MHz at 125 kbit/s gives `BRP = 1`; 16 MHz at 125 kbit/s gives `BRP = 3`.
/// Returns `None` when neither layout divides exactly.
pub const fn mcp2515_cnf(crystal_hz: u32, bitrate: u32) -> Option<[u8; 3]> {
    if bitrate == 0 {
        return None;
    }
    let layouts: [(u32, u8, u8); 2] = [(16, 0xB1, 0x05), (8, 0x90, 0x02)];
    let mut i = 0;
    while i < layouts.len() {
        let (tq, cnf2, cnf3) = layouts[i];
        let div = 2 * tq * bitrate;
        if crystal_hz % div == 0 {
            let brp_plus_1 = crystal_hz / div;
            if brp_plus_1 >= 1 && brp_plus_1 <= 64 {
                return Some([(brp_plus_1 - 1) as u8, cnf2, cnf3]);
            }
        }
        i += 1;
    }
    None
}

// The configured crystal and bit rate must be reachable, or the build fails here.
const _: () = assert!(
    mcp2515_cnf(
        crate::config::MCP2515_CRYSTAL_HZ,
        crate::config::MS_CAN_BITRATE
    )
    .is_some(),
    "no MCP2515 bit timing for RSTART_MCP2515_CRYSTAL_HZ / RSTART_MS_CAN_BITRATE"
);

/// Async `MCP2515` driver: listen-only reception, status polled over SPI.
pub struct Mcp2515<SPI> {
    spi: SPI,
    cnf: [u8; 3],
}

impl<SPI: SpiDevice> Mcp2515<SPI> {
    /// Creates a new `MCP2515` driver for the given crystal and bit rate.
    pub fn new(spi: SPI, crystal_hz: u32, bitrate: u32) -> Result<Self, HalError> {
        let cnf = mcp2515_cnf(crystal_hz, bitrate).ok_or(HalError::Unsupported)?;
        Ok(Self { spi, cnf })
    }

    async fn write_reg(&mut self, reg: u8, val: u8) -> Result<(), HalError> {
        self.spi
            .write(&[mcp_cmd::WRITE, reg, val])
            .await
            .map_err(|_| HalError::BusFault)
    }

    async fn read_reg(&mut self, reg: u8) -> Result<u8, HalError> {
        let mut buf = [mcp_cmd::READ, reg, 0x00];
        self.spi
            .transfer_in_place(&mut buf)
            .await
            .map_err(|_| HalError::BusFault)?;
        Ok(buf[2])
    }

    /// Resets the `MCP2515`, writes the bit timing and enters listen-only mode.
    pub async fn init_listen_only(&mut self) -> Result<(), HalError> {
        self.spi
            .write(&[mcp_cmd::RESET])
            .await
            .map_err(|_| HalError::BusFault)?;
        Timer::after(Duration::from_millis(5)).await;

        // The chip is in configuration mode after a reset; make sure of it.
        let stat = self.read_reg(mcp_reg::CANSTAT).await?;
        if (stat & 0xE0) != CANCTRL_CONFIG_MODE {
            self.write_reg(mcp_reg::CANCTRL, CANCTRL_CONFIG_MODE)
                .await?;
            Timer::after(Duration::from_millis(2)).await;
        }

        self.write_reg(mcp_reg::CNF1, self.cnf[0]).await?;
        self.write_reg(mcp_reg::CNF2, self.cnf[1]).await?;
        self.write_reg(mcp_reg::CNF3, self.cnf[2]).await?;

        // Accept every frame in RXB0 (rolling over to RXB1) and RXB1.
        self.write_reg(mcp_reg::RXB0CTRL, 0x64).await?;
        self.write_reg(mcp_reg::RXB1CTRL, 0x60).await?;

        // No interrupts: `INT` is not connected. Clear the flags.
        self.write_reg(mcp_reg::CANINTE, 0x00).await?;
        self.write_reg(mcp_reg::CANINTF, 0x00).await?;

        self.write_reg(mcp_reg::CANCTRL, CANCTRL_LISTEN_ONLY)
            .await?;
        Timer::after(Duration::from_millis(2)).await;
        let mode = self.read_reg(mcp_reg::CANSTAT).await? & 0xE0;
        if mode != CANCTRL_LISTEN_ONLY {
            return Err(HalError::BusFault);
        }
        Ok(())
    }

    /// Prints the registers that show why [`Self::init_listen_only`] failed: all `00` or `FF`
    /// is a dead SPI link; the right `CNF` values with `CANSTAT` still `80` means the chip
    /// answers but never left configuration mode (no clock, or `RXCAN` held low).
    #[cfg(feature = "bench")]
    async fn print_registers(&mut self) {
        let mut regs = [0u8; 5];
        for (value, reg) in regs.iter_mut().zip([
            mcp_reg::CANSTAT,
            mcp_reg::CANCTRL,
            mcp_reg::CNF1,
            mcp_reg::CNF2,
            mcp_reg::CNF3,
        ]) {
            *value = self.read_reg(reg).await.unwrap_or(0xEE);
        }
        esp_println::println!(
            "mcp2515: canstat {:02X} canctrl {:02X} cnf {:02X?} (wrote {:02X?})",
            regs[0],
            regs[1],
            &regs[2..],
            self.cnf
        );
    }

    /// Polls the receive status once and returns a waiting frame, if there is one.
    pub async fn try_recv_frame(&mut self) -> Result<Option<CanFrame>, HalError> {
        let mut status_buf = [mcp_cmd::READ_STATUS, 0x00];
        self.spi
            .transfer_in_place(&mut status_buf)
            .await
            .map_err(|_| HalError::BusFault)?;
        let status = status_buf[1];

        if (status & 0x01) != 0 {
            return self.read_rx_buffer(mcp_cmd::READ_RX_BUF0).await;
        }
        if (status & 0x02) != 0 {
            return self.read_rx_buffer(mcp_cmd::READ_RX_BUF1).await;
        }
        Ok(None)
    }

    /// Reads one receive buffer. The chip clears the buffer's interrupt flag at the end of the
    /// read; clearing it again could throw away the next frame. `None` for a frame that is not
    /// a plain 11-bit data frame (extended ID, `SIDL` bit 3 `IDE`; or standard remote request,
    /// bit 4 `SRR`).
    async fn read_rx_buffer(&mut self, cmd: u8) -> Result<Option<CanFrame>, HalError> {
        let mut buf = [0u8; 14];
        buf[0] = cmd;
        self.spi
            .transfer_in_place(&mut buf)
            .await
            .map_err(|_| HalError::BusFault)?;

        let sidh = buf[1] as u16;
        let sidl = buf[2] as u16;
        if sidl & 0x18 != 0 {
            return Ok(None);
        }
        let id = (sidh << 3) | (sidl >> 5);
        let dlc = (buf[5] & 0x0F).min(8);
        let mut data = [0u8; 8];
        data.copy_from_slice(&buf[6..14]);

        Ok(Some(CanFrame { id, dlc, data }))
    }
}

/// Length of the receive queue inside esp-hal's async `TWAI` driver.
const TWAI_RX_QUEUE_LEN: usize = 32;

/// The frame as the decoder takes it, or `None` if it has an extended ID.
fn standard_frame(frame: &EspTwaiFrame) -> Option<CanFrame> {
    let embedded_can::Id::Standard(id) = frame.id() else {
        return None;
    };
    let src = frame.data();
    let len = src.len().min(8);
    let mut data = [0u8; 8];
    data[..len].copy_from_slice(&src[..len]);
    Some(CanFrame {
        id: id.as_raw(),
        dlc: frame.dlc().min(8) as u8,
        data,
    })
}

enum TwaiState {
    Stopped(TwaiConfiguration<'static, esp_hal::Async>),
    Running(Twai<'static, esp_hal::Async>),
    Empty,
}

/// ESP32-S3 `TWAI` (500 kbit/s) that can be stopped and started
/// with the CAN power rail.
pub struct EspTwai {
    state: TwaiState,
}

impl EspTwai {
    /// Wraps a configured, not yet started, async `TWAI` peripheral.
    pub fn new(cfg: TwaiConfiguration<'static, esp_hal::Async>) -> Self {
        Self {
            state: TwaiState::Stopped(cfg),
        }
    }

    fn start(&mut self) {
        self.state = match core::mem::replace(&mut self.state, TwaiState::Empty) {
            TwaiState::Stopped(cfg) => TwaiState::Running(cfg.start()),
            other => other,
        };
    }

    fn stop(&mut self) {
        self.state = match core::mem::replace(&mut self.state, TwaiState::Empty) {
            TwaiState::Running(twai) => TwaiState::Stopped(twai.stop()),
            other => other,
        };
    }

    /// Returns a frame that has already been received, without waiting. Overrun errors and
    /// extended-ID frames in front of it are dropped: to the caller, `None` means an empty
    /// queue. Limited to one full queue, since a bus-off controller reports that without end.
    fn try_recv(&mut self) -> Option<CanFrame> {
        let TwaiState::Running(twai) = &mut self.state else {
            return None;
        };
        for _ in 0..TWAI_RX_QUEUE_LEN {
            match poll_once(twai.receive_async()) {
                Poll::Pending => return None,
                Poll::Ready(Err(_)) => {}
                Poll::Ready(Ok(frame)) => {
                    if let Some(frame) = standard_frame(&frame) {
                        return Some(frame);
                    }
                }
            }
        }
        None
    }

    /// Sends one standard 8-byte frame. Gives up after 20 ms (nobody acknowledged it, for
    /// example the car is asleep) and restarts the controller so the frame is not retried.
    async fn send(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError> {
        let std_id = StandardId::new(id).ok_or(HalError::BusFault)?;
        let frame = EspTwaiFrame::new(std_id, &data).ok_or(HalError::BusFault)?;
        let TwaiState::Running(twai) = &mut self.state else {
            return Err(HalError::BusFault);
        };
        match with_timeout(Duration::from_millis(20), twai.transmit_async(&frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                self.stop();
                self.start();
                Err(HalError::BusFault)
            }
            Err(_) => {
                self.stop();
                self.start();
                Err(HalError::Timeout)
            }
        }
    }
}

/// A pause this long means that both buses slept (ms).
const SLEEP_GAP_MS: u64 = 1_000;

/// Dual-bus CAN manager implementing [`rstart_core::CanBus`] with the active-low
/// `CAN_PWR_EN` switch.
pub struct DualCanBus<SPI, PWR> {
    hs: EspTwai,
    ms: Mcp2515<SPI>,
    pwr_en_active_low: PWR,
    pins: CanPins,
    powered: bool,
    ms_ok: bool,
    /// The last start-up result of the `MCP2515` that was printed.
    ms_printed_ok: bool,
    /// Engine-bus frames received since boot.
    pub hs_rx_count: u32,
    /// Body-bus frames received since boot.
    pub ms_rx_count: u32,
    /// The longest time between two frames, on whichever bus, while a bus was awake (ms, since
    /// boot). A parked listen must be longer than this.
    pub longest_gap_ms: u64,
    last_rx: Option<Instant>,
}

impl<SPI, PWR> DualCanBus<SPI, PWR>
where
    SPI: SpiDevice,
    PWR: OutputPin,
{
    /// Takes the drivers **with `3V3_CAN` already on** (`CAN_PWR_EN` low), which is how the
    /// pins must be set up at boot so that none of them drives an unpowered chip. Call
    /// [`CanBus::set_power`] with `false` straight afterwards to run the power-down sequence.
    pub fn new_powered(
        hs: EspTwai,
        ms: Mcp2515<SPI>,
        pwr_en_active_low: PWR,
        pins: CanPins,
    ) -> Self {
        Self {
            hs,
            ms,
            pwr_en_active_low,
            pins,
            powered: true,
            ms_ok: false,
            ms_printed_ok: true,
            hs_rx_count: 0,
            ms_rx_count: 0,
            longest_gap_ms: 0,
            last_rx: None,
        }
    }

    fn note_frame(&mut self) {
        let now = Instant::now();
        let gap_ms = self
            .last_rx
            .replace(now)
            .map_or(0, |last| (now - last).as_millis());
        if gap_ms < SLEEP_GAP_MS {
            self.longest_gap_ms = self.longest_gap_ms.max(gap_ms);
        }
    }

    fn set_pull_downs(&self, on: bool) {
        let pins = &self.pins;
        for gpio in [pins.twai_rx, pins.sck, pins.mosi, pins.cs] {
            set_pull_down(gpio, on);
        }
    }
}

#[cfg(feature = "bench")]
impl<SPI, PWR> DualCanBus<SPI, PWR> {
    /// `true` while `3V3_CAN` is on.
    pub const fn is_powered(&self) -> bool {
        self.powered
    }

    /// `true` when the `MCP2515` accepted its configuration at the last power-up.
    pub const fn ms_ok(&self) -> bool {
        self.ms_ok
    }
}

impl<SPI, PWR> CanBus for DualCanBus<SPI, PWR>
where
    SPI: SpiDevice,
    PWR: OutputPin,
{
    async fn set_power(&mut self, on: bool) -> Result<(), HalError> {
        if on == self.powered {
            return Ok(());
        }
        if on {
            // Rail on (active low), wait, then TWAI, then SPI with CS idle high.
            self.set_pull_downs(false);
            self.pwr_en_active_low
                .set_low()
                .map_err(|_| HalError::IoError)?;
            Timer::after(Duration::from_millis(10)).await;
            set_pin_drive(self.pins.twai_tx, true);
            self.hs.start();
            set_pin_drive(self.pins.cs, true);
            set_pin_drive(self.pins.sck, true);
            set_pin_drive(self.pins.mosi, true);
            self.powered = true;
            self.last_rx = None;
            // The engine bus works without the body bus: a missing or misconfigured
            // MCP2515 only loses lock and door state.
            self.ms_ok = self.ms.init_listen_only().await.is_ok();
            // Without this line a dead receiver looks like a quiet bus. Not at every power-up:
            // a parked car has one every few seconds.
            if self.ms_ok != self.ms_printed_ok {
                self.ms_printed_ok = self.ms_ok;
                let answer = if self.ms_ok { "answers" } else { "no answer" };
                esp_println::println!("body bus: MCP2515 {}", answer);
                #[cfg(feature = "bench")]
                if !self.ms_ok {
                    self.ms.print_registers().await;
                }
            }
        } else {
            // Stop TWAI, make every driven pin an input, then switch the rail off.
            self.hs.stop();
            set_pin_drive(self.pins.twai_tx, false);
            set_pin_drive(self.pins.sck, false);
            set_pin_drive(self.pins.mosi, false);
            set_pin_drive(self.pins.cs, false);
            self.pwr_en_active_low
                .set_high()
                .map_err(|_| HalError::IoError)?;
            self.set_pull_downs(true);
            self.powered = false;
            self.ms_ok = false;
        }
        Ok(())
    }

    async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
        if !self.powered {
            return None;
        }
        if let Some(frame) = self.hs.try_recv() {
            self.hs_rx_count = self.hs_rx_count.wrapping_add(1);
            self.note_frame();
            return Some((CanBusId::Hs, frame));
        }
        if self.ms_ok {
            if let Ok(Some(frame)) = self.ms.try_recv_frame().await {
                self.ms_rx_count = self.ms_rx_count.wrapping_add(1);
                self.note_frame();
                return Some((CanBusId::Ms, frame));
            }
        }
        None
    }

    async fn send_hs_uds(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError> {
        if !self.powered {
            return Err(HalError::BusFault);
        }
        self.hs.send(id, data).await
    }
}
