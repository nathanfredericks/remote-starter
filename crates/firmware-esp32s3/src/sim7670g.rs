//! Zero-heap async AT/UDP/GNSS driver for the `SIM7670G` modem, an LTE Cat 1 module with a
//! satellite receiver of its own. Written from SIMCom's AT manual for the SIM767XX series and
//! from user reports.
//!
//! # Supply
//! The modem has no power key to press: it starts when its supply comes on. Taking the supply from
//! a running module may damage its flash, so `AT+CPOF` always comes first. After that the supply
//! stays off for [`OFF_MS`], because a module whose supply has not fallen far enough may not start.
//!
//! # Commands
//! - The APN is stored in the modem and used at the attach. Users report firmware that puts another
//!   one in its place while the SIM card starts, so the driver looks at it after that. It is written
//!   only when it differs, with the radio off but the SIM card on (`AT+CFUN=4`): after `AT+CFUN=0`
//!   the card would start again.
//! - Data: `AT+CIPRXGET=1`, `AT+NETOPEN`, `AT+CDNSGIP`, `AT+CIPOPEN`. A result line can come before
//!   or after the `OK`.
//! - Received data stays in the modem until `AT+CIPRXGET=2,0,<max>` asks for it, so no datagram
//!   ever lands in the reply to another command.
//! - The modem never sleeps: its UART would be dead, and nothing could wake the ESP32.
//! - The first bytes that reach a sleeping ESP32 are lost. If they were a notice of data, the data
//!   is still there. If they said that the connection is gone, only a question tells, so the first
//!   read after a sleep begins with one.
//! - LTE stays up during a search for satellites.
//!
//! # GNSS antenna
//! The antenna has an amplifier of its own. A pin feeds it, and only during a search. The pin also
//! reads its own level: a shorted cable pulls it down, and then it goes off at once.
//!
//! # One datagram or two
//! The manual does not say whether a read ends where a datagram ends. Its reply holds the bytes
//! read and the bytes left, and no length of a datagram. The driver tells two joined datagrams from
//! one by the number of `+CIPRXGET: 1,0` notices before a read that empties the buffer. It logs
//! that and hands the bytes up, because the handshake reply counts even with something behind it.
//! Whether each datagram has a notice of its own is not documented either: `modem dns` on the bench
//! console shows both.

use core::fmt::Write as _;
use core::net::Ipv4Addr;

use embassy_time::{with_timeout, Duration, Instant, Timer};
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_io_async::{Read, Write};
use rstart_core::{utc_from_cgnsinf, CellularModem, GnssFix, HalError};

use crate::at::{
    accuracy_m, contains_bytes, failed, is_error_reply, parse_fixed_u32, parse_u32, AtPort,
    ModemConfig, SimState, StackBuf,
};

#[cfg(any(test, feature = "bench"))]
#[path = "sim7670g_bench.rs"]
mod bench;

/// Largest payload for one datagram. The modem takes 1500 bytes, and SIMCom advises 1400.
pub const MAX_UDP_PAYLOAD: usize = 1_400;

/// The most that one `AT+CIPRXGET=2` gives.
const READ_MAX: usize = 1_500;

/// How long the supply stays off before it comes back (ms). The module needs its supply below
/// 100 mV for 1 s, and the board's capacitors empty slowly. Estimated: bench check.
const OFF_MS: u64 = 20_000;

/// `AT` probes, 2.2 s each, before a modem counts as hung. One user's took 2.1 s to start.
const PROBE_ATTEMPTS: u8 = 7;

/// From `AT+CPOF` until the supply may go (ms). One user's modem was silent after 3.5 s.
const SHUTDOWN_MS: u64 = 5_000;

/// Longest answer to `AT+CFUN` (ms).
const RADIO_MS: u64 = 25_000;

/// Longest answer to `AT+CGNSSPWR` (ms).
const GNSS_POWER_MS: u64 = 10_000;

/// The whole of a connection attempt ends after this (ms). A finished trip waits 300 s for its
/// place, and the search for that starts only after the attempt.
const CONNECT_MAX_MS: u64 = 150_000;

/// Shortest search while the relay waits (ms). A cold start took one user 20 to 31 s.
const GNSS_SESSION_WINDOW_MS: u32 = 60_000;

/// Shortest search without a session, which it could hold up (ms).
const GNSS_WINDOW_MS: u32 = 90_000;

