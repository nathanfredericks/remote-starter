//! Microchip `MCP23017` 16-bit I2C GPIO expander: nine MOSFET output channels and the cabin
//! sensor supply switch (docs/build.md, "Pins"). No
//! expander pin is read.
//!
//! # Wiring
//! I2C `0x20` (`A2 = A1 = A0 = GND`). `/RESET` (chip pin 18)
//! is held high by the heartbeat circuit and pulled low by KILL; see
//! [`crate::failsafe`].
//!
//! | Chip pin | [`OutputMask`] bit | Function |
//! |---|---|---|
//! | `GPA0` | 0 | `M` master relay |
//! | `GPA1` | 1 | `RUN` relay |
//! | `GPA2` | 2 | `ACC` relay |
//! | `GPA3` | 3 | `START` relay |
//! | `GPA4` | 4 | `BYPASS` box trigger |
//! | `GPA5` | 5 | `LOCK` |
//! | `GPA6` | 6 | `UNLOCK` |
//! | `GPB0` | 7 | `TRUNK` |
//! | `GPB3` | not in the mask | cabin sensor (KY-028) supply switch: output low = on, input = off |
//! | `GPB4` | 9 | `HORN` (the fob's panic button) |
//!
//! `GPA7`, `GPB1`, `GPB2`, `GPB5`, `GPB6` and `GPB7` are not used. Each is an input with the
//! chip's internal 100 kΩ pull-up on (`GPPUA = 0x80`, `GPPUB = 0xE6`), so an unconnected pin
//! sits high and never changes, and nothing reads it. As inputs they drive nothing, whatever
//! may be wired to them (`GPA7`/`GPB7` also because of Microchip errata DS80000709).
//! `IODIRA = 0x80`; `IODIRB = 0xEE`, or `0xE6` while the cabin sensor supply is on.
//!
//! # Safety
//! - [`OutputMask::validate_invariants`] is checked before any bus write.
//! - `OLATA`/`OLATB` and `IODIRA`/`IODIRB` are read back after every write. A reset chip reads
//!   `IODIR = 0xFF`: the next probe reports the reset, so that the supervisor ends what the
//!   outputs were on for. Any other wrong `IODIRA` counts as a reset too.
//! - Any NACK, bus error or read-back mismatch is answered with KILL. With `/RESET` low every
//!   pin is high-impedance and the 10 kΩ gate pull-downs switch all nine MOSFETs off.
//!   The reset also clears the pull-ups; every init writes them again and reads them back.

use embassy_time::{Duration, Instant, Timer};
use embedded_hal_async::i2c::I2c;
use rstart_core::{HalError, OutputMask, RelayOutputs, SelfTestFailure};

use crate::failsafe::{self, KillPin};

/// Default 7-bit I2C address of the MCP23017 (`A2 = A1 = A0 = 0`).
pub const MCP23017_ADDR: u8 = 0x20;

/// MCP23017 register addresses (`IOCON.BANK = 0`, the power-on layout).
pub mod reg {
    /// Port A I/O direction register (`1` = input, `0` = output).
    pub const IODIRA: u8 = 0x00;
    /// Port B I/O direction register (`1` = input, `0` = output).
    pub const IODIRB: u8 = 0x01;
    /// Port A pull-up register (`1` = 100 kΩ pull-up on an input).
    pub const GPPUA: u8 = 0x0C;
    /// Port A output latch register.
    pub const OLATA: u8 = 0x14;
}

/// Port A direction: `GPA0..=GPA6` outputs, `GPA7` input.
pub const IODIRA_VAL: u8 = 0x80;
/// Port B direction with the cabin sensor supply off: `GPB0` and `GPB4` outputs, the rest
/// inputs (`GPB3` as an input lets the 10 kΩ pull-up hold the supply switch off).
pub const IODIRB_VAL: u8 = 0xEE;
/// Port B direction with the cabin sensor supply on: `GPB3` is an output, and its latch is
/// always 0.
pub const IODIRB_AUX_ON_VAL: u8 = 0xE6;
/// Both direction registers after a reset. The driver never writes it.
const IODIR_RESET_VAL: u8 = 0xFF;
/// Port A pull-ups: the unused input `GPA7`.
pub const GPPUA_VAL: u8 = 0x80;
/// Port B pull-ups: the unused inputs `GPB1`, `GPB2`, `GPB5`, `GPB6`, `GPB7`. `GPB3` has none:
/// its external 10 kΩ pull-up holds the supply switch off.
pub const GPPUB_VAL: u8 = 0xE6;

