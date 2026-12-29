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

use crate::at::{
    contains_bytes, failed, find_subslice, is_error_reply, parse_fixed_u32, parse_u32, AtPort,
    ModemConfig, SimState, StackBuf, OK,
};
use crate::axp2101::Axp2101;

/// Largest payload `AT+CASEND=<cid>,<datalen>` accepts (SIM7080 AT manual, 1..=1460).
pub const MAX_UDP_PAYLOAD: usize = 1460;

/// Length of the HIGH pulse on GPIO41, which holds the module's `PWRKEY` low through the board's
/// NPN stage (ms; datasheet >= 1000 ms to power on).
const PWRKEY_HOLD_MS: u64 = 1_200;

/// Wait after the `PWRKEY` pulse before the first `AT` autobaud probe (ms).
const BOOT_SETTLE_MS: u64 = 2_500;

/// `AT` probes after the power-on pulse before giving up.
const BOOT_PROBE_ATTEMPTS: u8 = 10;

/// `AT` probes before a modem counts as off. PWRKEY switches a running modem off, so one lost
/// reply must not lead to a pulse.
const ON_PROBE_ATTEMPTS: u8 = 3;

/// Quiet time after a power-off or a cut supply before the next PWRKEY pulse (ms). The module
/// may still be shutting down when it reports `NORMAL POWER DOWN`; an early pulse would be
/// ignored. Chosen with margin, not from a datasheet figure: bench check pending.
const OFF_TO_ON_MS: u64 = 3_000;

/// Shortest GNSS window when the modem had to be switched on for it (ms): the receiver starts
/// cold, and there is no session the longer wait could hold up.
const GNSS_COLD_WINDOW_MS: u32 = 90_000;

