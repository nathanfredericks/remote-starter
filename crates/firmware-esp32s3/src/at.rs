//! What every modem driver needs of an AT command port: sending a command, reading its reply, and
//! the waits for the SIM card and the network.
//!
//! - `ERROR`, `+CME ERROR: <n>` and `+CMS ERROR: <n>` all end a command as a modem error.
//! - Stale bytes (late `OK`s, URCs) are drained before every command, so an old reply never
//!   completes a new one.

use embassy_time::{Duration, Instant, Timer};
use embedded_io_async::{Read, Write};
use rstart_core::HalError;

pub const OK: &[u8] = b"\r\nOK\r\n";

/// Fixed-size stack string buffer for zero-heap AT command formatting.
pub struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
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

/// How long the modem driver waits for what.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ModemTimingConfig {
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
    /// The waits of a `SIM7080G`. The `SIM7670G` driver takes them too, and has its own for the
    /// commands that need longer.
    pub const fn default_config() -> Self {
        Self {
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

/// How a modem reaches the relay.
#[derive(Copy, Clone, Debug)]
pub struct ModemConfig<'a> {
    /// Cellular APN (e.g. `"internet"`).
    pub apn: &'a str,
    /// Relay UDP host (domain name or IPv4 address).
    pub relay_host: &'a str,
    /// Relay UDP port.
    pub relay_port: u16,
    /// How long the driver waits for what.
    pub timing: ModemTimingConfig,
}

/// How long a SIM that is not yet `READY` gets before a connection attempt gives up (ms).
const SIM_READY_WAIT_MS: u64 = 20_000;

/// The same when the modem says that no SIM is inserted (ms).
const SIM_ABSENT_WAIT_MS: u64 = 5_000;

/// "SIM not inserted" (3GPP TS 27.007, 9.2.1), with numeric errors on (`AT+CMEE=1`).
const CME_SIM_NOT_INSERTED: &[u8] = b"+CME ERROR: 10\r\n";

/// Wait after an unanswered `AT` probe (ms). A UART error ends a probe at once; without the
/// wait a burst of them would use up every attempt.
const PROBE_GAP_MS: u64 = 200;

/// What [`AtPort::wait_sim_ready`] found.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SimState {
    Ready,
    /// The modem says that no SIM is inserted.
    Absent,
    /// There may be a SIM, but it did not get ready in time.
    NotReady,
}

/// The UART of a modem, with the last reply.
pub struct AtPort<'a, U> {
    uart: U,
    pub cfg: ModemConfig<'a>,
    pub rx_buf: [u8; 1024],
}

