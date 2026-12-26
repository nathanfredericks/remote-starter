//! Zero-heap async AT/UDP/GNSS driver for the `SIM7080G` modem on the LilyGo T-SIM7080G-S3.
//!
//! # Hardware Pinout (`UART1`, `115200` baud)
//! - `GPIO 4` (`RX`), `GPIO 5` (`TX`)
//! - `GPIO 41` (`PWRKEY` control): idles LOW. A HIGH pulse of at least 1.0 s turns on the
//!   board's NPN stage (Q5), which pulls the module's `PWRKEY` low. This matches LilyGo's own
//!   start sequence; driving GPIO41 HIGH at rest would hold `PWRKEY` asserted.
//! - `GPIO 42` (`DTR`, LOW wakes UART from sleep)
//! - `GPIO 3` (`RI`, ring indicator / URC wake)
//!
//! # Key Behaviors
//! - Probes `AT` before pulsing `PWRKEY`, so a modem that is already on (after an ESP-only
//!   reset) is not toggled off.
//! - Configures LTE-M only (`AT+CNMP=38`, `AT+CMNB=1`) and numeric errors (`AT+CMEE=1`).
//!   `ERROR`, `+CME ERROR: <n>` and `+CMS ERROR: <n>` all end a command as a modem error.
//! - Turns eDRX off (`AT+CEDRXS=0`) so paging never lags a command; a refusal is recorded in
//!   [`Sim7080g::edrx_disable_failed`] and the modem is used as is.
//! - Data connection: waits for packet-service attach (`+CGATT: 1`), activates PDP context 0
//!   with `AT+CNACT=0,1` and waits for `+APP PDP: 0,ACTIVE` (or `AT+CNACT?` showing `0,1`).
//! - UDP socket: `AT+CAOPEN` succeeds only when `+CAOPEN: 0,0` is reported.
//! - Sends: `AT+CASEND=0,<len>`, wait for the `>` prompt, write the payload, wait for that
//!   command's own `OK`.
//! - Power-down: `AT+CPOWD=1` waits for `NORMAL POWER DOWN`.
//! - A modem that answers neither `AT` nor PWRKEY has hung: its supply (`DC3` of the power
//!   chip) is cut, and given back at the next power-on.
//! - Stale bytes (late `OK`s, URCs) are drained before every command, so an old reply never
//!   completes a new one.
//! - **Binary `+CARECV` framing**: reads the `+CARECV: <len>,` header first, then reads
//!   **exactly** `<len>` raw binary bytes before draining the trailing `\r\nOK\r\n`. This
//!   guarantees that arbitrary Noise-IK ciphertext bytes containing `\r\nOK\r\n` never
//!   truncate a received UDP datagram.
//! - **LTE/GNSS shared-RF mutual exclusion**: pauses the LTE data context (`AT+CACLOSE=0`,
//!   `AT+CNACT=0,0`) before `AT+CGNSPWR=1`, polls `AT+CGNSINF`, parses lat/lon/HDOP without
//!   floating-point arithmetic, and powers off GNSS (`AT+CGNSPWR=0`) before resuming LTE.

use core::fmt::Write as _;

use embassy_time::{Duration, Instant, Timer};
use embedded_hal::digital::OutputPin;
use embedded_hal_async::i2c::I2c;
use embedded_io_async::{Read, Write};
use rstart_core::{utc_from_cgnsinf, CellularModem, GnssFix, HalError};

use crate::axp2101::Axp2101;

/// Largest payload `AT+CASEND=<cid>,<datalen>` accepts (SIM7080 AT manual, 1..=1460).
pub const MAX_UDP_PAYLOAD: usize = 1460;

const OK: &[u8] = b"\r\nOK\r\n";