/// From switching the antenna on until its supply must be up (ms).
const ANTENNA_UP_MS: u64 = 1;

/// The UDP port on the modem's side. The manual wants one named.
const LOCAL_PORT: u16 = 50_000;

/// Says that data has come.
const NOTICE: &[u8] = b"+CIPRXGET: 1,0\r\n";

/// Say that the data connection or the socket is gone. A read alone does not tell: in SIMCom's
/// example, one from a socket that is not open ends in "No data" as well.
const LOST: [&[u8]; 2] = [b"+CIPEVENT: NETWORK CLOSED", b"+IPCLOSE: 0,"];

/// The line of `AT+CIPOPEN?` for the socket while it is closed. It goes on after the number for an
/// open one.
const SOCKET_CLOSED: &[u8] = b"+CIPOPEN: 0\r\n";

#[derive(Copy, Clone)]
enum Power {
    /// The supply is off, since then at the latest.
    Off(Instant),
    On,
    /// A power-off has begun, and the supply is still on.
    Stopping,
}

/// Zero-heap async `SIM7670G` driver implementing [`rstart_core::CellularModem`].
pub struct Sim7670g<'a, U, S, A> {
    at: AtPort<'a, U>,
    /// `None`: this modem stays off.
    supply: Option<S>,
    /// Feeds the GNSS antenna while it is high.
    antenna: Option<A>,
    power: Power,
    /// The relay's address while the socket is open.
    relay: Option<Ipv4Addr>,
    /// The ESP32 has slept since the driver last knew that the connection is there.
    has_slept: bool,
    /// The last `power_on` ended because no SIM is inserted.
    no_sim: bool,
    /// `true` when the last `AT+CEDRXS=0` (eDRX off) at power-on returned an error.
    edrx_disable_failed: bool,
}

impl<'a, U: Read + Write, S: OutputPin, A: OutputPin + InputPin> Sim7670g<'a, U, S, A> {
    /// Creates the driver. `supply` switches the modem's supply on when it is high, and must
    /// already be low. Without it, for a board that is not the expected one, the modem counts as
    /// off for good and every use of it fails at once. `antenna` must be low too.
    pub fn new(uart: U, supply: Option<S>, antenna: Option<A>, cfg: ModemConfig<'a>) -> Self {
        Self {
            at: AtPort::new(uart, cfg),
            supply,
            antenna,
            // A restart of the ESP32 has just cut the supply.
            power: Power::Off(Instant::now()),
            relay: None,
            has_slept: false,
            no_sim: false,
            edrx_disable_failed: false,
        }
    }

    /// `true` when the last eDRX-off command at power-on was refused (bench `sense` output).
    #[cfg(feature = "bench")]
    pub fn edrx_disable_failed(&self) -> bool {
        self.edrx_disable_failed
    }

    /// Everything before the network: supply, echo off, error format, GNSS off and eDRX off.
    async fn start(&mut self) -> Result<(), HalError> {
        let t = self.at.cfg.timing;
        if let Power::Stopping = self.power {
            self.power_off().await?;
        }
        let supply = self.supply.as_mut().ok_or(HalError::Unsupported)?;
        #[cfg(feature = "bench")]
        let was_off = matches!(self.power, Power::Off(_));
        if let Power::Off(since) = self.power {
            Timer::at(since + Duration::from_millis(OFF_MS)).await;
            supply.set_high().map_err(|_| HalError::IoError)?;
            self.power = Power::On;
        }
        if !self.at.answers(PROBE_ATTEMPTS).await {
            // Only a cut supply ends a hang: the next attempt gets a cold modem.
            self.power_off().await?;
            return Err(HalError::Timeout);
        }

        self.at.send_at(b"ATE0", t.at_short_timeout_ms).await?;
        self.at.send_at(b"AT+CMEE=1", t.at_short_timeout_ms).await?;
        #[cfg(feature = "bench")]
        if was_off {
            let answer = self.at.send_at(b"AT+CGDCONT?", t.at_medium_timeout_ms);
            let answer = answer.await.map(|n| &self.at.rx_buf[..n]);
            bench::print_apn("after the start", answer);
        }
        self.gnss_off().await;
        // eDRX off: a long paging cycle could outlast the relay's 15 s challenge TTL. A refusal is
        // not fatal; it is kept for the bench `sense` output.
        self.edrx_disable_failed = self
            .at
            .send_at(b"AT+CEDRXS=0", t.at_medium_timeout_ms)
            .await
            .is_err();
        Ok(())
    }