/// `OLATB` bits that can ever be set: `GPB0` (TRUNK), `GPB4` (HORN).
/// `GPB3` is never set, so it drives low whenever it is made an output.
const OLATB_OUTPUT_BITS: u8 = 0x11;

/// Longest the heartbeat stays stopped in the session self-test before it fails: the slow
/// (pin parked low) case takes up to about 3.1 s with nominal parts.
pub(crate) const SELF_TEST_HEARTBEAT_STOP_MAX_MS: u64 = 5_000;
/// How often the self-test checks whether the chip still answers while the heartbeat is
/// stopped.
const SELF_TEST_HEARTBEAT_POLL_MS: u64 = 50;
/// How long the chip may take to answer again after the heartbeat resumes.
const SELF_TEST_RECOVER_MS: u64 = 1_500;
/// How long KILL is held in the session self-test.
const SELF_TEST_KILL_MS: u64 = 100;
/// How long KILL is held at boot, in a crash and by [`RelayOutputs::force_hardware_reset`].
pub(crate) const KILL_HOLD_MS: u64 = 20;

/// Whether `IODIRA` and `IODIRB` hold what the driver writes, with the cabin sensor supply on or
/// off.
const fn directions_ok(dir: [u8; 2]) -> bool {
    matches!(dir, [IODIRA_VAL, IODIRB_VAL | IODIRB_AUX_ON_VAL])
}

/// Converts an [`OutputMask`] into `(OLATA, OLATB)` bytes.
///
/// Bits `0..=6` are `GPA0..=GPA6`; bit 7 is `GPB0`; bit 9 is `GPB4`. No other bit reaches a
/// pin.
#[inline]
pub const fn mask_to_olats(mask: OutputMask) -> (u8, u8) {
    let bits = mask.bits();
    let olata = (bits & 0x7F) as u8;
    let olatb = (((bits >> 7) & 0x01) as u8) | ((((bits >> 9) & 0x01) as u8) << 4);
    (olata, olatb)
}

/// One output channel, by the name used in docs/build.md. Used by the bench commands.
#[cfg(feature = "bench")]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Channel {
    /// `GPA0`.
    M,
    /// `GPA1`.
    Run,
    /// `GPA2`.
    Acc,
    /// `GPA3`.
    Start,
    /// `GPA4`.
    Bypass,
    /// `GPA5`.
    Lock,
    /// `GPA6`.
    Unlock,
    /// `GPB0`.
    Trunk,
    /// `GPB4`.
    Horn,
}

#[cfg(feature = "bench")]
impl Channel {
    /// Every channel.
    pub const ALL: [Self; 9] = [
        Self::M,
        Self::Run,
        Self::Acc,
        Self::Start,
        Self::Bypass,
        Self::Lock,
        Self::Unlock,
        Self::Trunk,
        Self::Horn,
    ];

    /// The single [`OutputMask`] bit of this channel.
    pub const fn mask(self) -> OutputMask {
        match self {
            Self::M => OutputMask::M,
            Self::Run => OutputMask::RUN,
            Self::Acc => OutputMask::ACC,
            Self::Start => OutputMask::START,
            Self::Bypass => OutputMask::BYPASS,
            Self::Lock => OutputMask::LOCK,
            Self::Unlock => OutputMask::UNLOCK,
            Self::Trunk => OutputMask::TRUNK,
            Self::Horn => OutputMask::HORN,
        }
    }

    /// The name printed in logs and typed in bench commands.
    pub const fn name(self) -> &'static str {
        match self {
            Self::M => "m",
            Self::Run => "run",
            Self::Acc => "acc",
            Self::Start => "start",
            Self::Bypass => "bypass",
            Self::Lock => "lock",
            Self::Unlock => "unlock",
            Self::Trunk => "trunk",
            Self::Horn => "horn",
        }
    }
}

