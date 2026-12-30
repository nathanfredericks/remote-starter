//! What a bench build adds to the `SIM7670G` driver: it prints the APN that the modem has stored, its
//! version and supply voltage, and whether it joins datagrams that arrive together. Compiled only with the
//! `bench` feature.

use core::fmt::Write as _;

use embassy_time::{Duration, Instant};
use embedded_hal::digital::{InputPin, OutputPin};
use embedded_io_async::{Read, Write};
use esp_println::println;
use rstart_core::HalError;

use super::{Power, Sim7670g, NOTICE, READ_MAX};
use crate::at::{contains_bytes, failed, StackBuf};

/// A public resolver. It answers each query with one datagram.
const RESOLVER: &str = "8.8.8.8";

/// The numbers of the two queries, which their replies repeat.
const IDS: [[u8; 2]; 2] = [*b"Q1", *b"Q2"];

/// Asks for the IPv4 address of `example.com`; the number of the query goes in front.
const QUESTION: &[u8] =
    b"\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01";

/// How long both replies may take (ms).
const REPLIES_MS: u64 = 4_000;

impl<U: Read + Write, S: OutputPin, A: OutputPin + InputPin> Sim7670g<'_, U, S, A> {
    /// Prints the version of the modem's firmware, and its supply voltage as it measures it.
    pub async fn print_version_and_supply(&mut self) -> Result<(), HalError> {
        let Power::On = self.power else {
            return Err(HalError::ModemError);
        };
        let short_ms = self.at.cfg.timing.at_short_timeout_ms;
        for (cmd, prefix, what) in [
            (&b"AT+CGMR"[..], &b"+CGMR: "[..], "firmware"),
            (b"AT+CBC", b"+CBC: ", "supply"),
        ] {
            self.at.write_cmd(cmd).await?;
            let n = self.at.read_result(prefix, short_ms).await?;
            let value =
                core::str::from_utf8(&self.at.rx_buf[..n]).map_err(|_| HalError::ModemError)?;
            println!("modem: {what} {value}");
        }
        Ok(())
    }

    /// Asks for the signal strength and leaves the answer: it ends a sleep of the processor.
    pub async fn ask_only(&mut self) -> Result<(), HalError> {
        let Power::On = self.power else {
            return Err(HalError::ModemError);
        };
        self.at.write_cmd(b"AT+CSQ").await
    }

    /// Sends two DNS queries, one right behind the other, through the socket of the relay, and prints
    /// how their replies arrive: once when they are read on request, as this driver does, and once
    /// when the modem pushes them. What the relay sends meanwhile is lost.
    pub async fn test_joining(&mut self) -> Result<(), HalError> {
        if self.relay.is_none() {
            return Err(HalError::ModemError);
        }
        let mut result = self.test_reading().await;
        if result.is_ok() {
            result = self.test_pushing().await;
        }
        // The next datagram opens the connection again, which also ends the pushing.
        self.relay = None;
        result
    }

    async fn test_reading(&mut self) -> Result<(), HalError> {
        let n = self.send_queries().await?;
        let notices = count(&self.at.rx_buf[..n], NOTICE);
        println!("dns, read on request: {notices} notices");

        let (mut found, mut joined) = ([false; 2], false);
        // One read more than there are replies, for a datagram of the relay.
        for _ in 0..=IDS.len() {
            let mut cmd: StackBuf<32> = StackBuf::new();
            let _ = write!(cmd, "AT+CIPRXGET=2,0,{READ_MAX}");
            self.at.write_cmd(cmd.as_bytes()).await?;
            let short_ms = self.at.cfg.timing.at_short_timeout_ms;
            let deadline = Instant::now() + Duration::from_millis(short_ms);
            let Some((len, left)) = self.read_data_header(deadline).await? else {
                break;
            };
            let mut data = [0; 512];
            let n = self.at.read_datagram(len, &mut data, deadline).await?;
            let here = replies_in(&data[..n]);
            println!("dns, read: {len} bytes, {left} left, replies {here:?}");
            joined |= here == [true; 2];
            found = [found[0] | here[0], found[1] | here[1]];
        }
        print_verdict("read on request", found, joined);
        Ok(())
    }

    async fn test_pushing(&mut self) -> Result<(), HalError> {
        let med_ms = self.at.cfg.timing.at_medium_timeout_ms;
        self.at
            .send_at(b"AT+CIPRXGET=0", med_ms)
            .await
            .inspect_err(failed("receiving at once (AT+CIPRXGET=0)"))?;
        let n = self.send_queries().await?;
        let arrived = &self.at.rx_buf[..n];
        let (found, headers) = (replies_in(arrived), count(arrived, b"+IPD"));
        println!("dns, pushed: {headers} headers, replies {found:?}");
        print_verdict("pushed", found, headers < 2);
        Ok(())
    }

    /// Sends both queries and gives the replies their time. `self.at.rx_buf[..n]` then holds all
    /// that the modem said, because a reply can come at any moment.
    async fn send_queries(&mut self) -> Result<usize, HalError> {
        self.take_notices().await?;
        let step_ms = self.at.cfg.timing.send_prompt_timeout_ms;
        let len = IDS[0].len() + QUESTION.len();
        let mut n = 0;
        for id in IDS {
            let mut cmd: StackBuf<64> = StackBuf::new();
            let _ = write!(cmd, "AT+CIPSEND=0,{len},\"{RESOLVER}\",53\r\n");
            self.at.write_raw(cmd.as_bytes()).await?;
            n = self.listen(n, Some(b">"), step_ms).await?;
            self.at.write_raw(&id).await?;
            self.at.write_raw(QUESTION).await?;
            n = self.listen(n, Some(b"+CIPSEND: 0,"), step_ms).await?;
        }
        self.listen(n, None, REPLIES_MS).await
    }

    /// Adds what the modem says to `self.at.rx_buf[..from]`, until the new part has `end` in it, or
    /// without one for `wait_ms`. Returns the new length.
    async fn listen(
        &mut self,
        from: usize,
        end: Option<&[u8]>,
        wait_ms: u64,
    ) -> Result<usize, HalError> {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut n = from;
        while n < self.at.rx_buf.len() {
            match self.at.read_byte(deadline).await {
                Ok(byte) => self.at.rx_buf[n] = byte,
                Err(HalError::Timeout) if end.is_none() => break,
                Err(e) => return Err(e),
            }
            n += 1;
            if end.is_some_and(|end| contains_bytes(&self.at.rx_buf[from..n], end)) {
                break;
            }
        }
        Ok(n)
    }
}