    /// From a started modem to an open socket, however often it is called.
    async fn open_data(&mut self) -> Result<(), HalError> {
        // The SIM card may need this. An attempt that ended in `set_apn` leaves the radio off.
        let _ = self
            .switch_radio_on()
            .await
            .inspect_err(failed("switching the radio on (AT+CFUN)"));
        let sim = self.at.wait_sim_ready().await?;
        if sim != SimState::Ready {
            self.no_sim = sim == SimState::Absent;
            return Err(HalError::ModemError);
        }
        let _ = self
            .set_apn()
            .await
            .inspect_err(failed("setting the APN (AT+CGDCONT)"));
        if let Err(e) = self.at.wait_attached().await {
            failed("network attach (AT+CGATT?)")(&e);
            self.print_registration().await;
            return Err(e);
        }

        self.close_data().await;
        let t = self.at.cfg.timing;
        // The modem gives up before the driver does.
        let limits = b"AT+CIPTIMEOUT=8000,8000,5000";
        let _ = self.at.send_at(limits, t.at_medium_timeout_ms).await;
        self.at
            .send_at(b"AT+CIPRXGET=1", t.at_medium_timeout_ms)
            .await
            .inspect_err(failed("receiving on request (AT+CIPRXGET)"))?;
        self.open_network()
            .await
            .inspect_err(failed("data connection (AT+NETOPEN)"))?;
        let relay = self
            .find_relay()
            .await
            .inspect_err(failed("address of the relay (AT+CDNSGIP)"))?;
        self.open_socket()
            .await
            .inspect_err(failed("UDP socket (AT+CIPOPEN)"))?;
        self.relay = Some(relay);
        Ok(())
    }

    /// Stores the APN if the modem has another one, with the radio off so that the attach uses it.
    async fn set_apn(&mut self) -> Result<(), HalError> {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        let apn = self.at.cfg.apn;
        let mut wanted: StackBuf<96> = StackBuf::new();
        let _ = write!(wanted, "+CGDCONT: 1,\"IP\",\"{apn}\"");
        let wanted = wanted.as_bytes();

        let answer = self.at.send_at(b"AT+CGDCONT?", med_ms).await;
        #[cfg(feature = "bench")]
        bench::print_apn("with the SIM ready", answer.map(|n| &self.at.rx_buf[..n]));
        let n = answer?;
        let is_stored = self.at.rx_buf[..n].split(|&b| b == b'\n').any(|line| {
            line.get(..wanted.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(wanted))
        });
        if !is_stored {
            self.at.send_at(b"AT+CFUN=4", RADIO_MS).await?;
            let mut cmd: StackBuf<96> = StackBuf::new();
            let _ = write!(cmd, "AT+CGDCONT=1,\"IP\",\"{apn}\"");
            let written = self.at.send_at(cmd.as_bytes(), med_ms).await;
            #[cfg(feature = "bench")]
            if written.is_ok() {
                esp_println::println!("modem: APN written by the driver: \"{apn}\"");
            }
            self.switch_radio_on().await?;
            written?;
        }
        Ok(())
    }

    /// Switches the radio and the SIM card on, unless they are.
    async fn switch_radio_on(&mut self) -> Result<(), HalError> {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        let n = self.at.send_at(b"AT+CFUN?", med_ms).await?;
        if !contains_bytes(&self.at.rx_buf[..n], b"+CFUN: 1") {
            self.at.send_at(b"AT+CFUN=1", RADIO_MS).await?;
        }
        Ok(())
    }

    /// Prints why there is no attach: status 2 is searching, and 3 is refused by the network.
    async fn print_registration(&mut self) {
        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        if self.at.write_cmd(b"AT+CEREG?").await.is_ok() {
            if let Ok(n) = self.at.read_result(b"+CEREG: 0,", short_ms).await {
                let status = core::str::from_utf8(&self.at.rx_buf[..n]).unwrap_or("?");
                esp_println::println!("modem: registration status {status}");
            }
        }
    }

    /// `true` when `AT+NETOPEN?` reports the data connection open.
    async fn network_is_open(&mut self) -> bool {
        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        match self.at.send_at(b"AT+NETOPEN?", short_ms).await {
            Ok(n) => contains_bytes(&self.at.rx_buf[..n], b"+NETOPEN: 1"),
            Err(_) => false,
        }
    }