/// What the bench command `kill` found.
#[cfg(feature = "bench")]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum KillCheck {
    /// The chip stopped answering this long after KILL (ms).
    Acted { after_ms: u64 },
    /// The chip was silent before KILL, or the heartbeat was stopped: its silence proves nothing.
    NotChecked,
    /// The chip still answers: KILL does not reach it.
    Failed { outputs_off: bool },
}

/// Async `MCP23017` driver with the heartbeat and KILL fail-safe.
pub struct Mcp23017<I> {
    i2c: I,
    kill: KillPin,
    addr: u8,
    initialized: bool,
    /// Cabin sensor supply state (`GPB3`); always off after init or reset.
    aux_on: bool,
    /// `true` while a bench command holds KILL. Nothing re-initialises the chip meanwhile.
    kill_held: bool,
    /// The same for [`RelayOutputs::hold_reset`].
    rest_held: bool,
}

impl<I: I2c> Mcp23017<I> {
    /// Creates a new driver at an explicit 7-bit I2C address. Nothing is written yet.
    pub const fn new_with_addr(i2c: I, kill: KillPin, addr: u8) -> Self {
        Self {
            i2c,
            kill,
            addr,
            initialized: false,
            aux_on: false,
            kill_held: false,
            rest_held: false,
        }
    }

    /// Reads the `/RESET` line through the KILL pin: `true` = out of reset.
    #[cfg(feature = "bench")]
    pub fn reset_line_high(&self) -> bool {
        self.kill.reset_line_high()
    }

    /// `true` while a bench command holds KILL.
    #[cfg(feature = "bench")]
    pub const fn is_kill_held(&self) -> bool {
        self.kill_held
    }

    /// `true` while anything holds KILL.
    const fn is_held(&self) -> bool {
        self.kill_held || self.rest_held
    }

    /// KILL, until [`Self::release_kill`].
    fn assert_kill(&mut self) {
        self.kill.assert();
        self.initialized = false;
        self.aux_on = false;
    }

    /// Ends KILL, unless something still holds it.
    fn release_kill(&mut self) {
        if !self.is_held() {
            self.kill.release();
        }
    }

    /// `true` when the chip acknowledges its address.
    async fn answers(&mut self) -> bool {
        let mut rb = [0u8; 1];
        self.i2c
            .write_read(self.addr, &[reg::IODIRA], &mut rb)
            .await
            .is_ok()
    }

    /// Reads `IODIRA` and `IODIRB`.
    async fn read_directions(&mut self) -> Result<[u8; 2], HalError> {
        let mut dir = [0u8; 2];
        self.i2c
            .write_read(self.addr, &[reg::IODIRA], &mut dir)
            .await
            .map_err(|_| HalError::BusFault)?;
        Ok(dir)
    }

    /// `true` when the direction registers hold their reset value: proof that `/RESET` fell,
    /// unlike a failed read, which may be a bus glitch.
    async fn was_reset(&mut self) -> bool {
        for _ in 0..3 {
            if let Ok(dir) = self.read_directions().await {
                return dir == [IODIR_RESET_VAL; 2];
            }
        }
        false
    }

    /// Clears both output latches, sets the pin directions and the pull-ups of the unused
    /// inputs, and verifies all three by read-back. Leaves every output off and the cabin
    /// sensor supply off.
    pub async fn init(&mut self) -> Result<(), HalError> {
        if self.is_held() {
            return Err(HalError::BusFault);
        }
        self.kill.release();
        self.initialized = false;
        self.aux_on = false;
        if self.write_and_verify_init().await.is_err() {
            return Err(HalError::BusFault);
        }
        self.initialized = true;
        Ok(())
    }

    /// [`Self::init`] with a second try: one failure may be a single bus error.
    async fn init_retried(&mut self) -> Result<(), HalError> {
        if self.init().await.is_ok() {
            return Ok(());
        }
        self.init().await
    }