/// Prints entry 1 of the `answer` to `AT+CGDCONT?` as the modem wrote it.
pub fn print_apn(when: &str, answer: Result<&[u8], HalError>) {
    let entry = answer.map(|reply| {
        let mut lines = reply.split(|&b| b == b'\n').map(<[u8]>::trim_ascii);
        let line = lines.find(|line| line.starts_with(b"+CGDCONT: 1,"));
        line.map_or("no entry 1", |l| core::str::from_utf8(l).unwrap_or("?"))
    });
    match entry {
        Ok(entry) => println!("modem: APN {when}: {entry}"),
        Err(e) => println!("modem: APN {when}: no answer to AT+CGDCONT? ({e:?})"),
    }
}

/// Which of the two replies `data` holds: the number of the query, the mark of a reply and one
/// question.
fn replies_in(data: &[u8]) -> [bool; 2] {
    IDS.map(|id| {
        data.windows(6)
            .any(|w| w[..2] == id && w[2] & 0x80 != 0 && w[4..] == [0, 1])
    })
}

fn count(data: &[u8], part: &[u8]) -> usize {
    data.windows(part.len()).filter(|w| *w == part).count()
}

fn print_verdict(how: &str, found: [bool; 2], joined: bool) {
    let verdict = match (found, joined) {
        ([true, true], true) => "the replies arrive JOINED",
        ([true, true], false) => "the replies arrive apart",
        _ => "NO VERDICT, a reply is missing: try again",
    };
    println!("dns, {how}: {verdict}");
}