    async fn open_network(&mut self) -> Result<(), HalError> {
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;
        self.at.write_cmd(b"AT+NETOPEN").await?;
        let result = self.at.read_result(b"+NETOPEN: ", open_ms).await;
        // An error can also mean that it was already open.
        if result.is_ok_and(|n| self.at.rx_buf[..n] == *b"0") || self.network_is_open().await {
            Ok(())
        } else {
            Err(HalError::ModemError)
        }
    }

    /// The relay's address. Asked for once per socket, and not again for every datagram.
    async fn find_relay(&mut self) -> Result<Ipv4Addr, HalError> {
        let host = self.at.cfg.relay_host;
        if let Ok(address) = host.parse() {
            return Ok(address);
        }
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;
        let mut cmd: StackBuf<128> = StackBuf::new();
        let _ = write!(cmd, "AT+CDNSGIP=\"{host}\"");
        self.at.write_cmd(cmd.as_bytes()).await?;
        let n = self.at.read_result(b"+CDNSGIP: 1,", open_ms).await?;
        parse_address(&self.at.rx_buf[..n]).ok_or(HalError::ModemError)
    }

    async fn open_socket(&mut self) -> Result<(), HalError> {
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;
        let mut cmd: StackBuf<48> = StackBuf::new();
        let _ = write!(cmd, "AT+CIPOPEN=0,\"UDP\",,,{LOCAL_PORT}");
        self.at.write_cmd(cmd.as_bytes()).await?;
        let n = self.at.read_result(b"+CIPOPEN: 0,", open_ms).await?;
        if self.at.rx_buf[..n] != *b"0" {
            return Err(HalError::ModemError);
        }
        Ok(())
    }

    /// Ends the data connection and its socket. An error means that there was none.
    async fn close_data(&mut self) {
        self.relay = None;
        let open_ms = self.at.cfg.timing.at_net_open_timeout_ms;
        if self.at.write_cmd(b"AT+NETCLOSE").await.is_ok() {
            let _ = self.at.read_result(b"+NETCLOSE: ", open_ms).await;
        }
    }

    /// Sends one datagram through the open socket.
    async fn send_datagram(&mut self, relay: Ipv4Addr, data: &[u8]) -> Result<(), HalError> {
        let t = self.at.cfg.timing;
        let (len, port) = (data.len(), self.at.cfg.relay_port);
        let mut cmd: StackBuf<64> = StackBuf::new();
        let _ = write!(cmd, "AT+CIPSEND=0,{len},\"{relay}\",{port}");
        self.at.write_cmd(cmd.as_bytes()).await?;
        self.at
            .read_until(&[b">"], t.send_prompt_timeout_ms)
            .await?;
        // Exactly the promised bytes: one more would be the start of the next command.
        self.at.write_raw(data).await?;

        // `<promised>,<sent>`. The socket cannot be used any more when they differ.
        let n = self
            .at
            .read_result(b"+CIPSEND: 0,", t.send_prompt_timeout_ms)
            .await?;
        let sent = self.at.rx_buf[..n].rsplit(|&b| b == b',').next();
        let sent = sent.and_then(|s| parse_u32(core::str::from_utf8(s).ok()?));
        if sent.is_none_or(|sent| sent as usize != len) {
            return Err(HalError::ModemError);
        }
        Ok(())
    }