    async fn write_and_verify_init(&mut self) -> Result<(), HalError> {
        // Latches first, so no output can glitch on when the directions are written.
        self.i2c
            .write(self.addr, &[reg::OLATA, 0x00, 0x00])
            .await
            .map_err(|_| HalError::BusFault)?;
        self.i2c
            .write(self.addr, &[reg::IODIRA, IODIRA_VAL, IODIRB_VAL])
            .await
            .map_err(|_| HalError::BusFault)?;
        self.i2c
            .write(self.addr, &[reg::GPPUA, GPPUA_VAL, GPPUB_VAL])
            .await
            .map_err(|_| HalError::BusFault)?;
        let mut gppu = [0u8; 2];
        self.i2c
            .write_read(self.addr, &[reg::GPPUA], &mut gppu)
            .await
            .map_err(|_| HalError::BusFault)?;
        if gppu != [GPPUA_VAL, GPPUB_VAL] {
            return Err(HalError::BusFault);
        }
        self.verify(0x00, 0x00).await
    }

    /// Whether the direction and latch registers hold what was written, with the cabin sensor
    /// supply on or off: no output depends on it. An error is a failed read, which says nothing
    /// about them.
    async fn holds(&mut self, olata: u8, olatb: u8) -> Result<bool, HalError> {
        let dir = self.read_directions().await?;
        let mut olat = [0u8; 2];
        self.i2c
            .write_read(self.addr, &[reg::OLATA], &mut olat)
            .await
            .map_err(|_| HalError::BusFault)?;
        Ok(directions_ok(dir) && olat == [olata, olatb])
    }

    /// Reads back the direction and latch registers and compares them with what was written.
    async fn verify(&mut self, olata: u8, olatb: u8) -> Result<(), HalError> {
        if self.holds(olata, olatb).await? {
            Ok(())
        } else {
            Err(HalError::BusFault)
        }
    }

    /// KILL, held for [`KILL_HOLD_MS`], then released. The chip stays unconfigured (every
    /// pin an input) until the next [`Self::init`].
    async fn kill_now(&mut self) {
        self.assert_kill();
        Timer::after(Duration::from_millis(KILL_HOLD_MS)).await;
        self.release_kill();
    }

    /// Writes `olata`/`olatb` and verifies them. Any failure is answered with KILL.
    async fn write_latches(&mut self, olata: u8, olatb: u8) -> Result<(), HalError> {
        if !self.initialized {
            self.init().await?;
        }
        let written = self
            .i2c
            .write(self.addr, &[reg::OLATA, olata, olatb & OLATB_OUTPUT_BITS])
            .await
            .is_ok();
        if !written || self.verify(olata, olatb & OLATB_OUTPUT_BITS).await.is_err() {
            self.kill_now().await;
            return Err(HalError::BusFault);
        }
        Ok(())
    }

    /// Bench command: writes `mask` as the outputs (`NONE` switches every channel off).
    ///
    /// This is the only write that skips the `M` rules of [`OutputMask::validate_invariants`],
    /// so that `RUN`, `ACC` and `START` can be clicked on the bench with or without `M`; on
    /// the car a channel other than `M` has no supply to switch while `M` is off (the `M 87`
    /// bus is dead). The fob rules still hold: at most one of `LOCK`, `UNLOCK`, `TRUNK`,
    /// `HORN`, and none of them with `START`.
    #[cfg(feature = "bench")]
    pub async fn bench_set_mask(&mut self, mask: OutputMask) -> Result<(), HalError> {
        let fob = mask.bits() & OutputMask::FOB.bits();
        if mask.bits() & !OutputMask::ALL.bits() != 0
            || fob.count_ones() > 1
            || (fob != 0 && mask.contains(OutputMask::START))
        {
            return Err(HalError::InvalidOutputMask);
        }
        let (olata, olatb) = mask_to_olats(mask);
        self.write_latches(olata, olatb).await
    }

    /// Bench command: holds KILL (`true`) until released (`false`).
    #[cfg(feature = "bench")]
    pub fn bench_hold_kill(&mut self, hold: bool) {
        self.kill_held = hold;
        if hold {
            self.assert_kill();
        } else {
            self.release_kill();
        }
    }

