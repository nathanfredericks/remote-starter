//! X-Powers `AXP2101` PMU driver for the LilyGo T-SIM7080G-S3
//! (I2C0 `0x34`, SDA = `GPIO 15`, SCL = `GPIO 7`, IRQ = `GPIO 6`).
//!
//! # Battery-Less Vehicle Deployment
//! The controller is powered from the vehicle's constant `+12 V` rail through a 5 V buck
//! converter into `VBUS`, with **no** Li-ion cell attached to the AXP2101 `BAT` pins.
//! Accordingly, [`Axp2101::init`] configures:
//! - `VBUS` input current limit (`0x16`): `2000 mA` (`0b101`) to sustain SIM7080G LTE-M TX bursts.
//! - `VBUS` input voltage limit (`0x15`): `3.88 V`, the lowest the chip allows, so a sag on
//!   the 5 V feed while cranking throttles the board as late as possible.
//! - `TS` pin detection: **OFF** (no battery thermistor is fitted).
//! - `ALDO2` (`0x93` / `0x90[1]`): `3300 mV` **ON**. It feeds the on-board 2 kΩ pull-ups of
//!   `GPIO 1` / `GPIO 2`, which are the `MCP23017` I2C pull-ups.
//! - Battery charger (`0x18[1]`): **OFF** (prevents floating-battery fault cycling).
//! - Battery detection (`0x68[0]`): **OFF** (avoids false missing-battery IRQs).
//! - Charging LED (`0x69`): **OFF** (eliminates parasitic LED current draw).
//! - `DC3` (`0x84` / `0x80[2]`): `3000 mV` **ON** (powers the SIM7080G modem rail).
//! - `BLDO2` (`0x97` / `0x90[5]`): **OFF** by default; enabled at `3300 mV` only when built with
//!   `--features active-gps-antenna`.
//!
//! The `0x15`, `0x30`, `0x50` and `0x93` values follow the X-Powers register map used by
//! LilyGo's own examples. They are still to be checked against the datasheet; the bench check is
//! 3.2 to 3.4 V on the `GPIO 1` / `GPIO 2` pull-ups.

use embassy_time::{Duration, Timer};
use embedded_hal_async::i2c::I2c;
use rstart_core::HalError;

/// Default 7-bit I2C address of the X-Powers AXP2101 PMU.
pub const AXP2101_ADDR: u8 = 0x34;

/// AXP2101 register addresses (per X-Powers AXP2101 Datasheet v1.0).
#[allow(dead_code)]
pub mod reg {
    /// `0x03`: PMU IC Type / Chip ID (expected `0x4A` for AXP2101).
    pub const CHIP_ID: u8 = 0x03;
    /// `0x15`: `VBUS` input voltage limit (`bits[3:0]`: `3.88 V + n * 80 mV`, `0` = `3.88 V`).
    pub const VBUS_VLIM: u8 = 0x15;
    /// `0x30`: ADC channel enable (`bit 1` = `TS` pin measurement).
    pub const ADC_CHANNEL_CTRL: u8 = 0x30;
    /// `0x50`: `TS` pin control (`bit 4` = `1`: the pin is a plain input and does not affect
    /// the charger).
    pub const TS_PIN_CTRL: u8 = 0x50;
    /// `0x93`: `ALDO2` output voltage setting (`0.50 V + val * 100 mV`).
    ///
    /// For `3300 mV`: `(3300 - 500) / 100 = 28` (`0x1C`).
    pub const ALDO2_VOLT: u8 = 0x93;
    /// `0x16`: `VBUS` input current limit (`bits[2:0]`: `0b000`=100 mA, `0b001`=500 mA,
    /// `0b010`=900 mA, `0b011`=1000 mA, `0b100`=1500 mA, `0b101`=2000 mA).
    pub const VBUS_ILIM: u8 = 0x16;
    /// `0x18`: Common config / module enable 0 (`bit 1` = cell battery charger enable).
    pub const MODULE_EN_0: u8 = 0x18;
    /// `0x68`: Battery detection control (`bit 0` = battery detection enable).
    pub const BATT_DETECT_CTRL: u8 = 0x68;
    /// `0x69`: CHGLED control (`bits[5:4]` = mode, `bit 3` = enable; `0x00` = OFF).
    pub const CHG_LED_CTRL: u8 = 0x69;
    /// `0x80`: DCDC on/off & DVM control (`bit 2` = `DC3` enable).
    pub const DCDC_ONOFF: u8 = 0x80;
    /// `0x84`: `DC3` output voltage setting (piecewise linear):
    /// - `0..=70`: `0.50 V – 1.20 V` (`10 mV/step`)
    /// - `71..=87`: `1.22 V – 1.54 V` (`20 mV/step`)
    /// - `88..=106`: `1.60 V – 3.40 V` (`100 mV/step`)
    ///
    /// For `3000 mV`: `88 + (3000 - 1600) / 100 = 102` (`0x66`).
    pub const DC3_VOLT: u8 = 0x84;
    /// `0x90`: LDO on/off control 0 (`bit 1` = `ALDO2` enable, `bit 5` = `BLDO2` enable).
    pub const LDO_ONOFF_0: u8 = 0x90;
    /// `0x97`: `BLDO2` output voltage setting (`0.50 V + val * 100 mV`, `0..=30` -> `0.5 V – 3.5 V`).
    ///
    /// For `3300 mV`: `(3300 - 500) / 100 = 28` (`0x1C`).
    pub const BLDO2_VOLT: u8 = 0x97;
}