    /// Asks whether the data connection and the socket are still open.
    async fn is_connected(&mut self) -> Result<bool, HalError> {
        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        let questions = [
            (&b"AT+NETOPEN?"[..], &b"+NETOPEN: 0"[..]),
            (b"AT+CIPOPEN?", SOCKET_CLOSED),
        ];
        for (question, closed) in questions {
            let n = self.at.send_at(question, short_ms).await?;
            if contains_bytes(&self.at.rx_buf[..n], closed) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Takes what waits on the UART and counts the [`NOTICE`]s in it. An error when the modem said
    /// that the connection is [`LOST`].
    async fn take_notices(&mut self) -> Result<usize, HalError> {
        let quiet_ms = self.at.cfg.timing.drain_quiet_ms;
        let mut len = 0;
        while len < self.at.rx_buf.len() {
            let Ok(Some(byte)) = self.at.read_byte_within(quiet_ms).await else {
                break;
            };
            self.at.rx_buf[len] = byte;
            len += 1;
        }
        let waiting = &self.at.rx_buf[..len];
        if LOST.iter().any(|lost| contains_bytes(waiting, lost)) {
            self.relay = None;
            return Err(HalError::ModemError);
        }
        let notices = waiting.windows(NOTICE.len()).filter(|w| *w == NOTICE);
        Ok(notices.count())
    }

    /// Reads the reply to `AT+CIPRXGET=2` up to the data: how many bytes follow, and how many the
    /// modem still holds. `None` when it has none.
    async fn read_data_header(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<(usize, usize)>, HalError> {
        let mut len = 0usize;
        while len < self.at.rx_buf.len() {
            self.at.rx_buf[len] = self.at.read_byte(deadline).await?;
            len += 1;
            let reply = &self.at.rx_buf[..len];
            let Some(lines) = reply.strip_suffix(b"\r\n") else {
                continue;
            };
            let line = lines.rsplit(|&b| b == b'\n').next().unwrap_or(lines);
            if let Some(numbers) = line.strip_prefix(b"+CIPRXGET: 2,0,") {
                return parse_lengths(numbers).map(Some).ok_or(HalError::ModemError);
            }
            if line == b"OK" {
                return Ok(None);
            }
            if is_error_reply(reply) {
                // An empty buffer ends in an error as well. Any other one counts only when the
                // data connection is really gone.
                if contains_bytes(reply, b"No data") || self.network_is_open().await {
                    return Ok(None);
                }
                self.relay = None;
                return Err(HalError::ModemError);
            }
        }
        Err(HalError::ModemError)
    }

    /// The search of [`CellularModem::acquire_gnss_fix`]; the modem must be on. There is no fix
    /// with a shorted antenna.
    async fn search(&mut self, window_ms: u32) -> Result<Option<GnssFix>, HalError> {
        if let Some(antenna) = self.antenna.as_mut() {
            let _ = antenna.set_high();
            Timer::after(Duration::from_millis(ANTENNA_UP_MS)).await;
        }
        if self.antenna_is_shorted() {
            return Ok(None);
        }
        let result = match self.at.send_at(b"AT+CGNSSPWR=1", GNSS_POWER_MS).await {
            Ok(_) => Ok(self.poll_fix(window_ms).await),
            Err(e) => Err(e),
        };
        // Also after an error: GNSS may be on although the reply was lost.
        self.gnss_off().await;
        result
    }

    /// Asks for a position until there is one or `window_ms` has passed.
    async fn poll_fix(&mut self, window_ms: u32) -> Option<GnssFix> {
        let interval = Duration::from_millis(self.at.cfg.timing.gnss_poll_interval_ms);
        let deadline = Instant::now() + Duration::from_millis(u64::from(window_ms));
        while Instant::now() < deadline && !self.antenna_is_shorted() {
            if let Some(acc_m) = self.ask(b"AT+CGNSSINFO", parse_accuracy).await {
                if let Some(fix) = self.ask(b"AT+CGPSINFO", |r| parse_position(r, acc_m)).await {
                    return Some(fix);
                }
            }
            Timer::after(interval).await;
        }
        None
    }

    /// Whether the antenna's supply stays low while it is on. Then it is switched off.
    fn antenna_is_shorted(&mut self) -> bool {
        let Some(antenna) = self.antenna.as_mut() else {
            return false;
        };
        let is_shorted = antenna.is_low().unwrap_or(false);
        if is_shorted {
            let _ = antenna.set_low();
            esp_println::println!("gnss: antenna cable shorted");
        }
        is_shorted
    }

    /// Sends `cmd` and gives what `parse` finds in its reply.
    async fn ask<T>(&mut self, cmd: &[u8], parse: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        let n = self.at.send_at(cmd, med_ms).await.ok()?;
        parse(core::str::from_utf8(&self.at.rx_buf[..n]).ok()?)
    }

    /// Switches the receiver off, trying twice, and then its antenna: they would take current from
    /// the parked car.
    async fn gnss_off(&mut self) {
        let off = b"AT+CGNSSPWR=0";
        if self.at.send_at(off, GNSS_POWER_MS).await.is_err() {
            let _ = self.at.send_at(off, GNSS_POWER_MS).await;
        }
        if let Some(antenna) = self.antenna.as_mut() {
            let _ = antenna.set_low();
        }
    }
}

/// Runs a connection attempt for [`CONNECT_MAX_MS`] at most.
async fn limited(
    attempt: impl core::future::Future<Output = Result<(), HalError>>,
) -> Result<(), HalError> {
    with_timeout(Duration::from_millis(CONNECT_MAX_MS), attempt)
        .await
        .unwrap_or(Err(HalError::Timeout))
}

impl<U: Read + Write, S: OutputPin, A: OutputPin + InputPin> CellularModem
    for Sim7670g<'_, U, S, A>
{
    async fn power_on(&mut self) -> Result<(), HalError> {
        self.no_sim = false;
        limited(async {
            self.start().await.inspect_err(failed("start-up"))?;
            self.open_data().await
        })
        .await
    }

    /// Has the modem shut down, and then cuts its supply. One that confirms neither of two
    /// requests has hung. If this is dropped half way, the next use of the modem finishes it.
    async fn power_off(&mut self) -> Result<(), HalError> {
        let Some(supply) = self.supply.as_mut() else {
            return Ok(());
        };
        if let Power::Off(_) = self.power {
            return Ok(());
        }
        self.power = Power::Stopping;
        self.relay = None;
        let td_ms = self.at.cfg.timing.at_teardown_timeout_ms;
        if self.at.send_at(b"AT+CPOF", td_ms).await.is_err() {
            let _ = self.at.send_at(b"AT+CPOF", td_ms).await;
        }
        Timer::after(Duration::from_millis(SHUTDOWN_MS)).await;
        supply.set_low().map_err(|_| HalError::IoError)?;
        self.power = Power::Off(Instant::now());
        Ok(())
    }

    /// The same as `power_off`, which leaves no supply on.
    async fn cut_supply(&mut self) -> Result<(), HalError> {
        self.power_off().await
    }

    /// A restart of the ESP32 cuts the supply.
    async fn before_restart(&mut self) {
        let _ = self.power_off().await;
    }

    fn no_sim(&self) -> bool {
        self.no_sim
    }

    async fn release_cellular_data(&mut self) {
        if let Power::On = self.power {
            self.close_data().await;
        }
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        let Power::On = self.power else {
            return Err(HalError::ModemError);
        };
        if data.is_empty() || data.len() > MAX_UDP_PAYLOAD {
            return Err(HalError::Unsupported);
        }
        if self.relay.is_none() {
            limited(self.open_data()).await?;
        }
        let relay = self.relay.ok_or(HalError::ModemError)?;
        let result = self.send_datagram(relay, data).await;
        if result == Err(HalError::ModemError) {
            self.relay = None;
        }
        result
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        if self.relay.is_none() {
            return Err(HalError::ModemError);
        }
        // Before the read, so that a notice of data among the answers does no harm. Without an answer
        // the next read asks again.
        if self.has_slept {
            if let Ok(is_connected) = self.is_connected().await {
                self.has_slept = false;
                if !is_connected {
                    esp_println::println!("modem: connection lost while the ESP32 slept");
                    self.relay = None;
                    return Err(HalError::ModemError);
                }
            }
        }
        let notices = self.take_notices().await?;
        // Always the most there can be: a shorter read would cut a datagram in two.
        let mut cmd: StackBuf<32> = StackBuf::new();
        let _ = write!(cmd, "AT+CIPRXGET=2,0,{READ_MAX}");
        self.at.write_cmd(cmd.as_bytes()).await?;

        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        let deadline = Instant::now() + Duration::from_millis(short_ms);
        let Some((len, left)) = self.read_data_header(deadline).await? else {
            return Ok(0);
        };
        // With something left after a shorter read, the modem keeps the datagrams apart.
        if len == READ_MAX || (notices > 1 && left == 0) {
            esp_println::println!(
                "modem: datagrams arrived joined ({len} bytes, {notices} notices)"
            );
        }
        self.at.read_datagram(len, buf, deadline).await
    }

    fn note_wake(&mut self) {
        self.has_slept = true;
    }

    async fn acquire_gnss_fix(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        if let Power::On = self.power {
            let shortest_ms = if self.relay.is_some() {
                GNSS_SESSION_WINDOW_MS
            } else {
                GNSS_WINDOW_MS
            };
            return self.search(timeout_ms.max(shortest_ms)).await;
        }
        // The modem rests: switch it on for this fix only, without the network.
        let result = match self.start().await {
            Ok(()) => self.search(timeout_ms.max(GNSS_WINDOW_MS)).await,
            Err(e) => Err(e),
        };
        let _ = self.power_off().await;
        result
    }
}

/// Parses `"<host>","<address>"` of `+CDNSGIP: 1,"<host>","<address>"`.
fn parse_address(names: &[u8]) -> Option<Ipv4Addr> {
    let names = core::str::from_utf8(names).ok()?;
    names
        .trim_end()
        .strip_suffix('"')?
        .rsplit('"')
        .next()?
        .parse()
        .ok()
}

/// Parses `<read>,<left>` of `+CIPRXGET: 2,0,<read>,<left>`.
fn parse_lengths(numbers: &[u8]) -> Option<(usize, usize)> {
    let (read, left) = core::str::from_utf8(numbers).ok()?.split_once(',')?;
    let (read, left) = (parse_u32(read)? as usize, parse_u32(left)? as usize);
    (read <= READ_MAX).then_some((read, left))
}

/// The accuracy (m) of the fix in a `+CGNSSINFO` reply, if there is one.
///
/// The fields are mode (2 or 3 for a fix), four counts of satellites, latitude, N/S, longitude,
/// E/W, date, time, altitude, speed, course, PDOP, HDOP, VDOP and satellites used. The coordinates
/// here are never used: one user's firmware drops a zero right behind their decimal point.
fn parse_accuracy(reply: &str) -> Option<u16> {
    let mut fields = fields_of(reply, "+CGNSSINFO:")?;
    if !matches!(fields.next()?.trim(), "2" | "3") {
        return None;
    }
    // One user's receiver reported a fix without a date and without satellites.
    if fields.nth(8)?.is_empty() {
        return None;
    }
    parse_fixed_u32(fields.nth(5)?, 1).map(accuracy_m)
}

/// Parses `+CGPSINFO: <ddmm.mmmmmm>,<N/S>,<dddmm.mmmmmm>,<E/W>,<ddmmyy>,<hhmmss.ss>,...`.
fn parse_position(reply: &str, acc_m: u16) -> Option<GnssFix> {
    let mut fields = fields_of(reply, "+CGPSINFO:")?;
    let lat_e7 = parse_angle_e7(fields.next()?, fields.next()?, ("N", "S"), 90)?;
    let lon_e7 = parse_angle_e7(fields.next()?, fields.next()?, ("E", "W"), 180)?;
    let (date, time) = (fields.next()?, fields.next()?);
    if date.is_empty() {
        return None;
    }
    Some(GnssFix {
        lat_e7,
        lon_e7,
        acc_m,
        utc_unix_s: parse_utc(date, time),
    })
}

/// The fields of the line that starts with `prefix`.
fn fields_of<'r>(reply: &'r str, prefix: &str) -> Option<core::str::Split<'r, char>> {
    let mut lines = reply.lines();
    let fields = lines.find_map(|line| line.strip_prefix(prefix))?;
    Some(fields.trim().split(','))
}

/// Parses degrees and minutes (`dddmm.mmmmmm`) into `1e-7` degrees without floats. `sides` are the
/// letters of the positive and the negative side.
fn parse_angle_e7(angle: &str, side: &str, sides: (&str, &str), max_deg: i32) -> Option<i32> {
    let minutes_at = angle.find('.')?.checked_sub(2)?;
    let (degrees, minutes) = angle.split_at_checked(minutes_at)?;
    let degrees = i32::try_from(parse_u32(degrees)?).ok()?;
    let minutes_e6 = i64::from(parse_fixed_u32(minutes, 6)?);
    if degrees >= max_deg || minutes_e6 >= 60_000_000 {
        return None;
    }
    let angle_e7 = degrees * 10_000_000 + ((minutes_e6 * 10 + 30) / 60) as i32;
    if side == sides.0 {
        Some(angle_e7)
    } else {
        (side == sides.1).then_some(-angle_e7)
    }
}

/// Parses a date `ddmmyy` and a time `hhmmss.ss` into Unix seconds.
fn parse_utc(date: &str, time: &str) -> Option<u32> {
    let (day, month, year) = (date.get(..2)?, date.get(2..4)?, date.get(4..)?);
    let mut utc: StackBuf<32> = StackBuf::new();
    write!(utc, "20{year}{month}{day}{time}").ok()?;
    utc_from_cgnsinf(core::str::from_utf8(utc.as_bytes()).ok()?)
}