    /// Bench command: holds KILL and checks that the chip stops answering. If it still answers
    /// after [`KILL_HOLD_MS`], KILL is released and the outputs are switched off over I2C; when
    /// that fails too, every probe tries it again.
    #[cfg(feature = "bench")]
    pub async fn bench_kill(&mut self) -> KillCheck {
        // Two misses in a row: one alone may be a bus glitch.
        let answered = self.answers().await || self.answers().await;
        self.bench_hold_kill(true);
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(KILL_HOLD_MS) {
            let after_ms = began.elapsed().as_millis();
            if !self.answers().await && !self.answers().await {
                return if answered && !failsafe::is_inhibited() {
                    KillCheck::Acted { after_ms }
                } else {
                    KillCheck::NotChecked
                };
            }
            Timer::after(Duration::from_millis(1)).await;
        }
        self.bench_hold_kill(false);
        KillCheck::Failed {
            outputs_off: self.init_retried().await.is_ok(),
        }
    }

    /// Waits `ms`, reporting in to the heartbeat so it keeps toggling meanwhile.
    async fn wait_alive(ms: u64) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(20);
            failsafe::kick();
            Timer::after(Duration::from_millis(step)).await;
            left -= step;
        }
        failsafe::kick();
    }

    /// Polls every 20 ms until the chip answers, for at most `ms`.
    async fn wait_until_answers(&mut self, ms: u64) -> bool {
        let began = Instant::now();
        loop {
            if self.answers().await {
                return true;
            }
            if began.elapsed() >= Duration::from_millis(ms) {
                return false;
            }
            Self::wait_alive(20).await;
        }
    }
}

impl<I: I2c> RelayOutputs for Mcp23017<I> {
    async fn set_outputs(&mut self, mask: OutputMask) -> Result<(), HalError> {
        mask.validate_invariants()?;
        let (olata, olatb) = mask_to_olats(mask);
        self.write_latches(olata, olatb).await
    }

    async fn force_hardware_reset(&mut self) {
        self.kill_now().await;
    }

    /// Both ways to hold `/RESET` low, so one of them may fail.
    fn hold_reset(&mut self, hold: bool) {
        self.rest_held = hold;
        failsafe::set_inhibited(hold);
        if hold {
            self.assert_kill();
        } else {
            self.release_kill();
        }
    }

    async fn probe(&mut self) -> Result<(), HalError> {
        if self.kill_held {
            // Read, not assumed: the wire from KILL to the chip may be open.
            return if self.answers().await {
                Ok(())
            } else {
                Err(HalError::BusFault)
            };
        }
        if !self.initialized {
            self.init().await?;
        }
        // A failed or wrong reading alone may be a bus glitch, which must not end a run. A dead
        // bus is caught by the next output write, which ends in a KILL.
        let mut dir = self.read_directions().await?;
        if !directions_ok(dir) {
            dir = self.read_directions().await?;
        }
        match dir {
            [IODIRA_VAL, IODIRB_VAL] => self.aux_on = false,
            [IODIRA_VAL, IODIRB_AUX_ON_VAL] => self.aux_on = true,
            // A cabin supply write went wrong. No run depends on port B, but the next output
            // write would end in a KILL.
            [IODIRA_VAL, _] => return self.set_aux_power(false).await,
            // Reset, or an output pin is an input. Port B says nothing: the cabin supply write
            // may have reached it since the reset.
            _ => {
                self.initialized = false;
                self.aux_on = false;
                return Err(HalError::OutputsReset);
            }
        }
        Ok(())
    }

    async fn fail_safe_self_test(&mut self) -> Result<(), SelfTestFailure> {
        let result = self.self_test().await;
        if let Err(failure) = result {
            // The supervisor keeps only that the test failed.
            esp_println::println!("self-test: failed ({:?})", failure);
        }
        result
    }

    fn is_aux_on(&self) -> bool {
        self.aux_on
    }