/// Fixed-size stack string buffer for zero-heap AT command formatting.
struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl<const N: usize> core::fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > N {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

/// Configurable AT command, power-sequencing, UDP, and GNSS timing parameters for `SIM7080G`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ModemTimingConfig {
    /// Length of the HIGH pulse on GPIO41, which holds the module's `PWRKEY` low through the
    /// board's NPN stage (ms; datasheet >= 1000 ms to power on).
    pub pwrkey_hold_ms: u64,
    /// Post-`PWRKEY` settle delay before sending the first `AT` autobaud probe (ms).
    pub boot_settle_ms: u64,
    /// Number of `AT` probes after the power-on pulse before giving up.
    pub boot_probe_attempts: u8,
    /// Default timeout for short AT commands (`AT`, `ATE0`, `AT+CARECV`, `AT+CGNSINF`) (ms).
    pub at_short_timeout_ms: u64,
    /// Timeout for medium AT commands (`CNMP`, `CMNB`, `CEDRXS`, `CNCFG`, `CACLOSE`, `CGNSPWR`) (ms).
    pub at_medium_timeout_ms: u64,
    /// Timeout for PDP deactivation (`AT+CNACT=0,0`) and graceful power-off (`AT+CPOWD=1`) (ms).
    pub at_teardown_timeout_ms: u64,
    /// Timeout for PDP activation (`AT+CNACT=0,1`, then `+APP PDP: 0,ACTIVE`) and UDP socket
    /// open (`AT+CAOPEN`, then `+CAOPEN: 0,<result>`) (ms).
    pub at_net_open_timeout_ms: u64,
    /// How long to wait for packet-service attach (`+CGATT: 1`) before opening data (ms).
    pub attach_timeout_ms: u64,
    /// Interval between `AT+CGATT?` polls while waiting for attach (ms).
    pub attach_poll_interval_ms: u64,
    /// Per-byte UART read poll timeout inside AT/UDP loops (ms).
    pub uart_read_slice_ms: u64,
    /// Quiet time that ends the drain of stale UART bytes before a command (ms).
    pub drain_quiet_ms: u64,
    /// How long to wait for the `>` prompt after `AT+CASEND` (ms). When the prompt gets
    /// lost, the modem still waits 5 s for the payload and would send the next command to the
    /// relay as data, so this must be longer.
    pub send_prompt_timeout_ms: u64,
    /// Interval between `AT+CGNSINF` polls while waiting for a GNSS fix (ms).
    pub gnss_poll_interval_ms: u64,
}

impl ModemTimingConfig {
    /// Returns the default `SIM7080G` timing configuration.
    pub const fn default_config() -> Self {
        Self {
            pwrkey_hold_ms: 1_200,
            boot_settle_ms: 2_500,
            boot_probe_attempts: 10,
            at_short_timeout_ms: 2_000,
            at_medium_timeout_ms: 3_000,
            at_teardown_timeout_ms: 5_000,
            at_net_open_timeout_ms: 10_000,
            attach_timeout_ms: 60_000,
            attach_poll_interval_ms: 1_000,
            uart_read_slice_ms: 200,
            drain_quiet_ms: 10,
            send_prompt_timeout_ms: 6_000,
            gnss_poll_interval_ms: 1_000,
        }
    }
}

/// How long a SIM that is not yet `READY` gets before a connection attempt gives up (ms).
const SIM_READY_WAIT_MS: u64 = 20_000;

/// The same when the modem says that no SIM is inserted (ms).
const SIM_ABSENT_WAIT_MS: u64 = 5_000;

/// "SIM not inserted" (3GPP TS 27.007, 9.2.1), with numeric errors on (`AT+CMEE=1`).
const CME_SIM_NOT_INSERTED: &[u8] = b"+CME ERROR: 10\r\n";

/// `AT` probes before a modem counts as off. PWRKEY switches a running modem off, so one lost
/// reply must not lead to a pulse.
const ON_PROBE_ATTEMPTS: u8 = 3;

/// Wait after an unanswered `AT` probe (ms). A UART error ends a probe at once; without the
/// wait a burst of them would use up every attempt.
const PROBE_GAP_MS: u64 = 200;

/// Quiet time after a power-off or a cut supply before the next PWRKEY pulse (ms). The module
/// may still be shutting down when it reports `NORMAL POWER DOWN`; an early pulse would be
/// ignored. Chosen with margin, not from a datasheet figure: bench check pending.
const OFF_TO_ON_MS: u64 = 3_000;

/// Shortest GNSS window when the modem had to be switched on for it (ms): the receiver starts
/// cold, and there is no session the longer wait could hold up.
const GNSS_COLD_WINDOW_MS: u32 = 90_000;

/// Configuration for the SIM7080G cellular relay connection.
#[derive(Copy, Clone, Debug)]
pub struct ModemConfig<'a> {
    /// Cellular APN (e.g. `"internet"`).
    pub apn: &'a str,
    /// Relay UDP host (domain name or IPv4 address).
    pub relay_host: &'a str,
    /// Relay UDP port.
    pub relay_port: u16,
    /// Modem AT/power/GNSS timing parameters.
    pub timing: ModemTimingConfig,
}

/// Zero-heap async `SIM7080G` driver implementing [`rstart_core::CellularModem`].
pub struct Sim7080g<'a, U, PWR, DTR, I> {
    uart: U,
    pwrkey: PWR,
    dtr: DTR,
    /// The power chip; its DC3 output supplies the modem.
    pmu: Axp2101<I>,
    cfg: ModemConfig<'a>,
    powered: bool,
    udp_open: bool,
    /// The last `power_on` ended because no SIM is inserted.
    no_sim: bool,
    /// Since when the modem is off for certain. `None` when it is on or may be.
    off_at: Option<Instant>,
    rx_buf: [u8; 1024],
    /// `true` when the last `AT+CEDRXS=0` (eDRX off) at power-on returned an error.
    edrx_disable_failed: bool,
}