impl<'a, U: Read + Write> AtPort<'a, U> {
    pub const fn new(uart: U, cfg: ModemConfig<'a>) -> Self {
        Self {
            uart,
            cfg,
            rx_buf: [0u8; 1024],
        }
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
    pub async fn write_cmd(&mut self, cmd: &[u8]) -> Result<(), HalError> {
        self.drain_input().await;
        self.uart
            .write_all(cmd)
            .await
            .map_err(|_| HalError::ModemError)?;
        self.write_raw(b"\r\n").await
    }

    /// Writes `data` as it is.
    pub async fn write_raw(&mut self, data: &[u8]) -> Result<(), HalError> {
        self.uart
            .write_all(data)
            .await
            .map_err(|_| HalError::ModemError)?;
        self.uart.flush().await.map_err(|_| HalError::ModemError)
    }

    /// Reads one byte. `None` when none comes within `wait_ms`.
    pub async fn read_byte_within(&mut self, wait_ms: u64) -> Result<Option<u8>, HalError> {
        let mut byte = [0u8; 1];
        let wait = Duration::from_millis(wait_ms);
        match embassy_time::with_timeout(wait, self.uart.read(&mut byte)).await {
            Ok(Ok(1)) => Ok(Some(byte[0])),
            Ok(Err(_)) => Err(HalError::ModemError),
            Ok(Ok(_)) | Err(_) => Ok(None),
        }
    }

    /// Reads one byte, or gives up once `deadline` has passed.
    pub async fn read_byte(&mut self, deadline: Instant) -> Result<u8, HalError> {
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
    pub async fn read_until(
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
    pub async fn send_at(&mut self, cmd: &[u8], timeout_ms: u64) -> Result<usize, HalError> {
        self.write_cmd(cmd).await?;
        self.read_until(&[OK], timeout_ms).await.map(|(n, _)| n)
    }

    /// Waits for an unsolicited line starting with `prefix`. On success `self.rx_buf[..n]`
    /// holds the rest of that line (without `\r\n`).
    pub async fn wait_line(&mut self, prefix: &[u8], timeout_ms: u64) -> Result<usize, HalError> {
        self.read_until(&[prefix], timeout_ms).await?;
        let (n, _) = self.read_until(&[b"\r\n"], timeout_ms).await?;
        Ok(n - 2)
    }

    /// Reads the reply of a command that ends with `OK` and also reports its result in a line
    /// starting with `prefix`, whichever comes first. On success `self.rx_buf[..n]` holds the
    /// rest of that line (without `\r\n`).
    pub async fn read_result(&mut self, prefix: &[u8], timeout_ms: u64) -> Result<usize, HalError> {
        let (n, _) = self.read_until(&[OK], timeout_ms).await?;
        let Some(pos) = find_subslice(&self.rx_buf[..n], prefix) else {
            return self.wait_line(prefix, timeout_ms).await;
        };
        let start = pos + prefix.len();
        let rest = &self.rx_buf[start..n];
        let len = rest.iter().position(|&b| b == b'\r').unwrap_or(rest.len());
        self.rx_buf.copy_within(start..start + len, 0);
        Ok(len)
    }

    /// Reads the `len` bytes of a datagram into `buf`, whatever is in them, and then the `OK`
    /// behind them. Returns the length in `buf`; what does not fit is dropped.
    pub async fn read_datagram(
        &mut self,
        len: usize,
        buf: &mut [u8],
        deadline: Instant,
    ) -> Result<usize, HalError> {
        for i in 0..len {
            let byte = self.read_byte(deadline).await?;
            if let Some(to) = buf.get_mut(i) {
                *to = byte;
            }
        }

        // The datagram is in: a missing end neither loses it nor keeps the main loop waiting.
        let mut tail_len = 0usize;
        while Instant::now() < deadline && tail_len < 32 {
            let wait_ms = self.cfg.timing.uart_read_slice_ms / 2;
            let Ok(Some(byte)) = self.read_byte_within(wait_ms).await else {
                break;
            };
            self.rx_buf[tail_len] = byte;
            tail_len += 1;
            if contains_bytes(&self.rx_buf[..tail_len], b"OK\r\n") {
                break;
            }
        }
        Ok(len.min(buf.len()))
    }

    /// Waits up to [`SIM_READY_WAIT_MS`] for `AT+CPIN?` to report `READY` (right after
    /// power-on the SIM can answer "busy" for a moment), or [`SIM_ABSENT_WAIT_MS`] when the
    /// modem reports no SIM inserted. Without a ready SIM there is no attach, so the 60 s
    /// attach wait is skipped.
    pub async fn wait_sim_ready(&mut self) -> Result<SimState, HalError> {
        let short_ms = self.cfg.timing.at_short_timeout_ms;
        let started = Instant::now();
        loop {
            self.write_cmd(b"AT+CPIN?").await?;
            let absent = match self.read_until(&[OK, CME_SIM_NOT_INSERTED], short_ms).await {
                Ok((n, 0)) if contains_bytes(&self.rx_buf[..n], b"+CPIN: READY") => {
                    return Ok(SimState::Ready)
                }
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
                return Ok(if absent {
                    SimState::Absent
                } else {
                    SimState::NotReady
                });
            }
            Timer::after(Duration::from_millis(1_000)).await;
        }
    }

    /// Polls `AT+CGATT?` until the modem reports packet-service attach.
    pub async fn wait_attached(&mut self) -> Result<(), HalError> {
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

    /// Probes with `AT` up to `attempts` times; `true` as soon as the modem answers.
    pub async fn answers(&mut self, attempts: u8) -> bool {
        for _ in 0..attempts {
            let short_ms = self.cfg.timing.at_short_timeout_ms;
            if self.send_at(b"AT", short_ms).await.is_ok() {
                return true;
            }
            Timer::after(Duration::from_millis(PROBE_GAP_MS)).await;
        }
        false
    }
}

/// Prints which step of getting on the air failed: a wrong APN must not look like no coverage.
pub fn failed(step: &'static str) -> impl FnOnce(&HalError) {
    move |e| esp_println::println!("modem: {step} failed ({e:?})")
}

/// The accuracy of a position (m) that goes with a tenfold HDOP: about 5 m for each 1.0.
pub fn accuracy_m(hdop_x10: u32) -> u16 {
    (hdop_x10.saturating_mul(5) / 10).clamp(1, u32::from(u16::MAX)) as u16
}

/// Parses a decimal number, and keeps `frac_digits` digits after the point.
pub fn parse_fixed_u32(s: &str, frac_digits: u32) -> Option<u32> {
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

pub fn parse_u32(s: &str) -> Option<u32> {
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

/// `true` when `resp` ends with a complete error reply: `ERROR`, `+CME ERROR: <n>` or
/// `+CMS ERROR: <n>`.
pub fn is_error_reply(resp: &[u8]) -> bool {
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

pub fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle).is_some()
}

pub fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