    /// Switches the cabin sensor supply (`GPB3`): on makes the pin an output (its latch is always
    /// 0, so it drives low and turns the AO3401A on); off makes it an input again.
    ///
    /// An error leaves the supply on or off, without a KILL: no output depends on it, and the
    /// next probe reads which it is, or switches it off after a wrong write.
    async fn set_aux_power(&mut self, on: bool) -> Result<(), HalError> {
        if !self.initialized {
            self.init().await?;
        }
        let iodirb = if on { IODIRB_AUX_ON_VAL } else { IODIRB_VAL };
        self.i2c
            .write(self.addr, &[reg::IODIRB, iodirb])
            .await
            .map_err(|_| HalError::BusFault)?;
        let mut rb = [0u8; 1];
        self.i2c
            .write_read(self.addr, &[reg::IODIRB], &mut rb)
            .await
            .map_err(|_| HalError::BusFault)?;
        if rb[0] != iodirb {
            return Err(HalError::BusFault);
        }
        self.aux_on = on;
        Ok(())
    }
}

impl<I: I2c> Mcp23017<I> {
    async fn self_test(&mut self) -> Result<(), SelfTestFailure> {
        if self.is_held() {
            return Err(SelfTestFailure::KillDidNotRecover);
        }
        // The chip must answer before the test means anything. One failed `init` (a single
        // bus error) gets a second try once the chip answers, within the recovery time.
        if self.init().await.is_err()
            && (self.is_held()
                || !self.wait_until_answers(SELF_TEST_RECOVER_MS).await
                || self.init().await.is_err())
        {
            return Err(SelfTestFailure::HeartbeatDidNotRecover);
        }

        // 1. Stop the heartbeat: `/RESET` must fall and the chip must stop answering within
        //    `SELF_TEST_HEARTBEAT_STOP_MAX_MS`. The test goes on as soon as it does.
        failsafe::set_inhibited(true);
        let stopped_at = Instant::now();
        let mut still_answers = true;
        let mut missed = 0;
        while stopped_at.elapsed() < Duration::from_millis(SELF_TEST_HEARTBEAT_STOP_MAX_MS) {
            Timer::after(Duration::from_millis(SELF_TEST_HEARTBEAT_POLL_MS)).await;
            // Two misses in a row: one alone may be a bus glitch.
            missed = if self.answers().await { 0 } else { missed + 1 };
            if missed == 2 {
                still_answers = false;
                break;
            }
        }
        #[cfg(feature = "bench")]
        if !still_answers {
            esp_println::println!(
                "self-test: expander stopped answering {} ms after the heartbeat stopped",
                stopped_at.elapsed().as_millis()
            );
        }
        failsafe::set_inhibited(false);
        failsafe::kick();
        self.initialized = false;
        self.aux_on = false;
        if still_answers {
            return Err(SelfTestFailure::HeartbeatDidNotReset);
        }

        // 2. Resume: the chip must answer again, and must have been reset.
        if !self.wait_until_answers(SELF_TEST_RECOVER_MS).await {
            return Err(SelfTestFailure::HeartbeatDidNotRecover);
        }
        if !self.was_reset().await {
            return Err(SelfTestFailure::HeartbeatDidNotReset);
        }
        if self.init_retried().await.is_err() {
            return Err(SelfTestFailure::HeartbeatDidNotRecover);
        }

        // 3. While pumping, the direction registers must keep their values for 200 ms.
        //    A chip that is being reset at 20 Hz (open C2) reads 0xFF. A failed read alone
        //    may be a bus glitch, so it is repeated once.
        for _ in 0..10 {
            Self::wait_alive(20).await;
            let mut held = self.holds(0x00, 0x00).await;
            if held.is_err() {
                held = self.holds(0x00, 0x00).await;
            }
            if held != Ok(true) {
                self.initialized = false;
                return Err(SelfTestFailure::ResetWhilePumping);
            }
        }

        // 4. KILL for 100 ms: the chip must stop answering, then answer again.
        self.kill.assert();
        self.initialized = false;
        Self::wait_alive(SELF_TEST_KILL_MS).await;
        let still_answers = self.answers().await;
        self.kill.release();
        if still_answers {
            return Err(SelfTestFailure::KillDidNotReset);
        }
        if !self.wait_until_answers(200).await {
            return Err(SelfTestFailure::KillDidNotRecover);
        }
        if !self.was_reset().await {
            return Err(SelfTestFailure::KillDidNotReset);
        }
        if self.init_retried().await.is_err() {
            return Err(SelfTestFailure::KillDidNotRecover);
        }
        Ok(())
    }
}