impl<'a, U, PWR, DTR, I> Sim7080g<'a, U, PWR, DTR, I>
where
    U: Read + Write,
    PWR: OutputPin,
    DTR: OutputPin,
    I: I2c,
{
    /// Creates a new `SIM7080G` driver in the powered-off state. `pwrkey` must already be
    /// driven LOW (released).
    pub const fn new(
        uart: U,
        pwrkey: PWR,
        dtr: DTR,
        pmu: Axp2101<I>,
        cfg: ModemConfig<'a>,
    ) -> Self {
        Self {
            uart,
            pwrkey,
            dtr,
            pmu,
            cfg,
            powered: false,
            udp_open: false,
            no_sim: false,
            off_at: None,
            rx_buf: [0u8; 1024],
            edrx_disable_failed: false,
        }
    }

    /// Drives GPIO41 HIGH for `hold_ms`, which holds the module's `PWRKEY` low through the
    /// board's NPN stage and toggles its power state, then releases it (LOW).
    async fn pulse_pwrkey(&mut self, hold_ms: u64) -> Result<(), HalError> {
        self.pwrkey.set_high().map_err(|_| HalError::IoError)?;
        Timer::after(Duration::from_millis(hold_ms)).await;
        self.pwrkey.set_low().map_err(|_| HalError::IoError)?;
        Ok(())
    }

    /// Discards bytes already waiting on the UART (late replies, URCs) until it has been
    /// quiet for `drain_quiet_ms`. Bounded, in case it never is.
    async fn drain_input(&mut self) {
        let quiet = Duration::from_millis(self.cfg.timing.drain_quiet_ms);
        for _ in 0..self.rx_buf.len() {
            match embassy_time::with_timeout(quiet, self.uart.read(&mut self.rx_buf)).await {
                Ok(Ok(1..)) => continue,
                _ => break,
            }
        }
    }

    /// Writes `cmd` followed by `\r\n`, after draining stale input.
    async fn write_cmd(&mut self, cmd: &[u8]) -> Result<(), HalError> {
        let _ = self.dtr.set_low(); // Wake UART from sleep.
        self.drain_input().await;
        self.uart
            .write_all(cmd)
            .await
            .map_err(|_| HalError::ModemError)?;
        self.uart
            .write_all(b"\r\n")
            .await
            .map_err(|_| HalError::ModemError)?;
        self.uart.flush().await.map_err(|_| HalError::ModemError)
    }

    /// Reads one byte. `None` when none comes within `wait_ms`.
    async fn read_byte_within(&mut self, wait_ms: u64) -> Result<Option<u8>, HalError> {
        let mut byte = [0u8; 1];
        let wait = Duration::from_millis(wait_ms);
        match embassy_time::with_timeout(wait, self.uart.read(&mut byte)).await {
            Ok(Ok(1)) => Ok(Some(byte[0])),
            Ok(Err(_)) => Err(HalError::ModemError),
            Ok(Ok(_)) | Err(_) => Ok(None),
        }
    }

    /// Reads one byte, or gives up once `deadline` has passed.
    async fn read_byte(&mut self, deadline: Instant) -> Result<u8, HalError> {
        while Instant::now() < deadline {
            let slice_ms = self.cfg.timing.uart_read_slice_ms;
            if let Some(byte) = self.read_byte_within(slice_ms).await? {
                return Ok(byte);
            }
        }
        Err(HalError::Timeout)
    }

    /// Reads into `self.rx_buf` (from the start) until the data ends with one of `done`.
    /// Returns the byte count and the index of the pattern that matched. An `ERROR`,
    /// `+CME ERROR: <n>` or `+CMS ERROR: <n>` reply ends the read as [`HalError::ModemError`].
    async fn read_until(
        &mut self,
        done: &[&[u8]],
        timeout_ms: u64,
    ) -> Result<(usize, usize), HalError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut total = 0usize;

        while total < self.rx_buf.len() {
            self.rx_buf[total] = self.read_byte(deadline).await?;
            total += 1;
            let slice = &self.rx_buf[..total];
            if let Some(i) = done.iter().position(|d| slice.ends_with(d)) {
                return Ok((total, i));
            }
            if is_error_reply(slice) {
                return Err(HalError::ModemError);
            }
        }

        Err(HalError::Timeout)
    }

    /// Sends an AT command and collects the response into `self.rx_buf` until `OK`, or an
    /// error reply.
    async fn send_at(&mut self, cmd: &[u8], timeout_ms: u64) -> Result<usize, HalError> {
        self.write_cmd(cmd).await?;
        self.read_until(&[OK], timeout_ms).await.map(|(n, _)| n)
    }

    /// Waits for an unsolicited line starting with `prefix`. On success `self.rx_buf[..n]`
    /// holds the rest of that line (without `\r\n`).
    async fn wait_line(&mut self, prefix: &[u8], timeout_ms: u64) -> Result<usize, HalError> {
        self.read_until(&[prefix], timeout_ms).await?;
        let (n, _) = self.read_until(&[b"\r\n"], timeout_ms).await?;
        Ok(n - 2)
    }

    /// `true` when `AT+CNACT?` reports PDP context 0 active.
    async fn pdp_active(&mut self) -> bool {
        let short_ms = self.cfg.timing.at_short_timeout_ms;
        match self.send_at(b"AT+CNACT?", short_ms).await {
            Ok(n) => contains_bytes(&self.rx_buf[..n], b"+CNACT: 0,1"),
            Err(_) => false,
        }
    }

    /// Waits up to [`SIM_READY_WAIT_MS`] for `AT+CPIN?` to report `READY` (right after
    /// power-on the SIM can answer "busy" for a moment), or [`SIM_ABSENT_WAIT_MS`] when the
    /// modem reports no SIM inserted. Without a ready SIM there is no attach, so the 60 s
    /// attach wait is skipped. Only "not inserted" sets `no_sim`: a slow SIM
    /// keeps the normal schedule, in which the modem stays on between attempts.
    async fn wait_sim_ready(&mut self) -> Result<(), HalError> {
        let short_ms = self.cfg.timing.at_short_timeout_ms;
        let started = Instant::now();
        loop {
            self.write_cmd(b"AT+CPIN?").await?;
            let absent = match self.read_until(&[OK, CME_SIM_NOT_INSERTED], short_ms).await {
                Ok((n, 0)) if contains_bytes(&self.rx_buf[..n], b"+CPIN: READY") => return Ok(()),
                Ok((_, 1)) => true,
                _ => false,
            };
            let wait_ms = if absent {
                SIM_ABSENT_WAIT_MS
            } else {
                SIM_READY_WAIT_MS
            };
            if started.elapsed() >= Duration::from_millis(wait_ms) {
                esp_println::println!("modem: no SIM ready (AT+CPIN?); not attaching");
                self.no_sim = absent;
                return Err(HalError::ModemError);
            }
            Timer::after(Duration::from_millis(1_000)).await;
        }
    }

    /// Polls `AT+CGATT?` until the modem reports packet-service attach.
    async fn wait_attached(&mut self) -> Result<(), HalError> {
        let t = self.cfg.timing;
        let deadline = Instant::now() + Duration::from_millis(t.attach_timeout_ms);
        loop {
            if let Ok(n) = self.send_at(b"AT+CGATT?", t.at_short_timeout_ms).await {
                if contains_bytes(&self.rx_buf[..n], b"+CGATT: 1") {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                return Err(HalError::Timeout);
            }
            Timer::after(Duration::from_millis(t.attach_poll_interval_ms)).await;
        }
    }

    /// Activates PDP context 0 and waits until it is up.
    async fn activate_pdp(&mut self) -> Result<(), HalError> {
        let open_ms = self.cfg.timing.at_net_open_timeout_ms;
        if self.pdp_active().await {
            return Ok(());
        }
        match self.send_at(b"AT+CNACT=0,1", open_ms).await {
            Ok(n) => {
                if contains_bytes(&self.rx_buf[..n], b"+APP PDP: 0,ACTIVE") {
                    return Ok(());
                }
                // Activation completes later with the `+APP PDP: 0,ACTIVE` URC.
                if let Ok(len) = self.wait_line(b"+APP PDP: 0,", open_ms).await {
                    if self.rx_buf[..len].starts_with(b"ACTIVE") {
                        return Ok(());
                    }
                }
            }
            // An error here can also mean the context was already active.
            Err(_) => {}
        }
        if self.pdp_active().await {
            Ok(())
        } else {
            Err(HalError::ModemError)
        }
    }

    /// Asks the modem to switch itself off; `true` when it confirms.
    async fn shut_down(&mut self) -> bool {
        let td_ms = self.cfg.timing.at_teardown_timeout_ms;
        // The reply to `AT+CPOWD=1` is `NORMAL POWER DOWN`, not `OK`.
        self.write_cmd(b"AT+CPOWD=1").await.is_ok()
            && self
                .read_until(&[b"NORMAL POWER DOWN"], td_ms)
                .await
                .is_ok()
    }

    /// Probes with `AT` up to `attempts` times; `true` as soon as the modem answers.
    async fn answers(&mut self, attempts: u8) -> bool {
        for _ in 0..attempts {
            let short_ms = self.cfg.timing.at_short_timeout_ms;
            if self.send_at(b"AT", short_ms).await.is_ok() {
                return true;
            }
            Timer::after(Duration::from_millis(PROBE_GAP_MS)).await;
        }
        false
    }

    /// Everything `power_on` does before the network attach: PWRKEY/AT probe, echo off,
    /// error format, RAT selection and eDRX off. Opens no PDP context or socket.
    async fn power_on_prefix(&mut self) -> Result<(), HalError> {
        let t = self.cfg.timing;

        if let Some(at) = self.off_at.take() {
            Timer::at(at + Duration::from_millis(OFF_TO_ON_MS)).await;
        }

        // `cut_supply` may have been here, or the setup may have failed at boot. The supply must
        // come on even if the setup fails again; without it the probes below find no modem.
        if self.pmu.init().await.is_err() {
            let _ = self.pmu.switch_dc3_on().await;
        }

        // A modem that already answers is on: pulsing PWRKEY now would turn it off.
        if !self.answers(ON_PROBE_ATTEMPTS).await {
            self.pulse_pwrkey(t.pwrkey_hold_ms).await?;
            Timer::after(Duration::from_millis(t.boot_settle_ms)).await;
            // Sync autobaud: the module takes a few seconds to answer after the pulse.
            if !self.answers(t.boot_probe_attempts).await {
                // A hung module ignores PWRKEY as well: the next attempt gets a cold one.
                let _ = self.cut_supply().await;
                return Err(HalError::Timeout);
            }
        }
        self.powered = true;

        // Echo off, numeric `+CME ERROR: <n>` replies.
        self.send_at(b"ATE0", t.at_short_timeout_ms).await?;
        self.send_at(b"AT+CMEE=1", t.at_short_timeout_ms).await?;

        // A reset of the ESP32 alone during a GNSS window leaves GNSS on.
        self.gnss_off().await;

        // LTE-only (`CNMP=38`) + Cat-M1 (`CMNB=1`).
        self.send_at(b"AT+CNMP=38", t.at_medium_timeout_ms).await?;
        self.send_at(b"AT+CMNB=1", t.at_medium_timeout_ms).await?;

        // eDRX off: a 20.48 s paging cycle could outlast the relay's 15 s challenge TTL.
        // A refusal is not fatal (the network may simply not offer eDRX); it is kept for
        // the bench `sense` output.
        self.edrx_disable_failed = self
            .send_at(b"AT+CEDRXS=0", t.at_medium_timeout_ms)
            .await
            .is_err();
        Ok(())
    }

    /// `true` when the last eDRX-off command at power-on was refused (bench `sense` output).
    #[cfg(feature = "bench")]
    pub fn edrx_disable_failed(&self) -> bool {
        self.edrx_disable_failed
    }

    /// Powers the modem on far enough for GNSS (see `power_on_prefix`) but does not attach,
    /// activate a PDP context or open the socket. Does nothing when already powered.
    pub async fn power_on_gnss_only(&mut self) -> Result<(), HalError> {
        if self.powered {
            return Ok(());
        }
        self.power_on_prefix().await
    }

    async fn open_udp_socket(&mut self) -> Result<(), HalError> {
        let med_ms = self.cfg.timing.at_medium_timeout_ms;
        let open_ms = self.cfg.timing.at_net_open_timeout_ms;

        self.wait_sim_ready().await?;
        self.wait_attached()
            .await
            .inspect_err(failed("network attach (AT+CGATT?)"))?;

        // Configure and activate PDP context 0.
        let mut apn_cmd: StackBuf<96> = StackBuf::new();
        let _ = write!(apn_cmd, "AT+CNCFG=0,1,\"{}\"", self.cfg.apn);
        let _ = self
            .send_at(apn_cmd.as_bytes(), med_ms)
            .await
            .inspect_err(failed("setting the APN (AT+CNCFG)"));
        self.activate_pdp()
            .await
            .inspect_err(failed("data connection (AT+CNACT)"))?;

        // A socket left open (for example across an ESP-only reset) would make CAOPEN fail.
        let _ = self.send_at(b"AT+CACLOSE=0", med_ms).await;

        self.open_relay_socket(open_ms)
            .await
            .inspect_err(failed("socket to the relay (AT+CAOPEN)"))?;
        self.udp_open = true;
        Ok(())
    }

    /// Opens UDP socket 0 to the relay server. Success is `+CAOPEN: 0,0`, not the `OK`.
    async fn open_relay_socket(&mut self, open_ms: u64) -> Result<(), HalError> {
        let mut open_cmd: StackBuf<128> = StackBuf::new();
        let _ = write!(
            open_cmd,
            "AT+CAOPEN=0,0,\"UDP\",\"{}\",{}",
            self.cfg.relay_host, self.cfg.relay_port
        );
        let n = self.send_at(open_cmd.as_bytes(), open_ms).await?;
        let result = match find_subslice(&self.rx_buf[..n], b"+CAOPEN: ") {
            Some(pos) => parse_caopen_result(&self.rx_buf[pos + 9..n]),
            None => {
                let len = self.wait_line(b"+CAOPEN: ", open_ms).await?;
                parse_caopen_result(&self.rx_buf[..len])
            }
        };
        if result != Some(0) {
            return Err(HalError::ModemError);
        }
        Ok(())
    }

    /// The GNSS window of [`CellularModem::acquire_gnss_fix`]; the modem must be on.
    async fn gnss_window(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        let med_ms = self.cfg.timing.at_medium_timeout_ms;
        // Enforce SIM7080G LTE/GNSS RF mutual exclusion: pause LTE data before enabling GNSS.
        let was_udp_open = self.udp_open;
        self.close_udp_socket().await;

        // Without it an active antenna hears nothing; the search is tried all the same.
        let _ = self.pmu.set_gnss_antenna_power(true).await;
        let result = match self.send_at(b"AT+CGNSPWR=1", med_ms).await {
            Ok(_) => Ok(self.poll_gnss_fix(timeout_ms).await),
            Err(e) => Err(e),
        };

        // Also after an error: GNSS may be on although the reply was lost.
        self.gnss_off().await;
        if was_udp_open {
            let _ = self.open_udp_socket().await;
        }
        result
    }

    /// Polls `AT+CGNSINF` until there is a fix or `timeout_ms` has passed.
    async fn poll_gnss_fix(&mut self, timeout_ms: u32) -> Option<GnssFix> {
        let t = self.cfg.timing;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        while Instant::now() < deadline {
            if let Ok(n) = self.send_at(b"AT+CGNSINF", t.at_short_timeout_ms).await {
                if let Ok(text) = core::str::from_utf8(&self.rx_buf[..n]) {
                    if let Some(fix) = parse_cgnsinf(text) {
                        return Some(fix);
                    }
                }
            }
            Timer::after(Duration::from_millis(t.gnss_poll_interval_ms)).await;
        }
        None
    }

    /// Switches GNSS and its antenna off, trying twice: LTE cannot attach while GNSS is on, and the
    /// antenna would take current from the parked car.
    async fn gnss_off(&mut self) {
        if self.pmu.set_gnss_antenna_power(false).await.is_err() {
            let _ = self.pmu.set_gnss_antenna_power(false).await;
        }
        let med_ms = self.cfg.timing.at_medium_timeout_ms;
        if self.send_at(b"AT+CGNSPWR=0", med_ms).await.is_err() {
            let _ = self.send_at(b"AT+CGNSPWR=0", med_ms).await;
        }
    }

    async fn close_udp_socket(&mut self) {
        let med_ms = self.cfg.timing.at_medium_timeout_ms;
        let td_ms = self.cfg.timing.at_teardown_timeout_ms;
        if self.udp_open {
            let _ = self.send_at(b"AT+CACLOSE=0", med_ms).await;
            self.udp_open = false;
        }
        let _ = self.send_at(b"AT+CNACT=0,0", td_ms).await;
    }
}