/// Expected AXP2101 chip ID value returned by [`reg::CHIP_ID`].
pub const EXPECTED_CHIP_ID: u8 = 0x4A;

/// `VBUS` current limit code for `2000 mA` (`0b101`).
const VBUS_ILIM_2000MA: u8 = 0x05;
/// `VBUS` voltage limit code for `3.88 V`, the lowest setting.
const VBUS_VLIM_3V88: u8 = 0x00;
/// `ALDO2` voltage register code for `3300 mV` (`(3300 - 500) / 100 = 28`).
const ALDO2_3300MV: u8 = 28;
/// `DC3` voltage register code for `3000 mV` (`88 + (3000 - 1600) / 100 = 102`).
const DC3_3000MV: u8 = 102;
/// `DC3` enable bit of [`reg::DCDC_ONOFF`].
const DC3_ENABLE: u8 = 1 << 2;
/// `BLDO2` voltage register code for `3300 mV` (`(3300 - 500) / 100 = 28`).
#[cfg(feature = "active-gps-antenna")]
const BLDO2_3300MV: u8 = 28;

/// How often the setup, or switching `DC3` off, is tried before it counts as failed.
const TRIES: u8 = 5;
/// Pause between two tries.
const RETRY_PAUSE: Duration = Duration::from_millis(20);

/// Async X-Powers `AXP2101` PMU controller.
pub struct Axp2101<I> {
    i2c: I,
    addr: u8,
}

impl<I: I2c> Axp2101<I> {
    /// Creates a new AXP2101 driver bound to I2C0 at an explicit 7-bit I2C address.
    pub const fn new_with_addr(i2c: I, addr: u8) -> Self {
        Self { i2c, addr }
    }

    /// Reads a single 8-bit register from the PMU.
    pub async fn read_reg(&mut self, reg: u8) -> Result<u8, HalError> {
        let mut buf = [0u8; 1];
        self.i2c
            .write_read(self.addr, &[reg], &mut buf)
            .await
            .map_err(|_| HalError::BusFault)?;
        Ok(buf[0])
    }

    /// Writes a single 8-bit register on the PMU.
    pub async fn write_reg(&mut self, reg: u8, val: u8) -> Result<(), HalError> {
        self.i2c
            .write(self.addr, &[reg, val])
            .await
            .map_err(|_| HalError::BusFault)
    }

    /// Performs a read-modify-write on a register: `(cur & !clear_mask) | set_mask`. Writes
    /// only a change: the register that switches `DC3` also holds the ESP32's own supply.
    async fn update_reg(&mut self, reg: u8, clear_mask: u8, set_mask: u8) -> Result<(), HalError> {
        let cur = self.read_reg(reg).await?;
        let next = (cur & !clear_mask) | set_mask;
        if next == cur {
            return Ok(());
        }
        self.write_reg(reg, next).await
    }