/// Zero-heap async `SIM7080G` driver implementing [`rstart_core::CellularModem`].
pub struct Sim7080g<'a, U, PWR, DTR, I> {
    at: AtPort<'a, U>,
    pwrkey: PWR,
    dtr: DTR,
    /// The power chip; its DC3 output supplies the modem.
    pmu: Axp2101<I>,
    powered: bool,
    udp_open: bool,
    /// The last `power_on` ended because no SIM is inserted.
    no_sim: bool,
    /// Since when the modem is off for certain. `None` when it is on or may be.
    off_at: Option<Instant>,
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
            at: AtPort::new(uart, cfg),
            pwrkey,
            dtr,
            pmu,
            powered: false,
            udp_open: false,
            no_sim: false,
            off_at: None,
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

    /// `true` when `AT+CNACT?` reports PDP context 0 active.
    async fn pdp_active(&mut self) -> bool {
        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        match self.at.send_at(b"AT+CNACT?", short_ms).await {
            Ok(n) => contains_bytes(&self.at.rx_buf[..n], b"+CNACT: 0,1"),
            Err(_) => false,
        }
    }

    /// Activates PDP context 0 and waits until it is up.
    async fn activate_pdp(&mut self) -> Result<(), HalError> {
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;
        if self.pdp_active().await {
            return Ok(());
        }
        match self.at.send_at(b"AT+CNACT=0,1", open_ms).await {
            Ok(n) => {
                if contains_bytes(&self.at.rx_buf[..n], b"+APP PDP: 0,ACTIVE") {
                    return Ok(());
                }
                // Activation completes later with the `+APP PDP: 0,ACTIVE` URC.
                if let Ok(len) = self.at.wait_line(b"+APP PDP: 0,", open_ms).await {
                    if self.at.rx_buf[..len].starts_with(b"ACTIVE") {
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
        let td_ms = self.at.cfg.timing.at_teardown_timeout_ms;
        // The reply to `AT+CPOWD=1` is `NORMAL POWER DOWN`, not `OK`.
        self.at.write_cmd(b"AT+CPOWD=1").await.is_ok()
            && self
                .at
                .read_until(&[b"NORMAL POWER DOWN"], td_ms)
                .await
                .is_ok()
    }

    /// Everything `power_on` does before the network attach: PWRKEY/AT probe, echo off,
    /// error format, RAT selection and eDRX off. Opens no PDP context or socket.
    async fn power_on_prefix(&mut self) -> Result<(), HalError> {
        let t = self.at.cfg.timing;
        let _ = self.dtr.set_low(); // Keeps the modem's UART awake.

        if let Some(at) = self.off_at.take() {
            Timer::at(at + Duration::from_millis(OFF_TO_ON_MS)).await;
        }

        // `cut_supply` may have been here, or the setup may have failed at boot. The supply must
        // come on even if the setup fails again; without it the probes below find no modem.
        if self.pmu.init().await.is_err() {
            let _ = self.pmu.switch_dc3_on().await;
        }

        // A modem that already answers is on: pulsing PWRKEY now would turn it off.
        if !self.at.answers(ON_PROBE_ATTEMPTS).await {
            self.pulse_pwrkey(PWRKEY_HOLD_MS).await?;
            Timer::after(Duration::from_millis(BOOT_SETTLE_MS)).await;
            // Sync autobaud: the module takes a few seconds to answer after the pulse.
            if !self.at.answers(BOOT_PROBE_ATTEMPTS).await {
                // A hung module ignores PWRKEY as well: the next attempt gets a cold one.
                let _ = self.cut_supply().await;
                return Err(HalError::Timeout);
            }
        }
        self.powered = true;

        // Echo off, numeric `+CME ERROR: <n>` replies.
        self.at.send_at(b"ATE0", t.at_short_timeout_ms).await?;
        self.at.send_at(b"AT+CMEE=1", t.at_short_timeout_ms).await?;

        // A reset of the ESP32 alone during a GNSS window leaves GNSS on.
        self.gnss_off().await;

        // LTE-only (`CNMP=38`) + Cat-M1 (`CMNB=1`).
        self.at
            .send_at(b"AT+CNMP=38", t.at_medium_timeout_ms)
            .await?;
        self.at
            .send_at(b"AT+CMNB=1", t.at_medium_timeout_ms)
            .await?;

        // eDRX off: a 20.48 s paging cycle could outlast the relay's 15 s challenge TTL.
        // A refusal is not fatal (the network may simply not offer eDRX); it is kept for
        // the bench `sense` output.
        self.edrx_disable_failed = self
            .at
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
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;

        let sim = self.at.wait_sim_ready().await?;
        if sim != SimState::Ready {
            // Only "not inserted" sets `no_sim`: a slow SIM keeps the normal schedule, in which
            // the modem stays on between attempts.
            self.no_sim = sim == SimState::Absent;
            return Err(HalError::ModemError);
        }
        self.at
            .wait_attached()
            .await
            .inspect_err(failed("network attach (AT+CGATT?)"))?;

        // Configure and activate PDP context 0.
        let mut apn_cmd: StackBuf<96> = StackBuf::new();
        let _ = write!(apn_cmd, "AT+CNCFG=0,1,\"{}\"", self.at.cfg.apn);
        let _ = self
            .at
            .send_at(apn_cmd.as_bytes(), med_ms)
            .await
            .inspect_err(failed("setting the APN (AT+CNCFG)"));
        self.activate_pdp()
            .await
            .inspect_err(failed("data connection (AT+CNACT)"))?;

        // A socket left open (for example across an ESP-only reset) would make CAOPEN fail.
        let _ = self.at.send_at(b"AT+CACLOSE=0", med_ms).await;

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
            self.at.cfg.relay_host, self.at.cfg.relay_port
        );
        let n = self.at.send_at(open_cmd.as_bytes(), open_ms).await?;
        let result = match find_subslice(&self.at.rx_buf[..n], b"+CAOPEN: ") {
            Some(pos) => parse_caopen_result(&self.at.rx_buf[pos + 9..n]),
            None => {
                let len = self.at.wait_line(b"+CAOPEN: ", open_ms).await?;
                parse_caopen_result(&self.at.rx_buf[..len])
            }
        };
        if result != Some(0) {
            return Err(HalError::ModemError);
        }
        Ok(())
    }

    /// The GNSS window of [`CellularModem::acquire_gnss_fix`]; the modem must be on.
    async fn gnss_window(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        // Enforce SIM7080G LTE/GNSS RF mutual exclusion: pause LTE data before enabling GNSS.
        let was_udp_open = self.udp_open;
        self.close_udp_socket().await;

        // Without it an active antenna hears nothing; the search is tried all the same.
        let _ = self.pmu.set_gnss_antenna_power(true).await;
        let result = match self.at.send_at(b"AT+CGNSPWR=1", med_ms).await {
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
        let t = self.at.cfg.timing;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        while Instant::now() < deadline {
            if let Ok(n) = self.at.send_at(b"AT+CGNSINF", t.at_short_timeout_ms).await {
                if let Ok(text) = core::str::from_utf8(&self.at.rx_buf[..n]) {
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
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        if self.at.send_at(b"AT+CGNSPWR=0", med_ms).await.is_err() {
            let _ = self.at.send_at(b"AT+CGNSPWR=0", med_ms).await;
        }
    }

    async fn close_udp_socket(&mut self) {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        let td_ms = self.at.cfg.timing.at_teardown_timeout_ms;
        if self.udp_open {
            let _ = self.at.send_at(b"AT+CACLOSE=0", med_ms).await;
            self.udp_open = false;
        }
        let _ = self.at.send_at(b"AT+CNACT=0,0", td_ms).await;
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

        let t = self.at.cfg.timing;
        let mut cmd: StackBuf<32> = StackBuf::new();
        let _ = write!(cmd, "AT+CASEND=0,{}", data.len());
        self.at.write_cmd(cmd.as_bytes()).await?;

        // Stream the payload only once the modem asks for it.
        self.at
            .read_until(&[b">"], t.send_prompt_timeout_ms)
            .await?;
        self.at.write_raw(data).await?;

        // This command's own `OK` (or error) ends the send.
        self.at.read_until(&[OK], t.at_medium_timeout_ms).await?;
        Ok(())
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        if !self.powered || !self.udp_open {
            return Err(HalError::ModemError);
        }

        let t = self.at.cfg.timing;
        let max_len = buf.len().min(self.at.rx_buf.len());
        let mut cmd: StackBuf<32> = StackBuf::new();
        let _ = write!(cmd, "AT+CARECV=0,{}", max_len);

        self.at.write_cmd(cmd.as_bytes()).await?;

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
            self.at.rx_buf[hdr_len] = self.at.read_byte(deadline).await?;
            hdr_len += 1;
            let slice = &self.at.rx_buf[..hdr_len];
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
            let byte = self.at.read_byte(deadline).await?;
            if let Some(to) = buf.get_mut(i) {
                *to = byte;
            }
        }

        // Drain trailing `\r\nOK\r\n` after binary payload. The packet is in: a missing end
        // neither loses it nor keeps the main loop waiting.
        let mut tail_len = 0usize;
        while Instant::now() < deadline && tail_len < 32 {
            let Ok(Some(byte)) = self.at.read_byte_within(t.uart_read_slice_ms / 2).await else {
                break;
            };
            self.at.rx_buf[tail_len] = byte;
            tail_len += 1;
            if contains_bytes(&self.at.rx_buf[..tail_len], b"OK\r\n") {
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