impl<'a, U, PWR, DTR, I> CellularModem for Sim7080g<'a, U, PWR, DTR, I>
where
    U: Read + Write,
    PWR: OutputPin,
    DTR: OutputPin,
    I: I2c,
{
    async fn power_on(&mut self) -> Result<(), HalError> {
        self.no_sim = false;
        self.power_on_prefix()
            .await
            .inspect_err(failed("start-up"))?;
        self.open_udp_socket().await
    }

    /// `Ok` only when the modem is off for certain. One that does not confirm loses its supply.
    async fn power_off(&mut self) -> Result<(), HalError> {
        if self.off_at.is_some() {
            return Ok(());
        }
        self.close_udp_socket().await;
        if !(self.shut_down().await || self.shut_down().await) {
            return self.cut_supply().await;
        }
        self.powered = false;
        self.off_at = Some(Instant::now());
        Ok(())
    }

    async fn cut_supply(&mut self) -> Result<(), HalError> {
        self.powered = false;
        self.udp_open = false;
        self.pmu.switch_dc3_off().await?;
        self.off_at = Some(Instant::now());
        Ok(())
    }

    fn no_sim(&self) -> bool {
        self.no_sim
    }

    async fn release_cellular_data(&mut self) {
        if self.powered {
            self.close_udp_socket().await;
        }
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        if !self.powered {
            return Err(HalError::ModemError);
        }
        if data.is_empty() || data.len() > MAX_UDP_PAYLOAD {
            return Err(HalError::Unsupported);
        }
        if !self.udp_open {
            self.open_udp_socket().await?;
        }

        let t = self.cfg.timing;
        let mut cmd: StackBuf<32> = StackBuf::new();
        let _ = write!(cmd, "AT+CASEND=0,{}", data.len());
        self.write_cmd(cmd.as_bytes()).await?;

        // Stream the payload only once the modem asks for it.
        self.read_until(&[b">"], t.send_prompt_timeout_ms).await?;
        self.uart
            .write_all(data)
            .await
            .map_err(|_| HalError::ModemError)?;
        self.uart.flush().await.map_err(|_| HalError::ModemError)?;

        // This command's own `OK` (or error) ends the send.
        self.read_until(&[OK], t.at_medium_timeout_ms).await?;
        Ok(())
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        if !self.powered || !self.udp_open {
            return Err(HalError::ModemError);
        }

        let t = self.cfg.timing;
        let max_len = buf.len().min(self.rx_buf.len());
        let mut cmd: StackBuf<32> = StackBuf::new();
        let _ = write!(cmd, "AT+CARECV=0,{}", max_len);

        self.write_cmd(cmd.as_bytes()).await?;

        // `+CARECV` binary framing:
        //   - No data: `\r\n+CARECV: 0\r\n\r\nOK\r\n`
        //   - Data:    `\r\n+CARECV: <len>,<exact len binary bytes>\r\nOK\r\n`
        // Parse the header up to the comma first, then read `<len>` raw bytes verbatim.
        let deadline = Instant::now() + Duration::from_millis(t.at_short_timeout_ms);
        let mut hdr_len = 0usize;
        let pkt_len = loop {
            if hdr_len >= 64 {
                return Err(HalError::Timeout);
            }
            self.rx_buf[hdr_len] = self.read_byte(deadline).await?;
            hdr_len += 1;
            let slice = &self.rx_buf[..hdr_len];
            if is_error_reply(slice) {
                // The manual does not say how "no data" reads. An error counts as
                // one only when the data connection is really gone.
                if self.pdp_active().await {
                    return Ok(0);
                }
                return Err(HalError::ModemError);
            }
            if let Some(pos) = find_subslice(slice, b"+CARECV: ") {
                let after = &slice[pos + 9..];
                if let Some(comma) = after.iter().position(|&b| b == b',') {
                    let len_str = core::str::from_utf8(&after[..comma]).unwrap_or("0");
                    break parse_u32(len_str).unwrap_or(0) as usize;
                }
                if after.ends_with(b"\r\n") {
                    // `+CARECV: 0\r\n` -> no data available.
                    break 0;
                }
            } else if contains_bytes(slice, b"\r\nOK\r\n") {
                return Ok(0);
            }
        };

        // Read exact binary payload length so embedded `\r\nOK\r\n` bytes never truncate ciphertext.
        for i in 0..pkt_len {
            let byte = self.read_byte(deadline).await?;
            if let Some(to) = buf.get_mut(i) {
                *to = byte;
            }
        }

        // Drain trailing `\r\nOK\r\n` after binary payload. The packet is in: a missing end
        // neither loses it nor keeps the main loop waiting.
        let mut tail_len = 0usize;
        while Instant::now() < deadline && tail_len < 32 {
            let Ok(Some(byte)) = self.read_byte_within(t.uart_read_slice_ms / 2).await else {
                break;
            };
            self.rx_buf[tail_len] = byte;
            tail_len += 1;
            if contains_bytes(&self.rx_buf[..tail_len], b"OK\r\n") {
                break;
            }
        }

        Ok(pkt_len.min(buf.len()))
    }

    async fn acquire_gnss_fix(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        if self.powered {
            return self.gnss_window(timeout_ms).await;
        }
        // The modem rests between connection attempts: switch it on for this fix only.
        let res = match self.power_on_gnss_only().await {
            Ok(()) => self.gnss_window(timeout_ms.max(GNSS_COLD_WINDOW_MS)).await,
            Err(e) => Err(e),
        };
        let _ = self.power_off().await;
        res
    }
}