    /// Verifies the chip ID and initializes the AXP2101 for battery-less vehicle deployment.
    /// Tried a few times: without it the modem may have no supply, since `DC3` stays as it was
    /// before a deep sleep. Writes only what differs, so it can be repeated at any time.
    pub async fn init(&mut self) -> Result<(), HalError> {
        for _ in 1..TRIES {
            if self.set_up().await.is_ok() {
                return Ok(());
            }
            Timer::after(RETRY_PAUSE).await;
        }
        self.set_up().await
    }

    async fn set_up(&mut self) -> Result<(), HalError> {
        let chip_id = self.read_reg(reg::CHIP_ID).await?;
        if chip_id != EXPECTED_CHIP_ID {
            return Err(HalError::BusFault);
        }

        // 1. VBUS input current limit -> 2000 mA.
        self.update_reg(reg::VBUS_ILIM, 0x07, VBUS_ILIM_2000MA)
            .await?;

        // 1b. VBUS input voltage limit -> 3.88 V (lowest).
        self.update_reg(reg::VBUS_VLIM, 0x0F, VBUS_VLIM_3V88)
            .await?;

        // 1c. ALDO2 = 3300 mV and enabled (I2C pull-ups of GPIO 1 / GPIO 2).
        self.update_reg(reg::ALDO2_VOLT, 0xFF, ALDO2_3300MV).await?;
        self.update_reg(reg::LDO_ONOFF_0, 0, 1 << 1).await?;

        // 1d. TS pin detection OFF: no measurement, and the pin does not gate the charger.
        self.update_reg(reg::ADC_CHANNEL_CTRL, 1 << 1, 0).await?;
        self.update_reg(reg::TS_PIN_CTRL, 0, 1 << 4).await?;

        // 2. Charger OFF (clear bit 1 of MODULE_EN_0).
        self.update_reg(reg::MODULE_EN_0, 1 << 1, 0).await?;

        // 3. Battery detection OFF (clear bit 0 of BATT_DETECT_CTRL).
        self.update_reg(reg::BATT_DETECT_CTRL, 1 << 0, 0).await?;

        // 4. Charging LED OFF (clear bits 5:4 and bit 3 of CHG_LED_CTRL).
        self.update_reg(reg::CHG_LED_CTRL, 0xFF, 0x00).await?;

        // 5. DC3 = 3000 mV and enabled (powers SIM7080G).
        self.update_reg(reg::DC3_VOLT, 0xFF, DC3_3000MV).await?;
        self.switch_dc3_on().await?;

        // 6. BLDO2 (active GNSS antenna): OFF by default unless `active-gps-antenna` is enabled.
        self.set_gps_antenna_power(cfg!(feature = "active-gps-antenna"))
            .await?;

        Ok(())
    }

    /// Enables or disables the `BLDO2` rail (`3300 mV`) for an external active GNSS antenna.
    pub async fn set_gps_antenna_power(&mut self, on: bool) -> Result<(), HalError> {
        #[cfg(feature = "active-gps-antenna")]
        if on {
            self.write_reg(reg::BLDO2_VOLT, BLDO2_3300MV).await?;
            return self.update_reg(reg::LDO_ONOFF_0, 0, 1 << 5).await;
        }
        let _ = on;
        self.update_reg(reg::LDO_ONOFF_0, 1 << 5, 0).await
    }

    /// Switches the SIM7080G `DC3` power rail on, whatever else of the setup fails.
    pub async fn switch_dc3_on(&mut self) -> Result<(), HalError> {
        self.update_reg(reg::DCDC_ONOFF, 0, DC3_ENABLE).await
    }

    /// Switches the SIM7080G `DC3` power rail off. Read back, and tried a few
    /// times: in a deep sleep nothing is awake to notice that the modem still has power.
    pub async fn switch_dc3_off(&mut self) -> Result<(), HalError> {
        for _ in 0..TRIES {
            let _ = self.update_reg(reg::DCDC_ONOFF, DC3_ENABLE, 0).await;
            let enabled = self.read_reg(reg::DCDC_ONOFF).await;
            if enabled.is_ok_and(|rails| rails & DC3_ENABLE == 0) {
                return Ok(());
            }
            Timer::after(RETRY_PAUSE).await;
        }
        Err(HalError::BusFault)
    }
}