/// Prints which step of getting on the air failed: a wrong APN must not look like no coverage.
fn failed(step: &'static str) -> impl FnOnce(&HalError) {
    move |e| esp_println::println!("modem: {step} failed ({e:?})")
}

/// Parses a `SIM7080G` `+CGNSINF` response line into a [`GnssFix`].
///
/// # `+CGNSINF` Comma-Separated Field Table (SIM7080 Series AT Command Manual)
/// | Index | Field | Example | Notes |
/// | :--- | :--- | :--- | :--- |
/// | 0 | `GNSS run status` | `1` | `0` = off, `1` = on |
/// | 1 | `Fix status` | `1` | `1` = valid fix (required) |
/// | 2 | `UTC date & time` | `20260115123456.000` | `yyyyMMddhhmmss.sss` |
/// | 3 | `Latitude` | `44.647612` | Decimal degrees (`[-90, 90]`) |
/// | 4 | `Longitude` | `-63.580634` | Decimal degrees (`[-180, 180]`) |
/// | 5 | `MSL Altitude` | `25.400` | Meters |
/// | 6 | `Speed Over Ground` | `0.00` | km/h |
/// | 7 | `Course Over Ground` | `0.00` | Degrees |
/// | 8 | `Fix Mode` | `1` | `0` = none, `1` = 2D/3D |
/// | 9 | `Reserved1` | (empty) | — |
/// | 10 | `HDOP` | `1.2` | Horizontal dilution of precision (accuracy ≈ `HDOP × 5 m`) |
pub fn parse_cgnsinf(resp: &str) -> Option<GnssFix> {
    let line = resp
        .lines()
        .find(|l| l.trim_start().starts_with("+CGNSINF:"))?;
    let body = line.split_once(':')?.1.trim();
    let mut fields = body.split(',');

    let _run = fields.next()?;
    let fix_status = fields.next()?;
    if fix_status.trim() != "1" {
        return None;
    }
    let utc_str = fields.next()?;
    let lat_str = fields.next()?;
    let lon_str = fields.next()?;
    let _alt = fields.next()?;
    let _speed = fields.next()?;
    let _course = fields.next()?;
    let _fix_mode = fields.next()?;
    let _reserved1 = fields.next()?;
    let hdop_str = fields.next().unwrap_or("2.0");

    let lat_e7 = parse_coord_e7(lat_str)?;
    let lon_e7 = parse_coord_e7(lon_str)?;
    // Approximate horizontal accuracy in meters from HDOP (HDOP * 5 m, clamped to u16).
    let hdop_x10 = parse_fixed_u32(hdop_str, 1).unwrap_or(20);
    let acc_m = (hdop_x10.saturating_mul(5) / 10).clamp(1, u16::MAX as u32) as u16;

    Some(GnssFix {
        lat_e7,
        lon_e7,
        acc_m,
        utc_unix_s: utc_from_cgnsinf(utc_str.trim()),
    })
}

/// Parses a signed decimal degree string (e.g. `"-63.580634"`) into `deg * 1e7` without floats.
fn parse_coord_e7(s: &str) -> Option<i32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, f),
        None => (rest, ""),
    };
    let whole = parse_u32(int_part)? as i64;
    let mut frac: i64 = 0;
    let mut digits = 0u32;
    for b in frac_part.bytes().take(7) {
        if !b.is_ascii_digit() {
            return None;
        }
        frac = frac * 10 + (b - b'0') as i64;
        digits += 1;
    }
    for _ in digits..7 {
        frac *= 10;
    }
    let scaled = whole * 10_000_000 + frac;
    let signed = if neg { -scaled } else { scaled };
    i32::try_from(signed).ok()
}

fn parse_fixed_u32(s: &str, frac_digits: u32) -> Option<u32> {
    let s = s.trim();
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i, f),
        None => (s, ""),
    };
    let mut val = parse_u32(int_part)?;
    let mut count = 0u32;
    for b in frac_part.bytes().take(frac_digits as usize) {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u32)?;
        count += 1;
    }
    for _ in count..frac_digits {
        val = val.checked_mul(10)?;
    }
    Some(val)
}

fn parse_u32(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut acc = 0u32;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(acc)
}

/// Parses the `<result>` of `+CAOPEN: <cid>,<result>` (`0` is success).
fn parse_caopen_result(line: &[u8]) -> Option<u32> {
    let end = line
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(line.len());
    let text = core::str::from_utf8(&line[..end]).ok()?;
    let (_cid, result) = text.split_once(',')?;
    parse_u32(result)
}

/// `true` when `resp` ends with a complete error reply: `ERROR`, `+CME ERROR: <n>` or
/// `+CMS ERROR: <n>`.
fn is_error_reply(resp: &[u8]) -> bool {
    if resp.ends_with(b"\r\nERROR\r\n") {
        return true;
    }
    let Some(body) = resp.strip_suffix(b"\r\n") else {
        return false;
    };
    let line_start = body.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let line = &body[line_start..];
    line.starts_with(b"+CME ERROR:") || line.starts_with(b"+CMS ERROR:")
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle).is_some()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
