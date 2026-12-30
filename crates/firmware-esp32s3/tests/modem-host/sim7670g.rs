//! The SIM7670G driver against a fake modem, in simulated time. The fake follows SIMCom's AT manual
//! and user reports, not a real module.
#![allow(dead_code)]

// The driver prints with `esp_println::println!`; here each line is kept.
extern crate self as esp_println;
#[macro_export]
macro_rules! keep_line {
    ($($arg:tt)*) => { $crate::LOG.with_borrow_mut(|log| log.push(format!($($arg)*))) };
}
pub use keep_line as println;
thread_local! {
    pub static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[path = "../../src/at.rs"]
mod at;
#[path = "../../src/sim7670g.rs"]
mod sim7670g;
mod support;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::MutexGuard;

use embassy_time::{with_timeout, Duration, Instant, MockDriver};
use embedded_hal::digital::{InputPin, OutputPin};
use rstart_core::{CellularModem, GnssFix, HalError};

use at::{ModemConfig, ModemTimingConfig};
use sim7670g::{Sim7670g, MAX_UDP_PAYLOAD};
use support::{hold_clock, run, FakePort, Pin, Uart};

/// From the supply to the first answer, and from `AT+CPOF` to the end.
const START_TIME: Duration = Duration::from_millis(2_100);
const STOP_TIME: Duration = Duration::from_millis(3_500);
/// How long a send waits for its payload.
const INPUT_TIME: Duration = Duration::from_secs(5);

/// What happens to the reply of a command that starts with `prefix`, `times` times.
struct Fault {
    prefix: &'static str,
    /// `None`: the command works but its reply is lost. `Some`: it does nothing but answer this.
    reply: Option<&'static str>,
    times: usize,
}

struct Send {
    len: usize,
    to: String,
    prompt_at: Instant,
    data: Vec<u8>,
}

struct FakeModem {
    has_supply: bool,
    /// When the supply last went, if ever.
    supply_off_at: Option<Instant>,
    /// How long the supply was off before it last came.
    off_time: Option<Duration>,
    /// The supply went although the modem had not shut down.
    cut_while_running: usize,
    /// It answers from then on.
    starts_at: Option<Instant>,
    stops_at: Option<Instant>,
    /// Deaf until the supply is cut.
    hung: bool,

    /// Survives a power-off, unlike all below.
    stored_apn: String,
    apn_writes: usize,
    /// The APN that the modem stores itself whenever the SIM card starts.
    sim_apn: Option<&'static str>,
    /// When the SIM card will be ready, if it is not.
    sim_ready_at: Option<Instant>,
    /// `<fun>` of `AT+CFUN`: 0 is all off, 1 is on, and 4 is on without the radio.
    radio: u8,
    /// The APN of the last attach.
    attached_with: Option<String>,
    /// The network takes it.
    has_coverage: bool,
    cpin: &'static str,

    network_open: bool,
    socket_open: bool,
    reads_on_request: bool,
    /// Datagrams from the relay, and whether the modem joins them.
    inbox: VecDeque<Vec<u8>>,
    joins: bool,
    /// Data that is pushed with the next one.
    pushed: Vec<u8>,
    input: Option<Send>,
    prompt_delay: Duration,
    /// Every reply comes in two parts, the second one later: how many bytes are in the first.
    split_at: Option<usize>,
    /// DNS queries get no reply.
    drops_queries: bool,
    /// Bytes that a send leaves out.
    shortfall: usize,
    /// Where each datagram went, and what was in it.
    sent: Vec<(String, Vec<u8>)>,

    gnss_on: bool,
    /// The antenna's supply is on.
    antenna_on: bool,
    /// Each time that it was switched: on or off, and whether the receiver was on.
    antenna_switched: Vec<(bool, bool)>,
    /// How many more looks at the antenna's supply find it up.
    good_antenna_reads: usize,
    cgnssinfo: &'static str,
    cgpsinfo: &'static str,
    searches: usize,

    /// Takes nearly as long for each reply as the driver waits.
    slow: bool,
    /// Puts unasked lines before each reply and in the middle of it.
    noisy: bool,
    faults: Vec<Fault>,
    commands: Vec<String>,
    line: Vec<u8>,
    to_driver: VecDeque<u8>,
    /// What is said at a later time.
    later: Vec<(Instant, String)>,
}

const NO_FIX: &str = ",,,,,,,,,,,,,,,,,";
const NO_POSITION: &str = ",,,,,,,,";

impl Default for FakeModem {
    fn default() -> Self {
        Self {
            has_supply: false,
            supply_off_at: None,
            off_time: None,
            cut_while_running: 0,
            starts_at: None,
            stops_at: None,
            hung: false,
            stored_apn: "test".into(),
            apn_writes: 0,
            sim_apn: None,
            sim_ready_at: None,
            radio: 1,
            attached_with: None,
            has_coverage: true,
            cpin: "+CPIN: READY\r\n\r\nOK",
            network_open: false,
            socket_open: false,
            reads_on_request: false,
            inbox: VecDeque::new(),
            joins: false,
            pushed: Vec::new(),
            input: None,
            prompt_delay: Duration::from_millis(0),
            split_at: None,
            drops_queries: false,
            shortfall: 0,
            sent: Vec::new(),
            gnss_on: false,
            antenna_on: false,
            antenna_switched: Vec::new(),
            good_antenna_reads: usize::MAX,
            cgnssinfo: NO_FIX,
            cgpsinfo: NO_POSITION,
            searches: 0,
            slow: false,
            noisy: false,
            faults: Vec::new(),
            commands: Vec::new(),
            line: Vec::new(),
            to_driver: VecDeque::new(),
            later: Vec::new(),
        }
    }
}

impl FakeModem {
    fn switch_supply(&mut self, on: bool) {
        if on == self.has_supply {
            return;
        }
        let now = Instant::now();
        let was_running = self.is_running();
        self.has_supply = on;
        if on {
            self.off_time = self.supply_off_at.map(|at| now - at);
            self.starts_at = Some(now + START_TIME);
            for (after_ms, line) in [
                (2_050, "*ATREADY: 1"),
                (3_000, "+CPIN: READY"),
                (4_000, "+CGEV: ME PDN ACT 1"),
                (14_000, "PB DONE"),
            ] {
                let at = now + Duration::from_millis(after_ms);
                self.later.push((at, format!("\r\n{line}\r\n")));
            }
            self.sim_ready_at = Some(now + Duration::from_millis(3_000));
            return;
        }
        if was_running {
            self.cut_while_running += 1;
        }
        *self = Self {
            supply_off_at: Some(now),
            off_time: self.off_time,
            cut_while_running: self.cut_while_running,
            stored_apn: std::mem::take(&mut self.stored_apn),
            apn_writes: self.apn_writes,
            sim_apn: self.sim_apn,
            has_coverage: self.has_coverage,
            cpin: self.cpin,
            sent: std::mem::take(&mut self.sent),
            cgnssinfo: self.cgnssinfo,
            cgpsinfo: self.cgpsinfo,
            searches: self.searches,
            slow: self.slow,
            noisy: self.noisy,
            faults: std::mem::take(&mut self.faults),
            commands: std::mem::take(&mut self.commands),
            ..Self::default()
        };
    }

    fn switch_antenna(&mut self, on: bool) {
        if on != self.antenna_on {
            self.antenna_on = on;
            self.antenna_switched.push((on, self.gnss_on));
        }
    }

    fn is_running(&self) -> bool {
        let has_stopped = self.stops_at.is_some_and(|at| Instant::now() >= at);
        self.has_supply && !has_stopped
    }

    fn hears(&self) -> bool {
        let has_started = self.starts_at.is_some_and(|at| Instant::now() >= at);
        self.is_running() && has_started && self.stops_at.is_none() && !self.hung
    }

    fn attach(&mut self) {
        let can_attach = self.radio == 1 && self.sim_ready_at.is_none();
        self.attached_with = can_attach.then(|| self.stored_apn.clone());
    }

    fn set_radio(&mut self, radio: u8) {
        if self.radio == 0 && radio != 0 {
            self.sim_ready_at = Some(Instant::now() + Duration::from_millis(900));
        }
        self.radio = radio;
        self.attach();
    }

    fn start_sim_if_due(&mut self) {
        if self.sim_ready_at.is_some_and(|at| Instant::now() >= at) {
            self.sim_ready_at = None;
            if let Some(apn) = self.sim_apn {
                self.stored_apn = apn.into();
            }
            self.attach();
        }
    }

    fn is_attached(&self) -> bool {
        self.has_coverage && self.attached_with.as_deref() == Some("test")
    }

    fn lose_network(&mut self) {
        self.network_open = false;
        self.socket_open = false;
        self.say("\r\n+CIPEVENT: NETWORK CLOSED UNEXPECTEDLY\r\n");
    }

    fn arrive(&mut self, datagram: &[u8]) {
        self.inbox.push_back(datagram.to_vec());
        self.say("\r\n+CIPRXGET: 1,0\r\n");
    }

    /// A reply to a DNS query. When the modem joins datagrams, the first one waits for the second.
    fn answer_query(&mut self, query: &[u8]) {
        let mut reply = [query, &[0; 16]].concat();
        reply[2] |= 0x80;
        if self.reads_on_request {
            return self.arrive(&reply);
        }
        self.pushed.extend(reply);
        let has_both = self.pushed.len() > 2 * query.len();
        if !self.joins || has_both {
            let data = std::mem::take(&mut self.pushed);
            let header = format!("\r\nRECV FROM:8.8.8.8:53\r\n+IPD{}\r\n", data.len());
            self.say(&header);
            self.to_driver.extend(data);
        }
    }

    fn say(&mut self, text: &str) {
        self.to_driver.extend(text.bytes());
    }

    /// Says `text` a moment after the reply to the current command.
    fn say_later(&mut self, text: &str) {
        let at = Instant::now() + Duration::from_millis(300);
        self.later.push((at, format!("\r\n{text}\r\n")));
    }

    fn fault(&mut self, prefix: &'static str, reply: Option<&'static str>, times: usize) {
        self.faults.push(Fault {
            prefix,
            reply,
            times,
        });
    }

    fn count(&self, prefix: &str) -> usize {
        let commands = self.commands.iter();
        commands.filter(|c| c.starts_with(prefix)).count()
    }

    fn command(&mut self, cmd: &str) {
        self.commands.push(cmd.into());
        self.start_sim_if_due();
        let fault = self
            .faults
            .iter_mut()
            .find(|f| f.times > 0 && cmd.starts_with(f.prefix));
        let mut is_lost = false;
        if let Some(fault) = fault {
            fault.times -= 1;
            match fault.reply {
                Some(reply) => return self.say(reply),
                None => is_lost = true,
            }
        }
        let waiting_before = self.later.len();
        let mut reply = self.reply(cmd);
        if self.slow {
            let is_radio = cmd.starts_with("AT+CFUN=");
            let delay = Duration::from_millis(if is_radio { 24_000 } else { 1_900 });
            let reply = String::from_utf8(reply).unwrap();
            return self.later.push((Instant::now() + delay, reply));
        }
        if is_lost {
            // A result that follows the reply is lost with it.
            self.later.truncate(waiting_before);
            return;
        }
        if self.noisy {
            let noise = b"\r\n+CGEV: EPS PDN ACT 1\r\n\r\nPB DONE\r\n\r\n+CIPRXGET: 1,0\r\n";
            // In front of the last line, unless that is not a line but a prompt or data.
            let data = [&b"AT+CIPSEND="[..], b"AT+CIPRXGET=2"];
            if !data.iter().any(|c| cmd.as_bytes().starts_with(c)) {
                let end = [&b"\r\nOK\r\n"[..], b"\r\nERROR\r\n"];
                if let Some(end) = end.iter().find(|end| reply.ends_with(end)) {
                    let at = reply.len() - end.len();
                    reply.splice(at..at, noise.iter().copied());
                }
            }
            self.to_driver.extend(noise);
        }
        if let Some(at) = self.split_at {
            let rest = String::from_utf8(reply.split_off(at.min(reply.len()))).unwrap();
            let at = Instant::now() + Duration::from_millis(50);
            self.later.push((at, rest));
        }
        self.to_driver.extend(reply);
    }

    /// Carries out `cmd` and gives its reply.
    fn reply(&mut self, cmd: &str) -> Vec<u8> {
        if let Some(apn) = cmd.strip_prefix("AT+CGDCONT=1,\"IP\",") {
            self.stored_apn = apn.trim_matches('"').into();
            self.apn_writes += 1;
        }
        if let Some(rest) = cmd.strip_prefix("AT+CIPSEND=0,") {
            if !self.socket_open {
                return b"\r\n+CIPERROR: 2\r\n\r\nERROR\r\n".into();
            }
            let (len, to) = rest.split_once(',').unwrap();
            self.input = Some(Send {
                len: len.parse().unwrap(),
                to: to.into(),
                prompt_at: Instant::now() + self.prompt_delay,
                data: Vec::new(),
            });
            return b"\r\n>".into();
        }
        if let Some(max) = cmd.strip_prefix("AT+CIPRXGET=2,0,") {
            return self.read(max.parse().unwrap());
        }
        let error = |line: &str| format!("\r\n{line}\r\n\r\nERROR\r\n").into_bytes();
        let lines = match cmd {
            "AT+CPOF" => {
                self.stops_at = Some(Instant::now() + STOP_TIME);
                "OK".into()
            }
            "AT+CFUN=1" | "AT+CFUN=4" => {
                self.set_radio(cmd[8..].parse().unwrap());
                "OK".into()
            }
            "AT+CFUN=0" => {
                self.set_radio(0);
                "+SIMCARD: NOT AVAILABLE\r\n\r\nOK".into()
            }
            "AT+CFUN?" => format!("+CFUN: {}\r\n\r\nOK", self.radio),
            // Context 11 is there to be mistaken for context 1.
            "AT+CGDCONT?" => format!(
                "+CGDCONT: 1,\"IP\",\"{}\",\"0.0.0.0\",0,0,,,,\r\n\
                 +CGDCONT: 11,\"IP\",\"test\",\"0.0.0.0\",0,0,,,,\r\n\r\nOK",
                self.stored_apn
            ),
            "AT+CPIN?" if self.radio == 0 => "+CME ERROR: 13".into(),
            "AT+CPIN?" if self.sim_ready_at.is_some() => "+CME ERROR: 14".into(),
            "AT+CPIN?" => self.cpin.into(),
            "AT+CGATT?" => format!("+CGATT: {}\r\n\r\nOK", u8::from(self.is_attached())),
            "AT+CEREG?" if self.is_attached() => "+CEREG: 0,5\r\n\r\nOK".into(),
            "AT+CEREG?" => "+CEREG: 0,3\r\n\r\nOK".into(),
            "AT+CIPRXGET=0" | "AT+CIPRXGET=1" => {
                self.reads_on_request = cmd.ends_with('1');
                "OK".into()
            }
            "AT+CGMR" => "+CGMR: 2374B05SIM767XM5A\r\n\r\nOK".into(),
            "AT+CBC" => "+CBC: 3.812V\r\n\r\nOK".into(),
            "AT+CIPOPEN?" => {
                let socket = ["", ",\"UDP\",\"\",0,-1"][usize::from(self.socket_open)];
                format!("+CIPOPEN: 0{socket}\r\n+CIPOPEN: 1\r\n+CIPOPEN: 2\r\n\r\nOK")
            }
            "AT+NETOPEN?" => format!("+NETOPEN: {}\r\n\r\nOK", u8::from(self.network_open)),
            "AT+NETOPEN" if self.network_open => {
                return error("+IP ERROR: Network is already opened")
            }
            "AT+NETOPEN" => {
                self.network_open = self.is_attached();
                self.say_later(["+NETOPEN: 1", "+NETOPEN: 0"][usize::from(self.network_open)]);
                "OK".into()
            }
            "AT+NETCLOSE" if !self.network_open => return error("+NETCLOSE: 2"),
            "AT+NETCLOSE" => {
                let socket = ["", "+CIPCLOSE: 0,0\r\n\r\n"][usize::from(self.socket_open)];
                self.network_open = false;
                self.socket_open = false;
                self.inbox.clear();
                self.say_later("+NETCLOSE: 0");
                format!("{socket}OK")
            }
            "AT+CDNSGIP=\"relay.test\"" if self.network_open => {
                "+CDNSGIP: 1,\"relay.test\",\"192.0.2.7\"\r\n\r\nOK".into()
            }
            _ if cmd.starts_with("AT+CDNSGIP=") => return error("+CDNSGIP: 0,10"),
            _ if cmd.starts_with("AT+CIPOPEN=0,\"UDP\",,,") => {
                if !self.network_open || self.socket_open || !self.reads_on_request {
                    return error("+CIPOPEN: 0,5");
                }
                self.socket_open = true;
                "+CIPOPEN: 0,0\r\n\r\nOK".into()
            }
            "AT+CGNSSPWR=1" => {
                self.gnss_on = true;
                self.searches += 1;
                self.say_later("+CGNSSPWR: READY!");
                "OK".into()
            }
            "AT+CGNSSPWR=0" => {
                self.gnss_on = false;
                "OK".into()
            }
            "AT+CGNSSINFO" if self.gnss_on => {
                format!("+CGNSSINFO: {}\r\n\r\nOK", self.cgnssinfo)
            }
            "AT+CGPSINFO" if self.gnss_on => format!("+CGPSINFO: {}\r\n\r\nOK", self.cgpsinfo),
            "AT+CGNSSINFO" | "AT+CGPSINFO" => "ERROR".into(),
            "AT" | "ATE0" | "AT+CMEE=1" | "AT+CEDRXS=0" => "OK".into(),
            _ if cmd.starts_with("AT+CIPTIMEOUT=") => "OK".into(),
            _ if cmd.starts_with("AT+CGDCONT=1,") => "OK".into(),
            // Also what is left when bytes of a payload become a command.
            _ => "ERROR".into(),
        };
        format!("\r\n{lines}\r\n").into_bytes()
    }

    fn read(&mut self, max: usize) -> Vec<u8> {
        if self.joins {
            let all: Vec<u8> = self.inbox.drain(..).flatten().collect();
            self.inbox.extend((!all.is_empty()).then_some(all));
        }
        // Also without a socket, as in SIMCom's example.
        let Some(first) = self.inbox.front_mut() else {
            return b"\r\n+IP ERROR: No data\r\n\r\nERROR\r\n".into();
        };
        let data: Vec<u8> = first.drain(..max.min(first.len())).collect();
        if first.is_empty() {
            self.inbox.pop_front();
        }
        let left: usize = self.inbox.iter().map(Vec::len).sum();
        let header = format!("\r\n+CIPRXGET: 2,0,{},{left}\r\n", data.len());
        [header.as_bytes(), &data, b"\r\nOK\r\n"].concat()
    }
}

impl FakePort for FakeModem {
    fn receive(&mut self, byte: u8) {
        if !self.hears() {
            return;
        }
        if let Some(mut send) = self.input.take() {
            if Instant::now() < send.prompt_at + INPUT_TIME {
                send.data.push(byte);
                if send.data.len() < send.len {
                    self.input = Some(send);
                    return;
                }
                let sent = send.len - self.shortfall;
                self.say("\r\nOK\r\n");
                self.say_later(&format!("+CIPSEND: 0,{},{sent}", send.len));
                if send.to.ends_with(",53") && !self.drops_queries {
                    self.answer_query(&send.data);
                }
                self.sent.push((send.to, send.data));
                return;
            }
        }
        self.line.push(byte);
        if self.line.ends_with(b"\r\n") {
            let line = std::mem::take(&mut self.line);
            self.command(String::from_utf8_lossy(&line).trim_end());
        }
    }

    fn waiting(&mut self) -> Option<&mut VecDeque<u8>> {
        let now = Instant::now();
        self.later.sort_by_key(|(at, _)| *at);
        while self.later.first().is_some_and(|(at, _)| now >= *at) {
            let (_, text) = self.later.remove(0);
            if self.is_running() && !self.hung {
                self.say(&text);
            }
        }
        let is_busy = self.input.as_ref().is_some_and(|s| now < s.prompt_at);
        (!is_busy).then_some(&mut self.to_driver)
    }
}

type Shared = Rc<RefCell<FakeModem>>;
type Driver<P> = Sim7670g<'static, Uart<FakeModem>, P, Antenna>;

/// The pin that feeds the antenna.
struct Antenna(Shared);

impl embedded_hal::digital::ErrorType for Antenna {
    type Error = std::convert::Infallible;
}

impl OutputPin for Antenna {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().switch_antenna(false);
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.0.borrow_mut().switch_antenna(true);
        Ok(())
    }
}

impl InputPin for Antenna {
    fn is_high(&mut self) -> Result<bool, Self::Error> {
        let mut modem = self.0.borrow_mut();
        let is_good = modem.good_antenna_reads > 0;
        modem.good_antenna_reads = modem.good_antenna_reads.saturating_sub(1);
        Ok(modem.antenna_on && is_good)
    }
    fn is_low(&mut self) -> Result<bool, Self::Error> {
        self.is_high().map(|is_high| !is_high)
    }
}

/// The driver on a new fake modem, whose supply is off.
fn driver() -> (MutexGuard<'static, ()>, Shared, Driver<impl OutputPin>) {
    driver_for("relay.test")
}

fn driver_for(
    relay_host: &'static str,
) -> (MutexGuard<'static, ()>, Shared, Driver<impl OutputPin>) {
    let clock = hold_clock();
    LOG.take();
    let modem = Shared::default();
    modem.borrow_mut().supply_off_at = Some(Instant::now());
    let supply = modem.clone();
    let driver = Sim7670g::new(
        Uart(modem.clone()),
        Some(Pin(move |on| supply.borrow_mut().switch_supply(on))),
        Some(Antenna(modem.clone())),
        config(relay_host),
    );
    (clock, modem, driver)
}

fn config(relay_host: &'static str) -> ModemConfig<'static> {
    ModemConfig {
        apn: "test",
        relay_host,
        relay_port: 32_100,
        timing: ModemTimingConfig::default_config(),
    }
}

/// The same with an open socket, once the modem has said all that it says after its start.
fn connected() -> (MutexGuard<'static, ()>, Shared, Driver<impl OutputPin>) {
    let (clock, modem, mut driver) = driver();
    assert_eq!(run(driver.power_on()), Ok(()));
    MockDriver::get().advance(Duration::from_secs(15));
    assert_eq!(received(&mut driver), Ok(vec![]));
    (clock, modem, driver)
}

fn was_logged(text: &str) -> bool {
    LOG.with_borrow(|log| log.iter().any(|line| line.contains(text)))
}

fn received(driver: &mut impl CellularModem) -> Result<Vec<u8>, HalError> {
    let mut buf = [0; 1_024];
    run(driver.udp_recv(&mut buf)).map(|len| buf[..len].to_vec())
}

/// Off as it should be: the supply is low, and nothing was cut while it ran.
fn assert_off(modem: &Shared) {
    let modem = modem.borrow();
    assert!(!modem.has_supply);
    assert_eq!(modem.cut_while_running, 0);
}

// Supply and start

#[test]
fn a_modem_that_is_off_is_switched_on_after_its_supply_was_off_long_enough() {
    let (_clock, modem, mut driver) = driver();
    for _ in 0..2 {
        assert_eq!(run(driver.power_on()), Ok(()));
        let off_time = modem.borrow().off_time.unwrap();
        assert!(off_time >= Duration::from_secs(20), "{off_time:?}");
        assert!(modem.borrow().socket_open && modem.borrow().reads_on_request);
        assert_eq!(run(driver.power_off()), Ok(()));
        assert_off(&modem);
    }
}

#[test]
fn without_a_supply_pin_the_modem_is_off_and_nothing_waits_for_it() {
    let _clock = hold_clock();
    let modem = Shared::default();
    let no_pin = None::<Pin<fn(bool)>>;
    let mut driver = Sim7670g::new(
        Uart(modem.clone()),
        no_pin,
        None::<Antenna>,
        config("relay.test"),
    );
    let began = Instant::now();
    assert!(run(driver.power_on()).is_err());
    assert!(run(driver.acquire_gnss_fix(30_000)).is_err());
    assert!(run(driver.udp_send(b"x")).is_err());
    assert!(run(driver.udp_recv(&mut [0; 8])).is_err());
    run(driver.release_cellular_data());
    run(driver.before_restart());
    assert_eq!(run(driver.power_off()), Ok(()));
    assert_eq!(run(driver.cut_supply()), Ok(()));
    assert_eq!(began.elapsed().as_millis(), 0);
    assert!(!modem.borrow().has_supply);
}

#[test]
fn a_running_modem_stays_on_for_the_next_attempt() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().fault("AT", None, 1);
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(modem.borrow().count("AT+CPOF"), 0);
    assert_eq!(run(driver.udp_send(b"x")), Ok(()));
}

#[test]
fn a_hung_modem_is_power_cycled() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().hung = true;
    assert_eq!(run(driver.power_on()), Err(HalError::Timeout));
    assert!(!modem.borrow().has_supply);
    assert_eq!(run(driver.power_on()), Ok(()));
    assert!(modem.borrow().off_time.unwrap() >= Duration::from_secs(20));
}

#[test]
fn unasked_lines_in_every_reply_change_nothing() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().noisy = true;
    modem.borrow_mut().stored_apn = "other".into();
    modem.borrow_mut().cgnssinfo = FIX;
    modem.borrow_mut().cgpsinfo = POSITION;
    // Twice: the second time everything is open already.
    for _ in 0..2 {
        assert_eq!(run(driver.power_on()), Ok(()));
        assert_eq!(run(driver.udp_send(b"out")), Ok(()));
        assert_eq!(modem.borrow().sent.last().unwrap().1, b"out");
        modem.borrow_mut().arrive(b"in");
        assert_eq!(received(&mut driver), Ok(b"in".to_vec()));
        assert_eq!(received(&mut driver), Ok(vec![]));
        assert!(run(driver.acquire_gnss_fix(1_000)).unwrap().is_some());
    }
    assert_eq!(modem.borrow().apn_writes, 1);
    assert_eq!(run(driver.power_off()), Ok(()));
    assert_off(&modem);
}

// APN, SIM and network

#[test]
fn a_different_apn_is_stored_once_and_used_for_the_attach() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().stored_apn = "other".into();
    assert_eq!(run(driver.power_on()), Ok(()));
    run(driver.power_off()).unwrap();
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(modem.borrow().apn_writes, 1);
    assert_eq!(modem.borrow().count("AT+CFUN="), 2);
}

#[test]
fn a_matching_apn_is_not_written_again() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().stored_apn = "TEST".into();
    modem.borrow_mut().has_coverage = false;
    assert!(run(driver.power_on()).is_err());
    assert_eq!(modem.borrow().apn_writes, 0);
    assert_eq!(modem.borrow().count("AT+CFUN="), 0);
}

#[test]
fn an_apn_that_the_modem_replaces_when_the_sim_starts_is_put_right() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().sim_apn = Some("other");
    for power_ons in 1..=2 {
        assert_eq!(run(driver.power_on()), Ok(()));
        assert_eq!(modem.borrow().stored_apn, "test");
        assert_eq!(modem.borrow().apn_writes, power_ons);
        run(driver.power_off()).unwrap();
    }
}

/// What was printed about the APN, in order.
#[cfg(feature = "bench")]
fn apn_lines() -> Vec<String> {
    let lines = LOG.take().into_iter();
    lines.filter(|line| line.contains("modem: APN")).collect()
}

#[cfg(feature = "bench")]
#[test]
fn a_bench_build_prints_the_apn_before_and_after_the_sim_starts_and_when_it_writes_it() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().sim_apn = Some("other");
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(
        apn_lines(),
        [
            "modem: APN after the start: +CGDCONT: 1,\"IP\",\"test\",\"0.0.0.0\",0,0,,,,",
            "modem: APN with the SIM ready: +CGDCONT: 1,\"IP\",\"other\",\"0.0.0.0\",0,0,,,,",
            "modem: APN written by the driver: \"test\"",
        ]
    );
    // The modem runs on, so nothing has just started.
    assert_eq!(run(driver.power_on()), Ok(()));
    let lines = apn_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("with the SIM ready"));
}

#[cfg(feature = "bench")]
#[test]
fn an_apn_that_cannot_be_read_never_fails_the_start() {
    for reply in [None, Some("\r\nERROR\r\n"), Some("\r\nOK\r\n")] {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().fault("AT+CGDCONT?", reply, 1);
        assert_eq!(run(driver.power_on()), Ok(()));
        let lines = apn_lines();
        let expected = match reply {
            Some("\r\nOK\r\n") => "after the start: no entry 1",
            _ => "after the start: no answer",
        };
        assert!(lines[0].contains(expected), "{lines:?}");
        assert!(lines[1].contains("\"test\""), "{lines:?}");
    }
}

#[cfg(feature = "bench")]
#[test]
fn only_entry_1_is_printed_however_long_the_list() {
    const LIST: &str = concat!(
        "\r\n+CGDCONT: 11,\"IP\",\"eleven\"\r\n",
        "+CGDCONT: 1,\"IPV4V6\",\"a-very-long-name-of-an-access-point-that-fills-all-of-the-",
        "hundred-characters-that-the-standard-allows.example\",\"\",0,0\r\n",
        "+CGDCONT: 2,\"IP\",\"two\"\r\n\r\nOK\r\n"
    );
    let endless: &str = format!("\r\n{}\r\nOK\r\n", "x".repeat(2_000)).leak();
    for (reply, expected) in [
        (LIST, LIST.lines().nth(2).unwrap()),
        (endless, "no answer to AT+CGDCONT? (Timeout)"),
    ] {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().fault("AT+CGDCONT?", Some(reply), 1);
        assert_eq!(run(driver.power_on()), Ok(()));
        let lines = apn_lines();
        assert_eq!(lines[0], format!("modem: APN after the start: {expected}"));
        assert_eq!(lines.len(), 2, "{lines:?}");
    }
}

#[cfg(not(feature = "bench"))]
#[test]
fn a_car_build_asks_for_the_apn_once_and_prints_nothing_about_it() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().stored_apn = "other".into();
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(modem.borrow().count("AT+CGDCONT?"), 1);
    assert!(!was_logged("APN"));
}

#[test]
fn an_apn_that_cannot_be_stored_does_not_leave_the_radio_off() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().stored_apn = "other".into();
    let error = Some("\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CGDCONT=", error, 1);
    assert!(run(driver.power_on()).is_err());
    assert_eq!(modem.borrow().radio, 1);
}

#[test]
fn a_modem_that_starts_with_its_radio_and_sim_off_gets_both_on() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().radio = 0;
    assert_eq!(run(driver.power_on()), Ok(()));
}

#[test]
fn an_attempt_that_ends_with_the_radio_off_does_not_leave_it_off() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().stored_apn = "other".into();
    let error = Some("\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CFUN=1", error, 1);
    assert!(run(driver.power_on()).is_err());
    assert_eq!(modem.borrow().radio, 4);
    assert_eq!(run(driver.power_on()), Ok(()));
}

const NOT_INSERTED: &str = "+CME ERROR: 10";

/// What `power_on` gives with this answer about the SIM, whether that means that there is no
/// SIM, and how long it took from the start of the modem.
fn power_on_with_sim(cpin: &'static str) -> (bool, bool, Duration) {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().cpin = cpin;
    let is_on = run(driver.power_on()).is_ok();
    let took = modem.borrow().starts_at.unwrap().elapsed();
    (is_on, driver.no_sim(), took)
}

#[test]
fn a_missing_sim_is_reported_soon_and_a_slow_one_is_waited_for() {
    let (is_on, no_sim, took) = power_on_with_sim(NOT_INSERTED);
    assert!(!is_on && no_sim);
    assert!(took < Duration::from_secs(8), "{took:?}");
    for never_ready in [
        "+CME ERROR: 13",
        "+CME ERROR: 14",
        "+CPIN: SIM PIN\r\n\r\nOK",
    ] {
        let (is_on, no_sim, took) = power_on_with_sim(never_ready);
        assert!(!is_on && !no_sim, "{never_ready}");
        assert!(took >= Duration::from_secs(20), "{took:?}");
    }
}

#[test]
fn a_sim_put_in_later_ends_the_report_of_a_missing_one() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().cpin = NOT_INSERTED;
    assert!(run(driver.power_on()).is_err());
    assert!(driver.no_sim());
    modem.borrow_mut().cpin = "+CPIN: READY\r\n\r\nOK";
    assert_eq!(run(driver.power_on()), Ok(()));
    assert!(!driver.no_sim());
}

#[test]
fn an_attempt_ends_long_before_a_trip_gives_up_waiting() {
    let limit = Duration::from_secs(151);
    {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().has_coverage = false;
        let began = Instant::now();
        assert!(run(driver.power_on()).is_err());
        assert!(began.elapsed() < limit);
        assert!(was_logged("registration status 3"));
    }
    {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().slow = true;
        modem.borrow_mut().has_coverage = false;
        modem.borrow_mut().stored_apn = "other".into();
        let busy = Some("\r\n+CME ERROR: 14\r\n");
        modem.borrow_mut().fault("AT+CPIN?", busy, 18);
        let began = Instant::now();
        assert_eq!(run(driver.power_on()), Err(HalError::Timeout));
        assert!(began.elapsed() < limit, "{:?}", began.elapsed());
        modem.borrow_mut().slow = false;
        modem.borrow_mut().has_coverage = true;
        assert_eq!(run(driver.power_on()), Ok(()));
    }
    // Every reply after the start is lost, one step after another.
    for lost in [
        "ATE0",
        "AT+C",
        "AT+CGATT?",
        "AT+NET",
        "AT+CDNSGIP",
        "AT+CIP",
    ] {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().stored_apn = "other".into();
        modem.borrow_mut().fault(lost, None, usize::MAX);
        let began = Instant::now();
        assert!(run(driver.power_on()).is_err(), "{lost}");
        assert!(began.elapsed() < limit, "{lost}: {:?}", began.elapsed());
        modem.borrow_mut().faults.clear();
        assert_eq!(run(driver.power_on()), Ok(()), "{lost}");
    }
}

#[test]
fn a_failed_step_of_the_connection_fails_the_attempt_and_not_the_next_one() {
    for (step, reply) in [
        (
            "AT+CIPRXGET=1",
            "\r\n+IP ERROR: Invalid parameter\r\n\r\nERROR\r\n",
        ),
        ("AT+NETOPEN", "\r\nOK\r\n\r\n+NETOPEN: 1\r\n"),
        ("AT+CDNSGIP", "\r\n+CDNSGIP: 0,10\r\n\r\nERROR\r\n"),
        (
            "AT+CDNSGIP",
            "\r\n+CDNSGIP: 1,\"relay.test\",\"\"\r\n\r\nOK\r\n",
        ),
        ("AT+CIPOPEN", "\r\n+CIPOPEN: 0,6\r\n\r\nERROR\r\n"),
        ("AT+CIPOPEN", "\r\nOK\r\n\r\n+CIPOPEN: 0,6\r\n"),
    ] {
        let (_clock, modem, mut driver) = driver();
        modem.borrow_mut().fault(step, Some(reply), 1);
        // The question whether it is open begins like the command itself.
        let closed = Some("\r\n+NETOPEN: 0\r\n\r\nOK\r\n");
        let asks = usize::from(step == "AT+NETOPEN");
        modem.borrow_mut().fault("AT+NETOPEN?", closed, asks);
        assert!(run(driver.power_on()).is_err(), "{reply}");
        assert!(run(driver.udp_recv(&mut [0; 8])).is_err(), "{reply}");
        assert_eq!(run(driver.power_on()), Ok(()), "{reply}");
    }
}

#[test]
fn a_network_that_is_open_already_is_used() {
    let (_clock, modem, mut driver) = connected();
    let error = Some("\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+NETCLOSE", error, 1);
    modem.borrow_mut().socket_open = false;
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(run(driver.udp_send(b"x")), Ok(()));
}

#[test]
fn an_address_instead_of_a_name_is_not_looked_up() {
    let (_clock, modem, mut driver) = driver_for("198.51.100.4");
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(modem.borrow().count("AT+CDNSGIP"), 0);
    run(driver.udp_send(b"x")).unwrap();
    assert_eq!(modem.borrow().sent[0].0, "\"198.51.100.4\",32100");
}

// Sending

#[test]
fn a_datagram_goes_out_byte_for_byte_to_the_address_of_the_relay() {
    let (_clock, modem, mut driver) = connected();
    let every_byte: Vec<u8> = (0..=255).collect();
    let longest = vec![b'\n'; MAX_UDP_PAYLOAD];
    for data in [&every_byte[..], b"a\r\nOK\r\nb", b"\r\nERROR\r\n", &longest] {
        assert_eq!(run(driver.udp_send(data)), Ok(()));
        // The next command works, so there was no byte too many.
        assert_eq!(received(&mut driver), Ok(vec![]));
        let to = "\"192.0.2.7\",32100".to_string();
        assert_eq!(modem.borrow().sent.last(), Some(&(to, data.to_vec())));
    }
    assert_eq!(modem.borrow().count("AT+CDNSGIP"), 1);
    for refused in [&[][..], &[0; MAX_UDP_PAYLOAD + 1]] {
        assert_eq!(run(driver.udp_send(refused)), Err(HalError::Unsupported));
    }
}

#[test]
fn a_datagram_is_sent_when_the_prompt_is_late() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().prompt_delay = Duration::from_secs(3);
    assert_eq!(run(driver.udp_send(b"datagram")), Ok(()));
    assert_eq!(modem.borrow().sent[0].1, b"datagram");
}

#[test]
fn a_lost_send_prompt_does_not_turn_the_next_command_into_payload() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().prompt_delay = Duration::from_millis(50);
    modem.borrow_mut().fault("AT+CIPSEND=", None, 1);
    assert_eq!(run(driver.udp_send(b"datagram")), Err(HalError::Timeout));
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert!(modem.borrow().sent.is_empty());
}

#[test]
fn a_short_send_is_an_error_and_the_next_one_gets_a_new_socket() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().shortfall = 3;
    assert_eq!(run(driver.udp_send(b"datagram")), Err(HalError::ModemError));
    assert!(run(driver.udp_recv(&mut [0; 8])).is_err());
    modem.borrow_mut().shortfall = 0;
    assert_eq!(run(driver.udp_send(b"datagram")), Ok(()));
    assert_eq!(modem.borrow().count("AT+CIPOPEN"), 2);
}

// Receiving

#[test]
fn an_empty_buffer_is_not_an_error() {
    let (_clock, modem, mut driver) = connected();
    assert_eq!(received(&mut driver), Ok(vec![]));
    // No question about the network, which would double the time of every look.
    assert_eq!(modem.borrow().count("AT+NETOPEN?"), 0);
    let other = Some("\r\n+IP ERROR: Operation failed\r\n\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CIPRXGET=2", other, 1);
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert_eq!(modem.borrow().count("AT+NETOPEN?"), 1);
}

#[test]
fn a_datagram_that_looks_like_a_reply_is_received_whole() {
    let (_clock, modem, mut driver) = connected();
    let every_byte: Vec<u8> = (0..=255).collect();
    for data in [
        &b"a\r\nOK\r\nb"[..],
        b"\r\nERROR\r\n",
        b"+IP ERROR: No data\r\n\r\nERROR\r\n",
        b"\r\n+CIPRXGET: 2,0,4,0\r\nabcd\r\nOK\r\n",
        &every_byte,
        &[b'x'; 1_024],
    ] {
        modem.borrow_mut().arrive(data);
        assert_eq!(received(&mut driver), Ok(data.to_vec()));
        assert_eq!(received(&mut driver), Ok(vec![]));
    }
}

#[test]
fn a_reply_may_pause_after_any_of_its_bytes() {
    let data = b"a\r\nOK\r\nb\r\n\r\nERROR\r\n";
    let longest = "\r\n+CGNSSINFO: \r\n\r\nOK\r\n".len() + FIX.len();
    for split_at in 0..=longest {
        let (_clock, modem, mut driver) = connected();
        modem.borrow_mut().split_at = Some(split_at);
        modem.borrow_mut().cgnssinfo = FIX;
        modem.borrow_mut().cgpsinfo = POSITION;
        modem.borrow_mut().stored_apn = "other".into();
        assert_eq!(run(driver.power_on()), Ok(()), "{split_at}");
        modem.borrow_mut().arrive(data);
        assert_eq!(received(&mut driver), Ok(data.to_vec()), "{split_at}");
        assert_eq!(received(&mut driver), Ok(vec![]), "{split_at}");
        assert_eq!(run(driver.udp_send(data)), Ok(()), "{split_at}");
        assert_eq!(modem.borrow().sent[0].1, data);
        assert!(run(driver.acquire_gnss_fix(1_000)).unwrap().is_some());
        assert_eq!(run(driver.power_off()), Ok(()));
        assert_off(&modem);
    }
}

#[test]
fn datagrams_that_the_modem_keeps_apart_are_received_one_by_one() {
    let (_clock, modem, mut driver) = connected();
    for data in [&b"first"[..], b"second", b"third"] {
        modem.borrow_mut().arrive(data);
    }
    // A buffer that is too small costs the end of one datagram, and not the start of the next.
    assert_eq!(run(driver.udp_recv(&mut [0; 2])), Ok(2));
    assert_eq!(received(&mut driver), Ok(b"second".to_vec()));
    assert_eq!(received(&mut driver), Ok(b"third".to_vec()));
    assert!(!was_logged("joined"));
}

#[test]
fn joined_datagrams_are_not_handed_up_in_silence() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().joins = true;
    modem.borrow_mut().arrive(b"alone");
    assert_eq!(received(&mut driver), Ok(b"alone".to_vec()));
    assert!(!was_logged("joined"));

    modem.borrow_mut().arrive(b"reply");
    modem.borrow_mut().arrive(b"more");
    assert_eq!(received(&mut driver), Ok(b"replymore".to_vec()));
    assert!(was_logged("joined"));

    // Without a notice, a read as long as it can be gives it away.
    LOG.take();
    let much = [[7; 1_000], [8; 1_000]].concat();
    modem.borrow_mut().inbox.push_back(much);
    assert_eq!(received(&mut driver).unwrap().len(), 1_024);
    assert!(was_logged("joined"));
}

#[test]
fn a_datagram_whose_final_ok_is_lost_is_received_at_once() {
    let (_clock, modem, mut driver) = connected();
    let reply = Some("\r\n+CIPRXGET: 2,0,8,0\r\ndatagram");
    modem.borrow_mut().fault("AT+CIPRXGET=2", reply, 1);
    let began = Instant::now();
    assert_eq!(received(&mut driver), Ok(b"datagram".to_vec()));
    assert!(began.elapsed() < Duration::from_millis(300));
}

#[test]
fn half_a_datagram_or_a_header_without_sense_is_an_error() {
    let (_clock, modem, mut driver) = connected();
    for (reply, error) in [
        ("\r\n+CIPRXGET: 2,0,8,0\r\ndata", HalError::Timeout),
        ("\r\n+CIPRXGET: 2,0,,\r\n\r\nOK\r\n", HalError::ModemError),
        (
            "\r\n+CIPRXGET: 2,0,1501,0\r\n\r\nOK\r\n",
            HalError::ModemError,
        ),
        ("", HalError::Timeout),
    ] {
        modem.borrow_mut().fault("AT+CIPRXGET=2", Some(reply), 1);
        assert_eq!(received(&mut driver), Err(error), "{reply}");
        assert_eq!(received(&mut driver), Ok(vec![]));
    }
}

/// The receive buffer in front of the driver holds 2 KB.
#[test]
fn a_full_receive_buffer_does_not_spoil_the_next_command() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().to_driver.extend([0; 2_048]);
    assert_eq!(received(&mut driver), Ok(vec![]));
}

#[test]
fn receiving_fails_once_the_network_is_lost_and_the_next_attempt_works() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().lose_network();
    assert_eq!(received(&mut driver), Err(HalError::ModemError));
    let asked = modem.borrow().commands.len();
    assert_eq!(received(&mut driver), Err(HalError::ModemError));
    assert_eq!(modem.borrow().commands.len(), asked, "known by now");
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(received(&mut driver), Ok(vec![]));

    // Only the socket is gone.
    modem.borrow_mut().say("\r\n+IPCLOSE: 0,1\r\n");
    assert_eq!(received(&mut driver), Err(HalError::ModemError));
    assert_eq!(run(driver.power_on()), Ok(()));

    // The line got lost, but the error is not that of an empty buffer.
    modem.borrow_mut().lose_network();
    modem.borrow_mut().to_driver.clear();
    let closed = Some("\r\n+IP ERROR: Network not opened\r\n\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CIPRXGET=2", closed, 1);
    assert_eq!(received(&mut driver), Err(HalError::ModemError));
    assert_eq!(run(driver.power_on()), Ok(()));

    // A send finds out as well, and the one after it opens a new socket.
    modem.borrow_mut().lose_network();
    assert_eq!(run(driver.udp_send(b"x")), Err(HalError::ModemError));
    assert_eq!(run(driver.udp_send(b"x")), Ok(()));
}

#[test]
fn a_loss_that_was_told_while_the_processor_slept_is_asked_for() {
    // Either answer is enough.
    for (network_open, socket_open) in [(false, true), (true, false)] {
        let (_clock, modem, mut driver) = connected();
        modem.borrow_mut().lose_network();
        modem.borrow_mut().network_open = network_open;
        modem.borrow_mut().socket_open = socket_open;
        // The end of the line is all that a sleeping UART hears of it.
        modem.borrow_mut().to_driver.drain(..20);
        assert_eq!(received(&mut driver), Ok(vec![]), "not noticed");
        driver.note_wake();
        assert_eq!(received(&mut driver), Err(HalError::ModemError));
        assert!(was_logged("connection lost"));
        modem.borrow_mut().socket_open = false;
        assert_eq!(run(driver.power_on()), Ok(()));
        assert_eq!(received(&mut driver), Ok(vec![]));
    }
}

#[test]
fn after_a_sleep_the_modem_is_asked_once_and_data_is_still_received() {
    let (_clock, modem, mut driver) = connected();
    assert_eq!(modem.borrow().count("AT+CIPOPEN?"), 0);
    driver.note_wake();
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert_eq!(modem.borrow().count("AT+CIPOPEN?"), 1);

    // The notice that ends the sleep is cut short, and another one comes between the answers.
    modem.borrow_mut().noisy = true;
    for datagram in [&b"first"[..], b"second"] {
        modem.borrow_mut().arrive(datagram);
    }
    modem.borrow_mut().to_driver.drain(..5);
    driver.note_wake();
    assert_eq!(received(&mut driver), Ok(b"first".to_vec()));
    assert_eq!(received(&mut driver), Ok(b"second".to_vec()));
    assert_eq!(modem.borrow().count("AT+CIPOPEN?"), 2);
}

#[test]
fn a_question_without_an_answer_is_asked_again_and_holds_no_data_back() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().fault("AT+CIPOPEN?", None, 1);
    modem.borrow_mut().arrive(b"data");
    driver.note_wake();
    assert_eq!(received(&mut driver), Ok(b"data".to_vec()));
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert_eq!(modem.borrow().count("AT+CIPOPEN?"), 2);
    assert_eq!(received(&mut driver), Ok(vec![]));
    assert_eq!(modem.borrow().count("AT+CIPOPEN?"), 2);
}

#[test]
fn released_data_is_closed_and_the_modem_stays_on() {
    let (_clock, modem, mut driver) = connected();
    run(driver.release_cellular_data());
    assert!(!modem.borrow().network_open && modem.borrow().has_supply);
    assert!(run(driver.udp_recv(&mut [0; 8])).is_err());
    assert_eq!(run(driver.power_on()), Ok(()));
}

// Position

/// In the Atlantic: the firmware drops the zero of 40.052057, and 20.471610 has none to drop.
const FIX: &str = "3,08,03,05,08,40.5205700,S,20.4716100,W,150126,123456.00,12.3,0.51,0.00,\
                   1.97,1.75,0.91,9";
const POSITION: &str = "4003.123456,S,02028.296600,W,150126,123456.00,12.3,0.04,0.00";

/// The position that the driver reports for these two replies.
fn position(cgnssinfo: &'static str, cgpsinfo: &'static str) -> Option<GnssFix> {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().cgnssinfo = cgnssinfo;
    modem.borrow_mut().cgpsinfo = cgpsinfo;
    run(driver.acquire_gnss_fix(1_000)).unwrap()
}

#[test]
fn a_position_keeps_the_zero_that_one_of_the_replies_drops() {
    let expected = GnssFix {
        lat_e7: -400_520_576,
        lon_e7: -204_716_100,
        acc_m: 8,
        utc_unix_s: Some(1_768_480_496),
    };
    assert_eq!(position(FIX, POSITION), Some(expected));
}

#[test]
fn a_position_has_the_signs_of_its_hemispheres() {
    let north_east = "0012.000000,N,00006.000000,E,150126,123456.00,1.0,0.0,0";
    let fix = position(FIX, north_east).unwrap();
    assert_eq!((fix.lat_e7, fix.lon_e7), (2_000_000, 1_000_000));
    let south_west = "0012.000000,S,17959.999999,W,150126,123456.00,1.0,0.0,0";
    let fix = position(FIX, south_west).unwrap();
    assert_eq!((fix.lat_e7, fix.lon_e7), (-2_000_000, -1_800_000_000));
}

#[test]
fn a_reply_without_a_fix_gives_no_position() {
    let no_mode = "1,08,03,05,08,40.5,S,20.4,W,150126,123456.00,12.3,0.5,0.0,1.9,1.7,0.9,9";
    let no_date = "3,,,,,40.5,S,20.4,W,,,12.3,0.5,0.0,1.9,1.7,0.9,";
    let no_hdop = "3,08,03,05,08,40.5,S,20.4,W,150126,123456.00,12.3,0.5,0.0,1.9,,0.9,9";
    for cgnssinfo in [NO_FIX, NO_POSITION, "", no_mode, no_date, no_hdop] {
        assert_eq!(position(cgnssinfo, POSITION), None, "{cgnssinfo}");
    }
    for cgpsinfo in [
        NO_FIX,
        NO_POSITION,
        "",
        "4003.123456,S,02028.296600,W,,,12.3,0.04,0.00",
        "4003.123456,,02028.296600,W,150126,123456.00,12.3,0.04,0.00",
        "4063.123456,S,02028.296600,W,150126,123456.00,12.3,0.04,0.00",
        "9003.123456,S,02028.296600,W,150126,123456.00,12.3,0.04,0.00",
        "3.2,S,02028.296600,W,150126,123456.00,12.3,0.04,0.00",
    ] {
        assert_eq!(position(FIX, cgpsinfo), None, "{cgpsinfo}");
    }
}

#[test]
fn a_search_leaves_the_session_alone() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().arrive(b"meanwhile");
    let began = Instant::now();
    assert_eq!(run(driver.acquire_gnss_fix(30_000)), Ok(None));
    let took = began.elapsed().as_secs();
    assert!((60..65).contains(&took), "{took} s");
    assert!(!modem.borrow().gnss_on);
    assert_eq!(received(&mut driver), Ok(b"meanwhile".to_vec()));
    assert_eq!(modem.borrow().count("AT+CIPOPEN"), 1);
}

#[test]
fn a_modem_that_is_off_finds_the_place_without_the_network_and_is_off_again() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().cpin = NOT_INSERTED;
    let began = Instant::now();
    assert_eq!(run(driver.acquire_gnss_fix(30_000)), Ok(None));
    let took = began.elapsed().as_secs();
    assert!((110..130).contains(&took), "{took} s");
    assert_off(&modem);

    modem.borrow_mut().cgnssinfo = FIX;
    modem.borrow_mut().cgpsinfo = POSITION;
    assert!(run(driver.acquire_gnss_fix(30_000)).unwrap().is_some());
    assert_off(&modem);
    assert_eq!(modem.borrow().count("AT+NETOPEN"), 0);
}

#[test]
fn without_a_session_a_search_takes_longer_and_the_modem_stays_on() {
    let (_clock, modem, mut driver) = connected();
    run(driver.release_cellular_data());
    let began = Instant::now();
    assert_eq!(run(driver.acquire_gnss_fix(30_000)), Ok(None));
    assert!(began.elapsed() >= Duration::from_secs(90));
    assert!(modem.borrow().has_supply);
}

#[test]
fn the_receiver_goes_off_although_a_reply_is_lost() {
    for (command, is_error) in [("AT+CGNSSPWR=1", true), ("AT+CGNSSPWR=0", false)] {
        let (_clock, modem, mut driver) = connected();
        let lost_or_refused = if is_error {
            None
        } else {
            Some("\r\nERROR\r\n")
        };
        modem.borrow_mut().fault(command, lost_or_refused, 1);
        assert_eq!(run(driver.acquire_gnss_fix(1_000)).is_err(), is_error);
        assert!(!modem.borrow().gnss_on);
        assert_eq!(run(driver.udp_send(b"x")), Ok(()));
    }
}

#[test]
fn the_antenna_has_power_before_the_receiver_is_on_until_after_it_is_off() {
    let (_clock, modem, mut driver) = connected();
    assert!(modem.borrow().antenna_switched.is_empty());
    assert_eq!(run(driver.acquire_gnss_fix(1_000)), Ok(None));
    assert_eq!(modem.borrow().searches, 1);
    let switched = [(true, false), (false, false)];
    assert_eq!(modem.borrow().antenna_switched, switched);
}

#[test]
fn a_shorted_antenna_goes_off_at_once_and_ends_the_search() {
    // Shorted before the search, and during it.
    for (good_reads, searches) in [(0, 0), (3, 1)] {
        let (_clock, modem, mut driver) = connected();
        modem.borrow_mut().good_antenna_reads = good_reads;
        let began = Instant::now();
        assert_eq!(run(driver.acquire_gnss_fix(1_000)), Ok(None));
        assert!(began.elapsed() < Duration::from_secs(20));
        assert!(was_logged("gnss: antenna cable shorted"));
        assert_eq!(modem.borrow().searches, searches);
        assert!(!modem.borrow().antenna_on && !modem.borrow().gnss_on);
        let off_with_receiver_on = modem.borrow().antenna_switched[1].1;
        assert_eq!(off_with_receiver_on, searches == 1);
        assert_eq!(run(driver.udp_send(b"x")), Ok(()));
    }
}

// Power-off

#[test]
fn every_way_off_has_the_modem_shut_down_before_its_supply_goes() {
    for way in 0..3 {
        let (_clock, modem, mut driver) = connected();
        match way {
            0 => run(driver.power_off()).unwrap(),
            1 => run(driver.cut_supply()).unwrap(),
            _ => run(driver.before_restart()),
        }
        assert_off(&modem);
        assert_eq!(modem.borrow().count("AT+CPOF"), 1);
        // A second time there is nothing to do.
        let began = Instant::now();
        run(driver.power_off()).unwrap();
        run(driver.cut_supply()).unwrap();
        assert_eq!(began.elapsed().as_millis(), 0);
    }
}

#[test]
fn a_modem_that_does_not_confirm_is_asked_twice_and_then_loses_its_supply() {
    // Refused once, or done with the reply lost.
    for reply in [Some("\r\nERROR\r\n"), None] {
        let (_clock, modem, mut driver) = connected();
        modem.borrow_mut().fault("AT+CPOF", reply, 1);
        assert_eq!(run(driver.power_off()), Ok(()));
        assert_off(&modem);
    }
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().hung = true;
    let began = Instant::now();
    run(driver.before_restart());
    assert_eq!(modem.borrow().cut_while_running, 1);
    assert!(!modem.borrow().has_supply);
    assert!(began.elapsed() < Duration::from_secs(20), "of 30 s");
}

/// The main loop drops the stop before a restart when that takes too long, and the restart can be
/// called off.
#[test]
fn a_stop_that_was_dropped_half_way_is_finished_by_whatever_comes_next() {
    for dropped_after_ms in [0, 5, 15, 1_000, 3_400, 3_600, 5_000, 5_005, 5_050] {
        for next in 0..3 {
            let (_clock, modem, mut driver) = connected();
            let limit = Duration::from_millis(dropped_after_ms);
            let _ = run(with_timeout(limit, driver.before_restart()));
            let what = format!("{next} after {dropped_after_ms} ms");
            match next {
                0 => {
                    assert_eq!(run(driver.power_on()), Ok(()), "{what}");
                    assert_eq!(run(driver.udp_send(b"x")), Ok(()), "{what}");
                }
                1 => {
                    assert_eq!(run(driver.acquire_gnss_fix(1_000)), Ok(None), "{what}");
                    assert_eq!(modem.borrow().searches, 1, "{what}");
                }
                _ => assert_eq!(run(driver.power_off()), Ok(()), "{what}"),
            }
            assert_eq!(modem.borrow().cut_while_running, 0, "{what}");
            assert_eq!(modem.borrow().has_supply, next == 0, "{what}");
        }
    }
}

// Bench console

#[test]
fn the_version_and_supply_voltage_are_printed_while_the_modem_is_on() {
    let (_clock, _modem, mut driver) = driver();
    assert_eq!(
        run(driver.print_version_and_supply()),
        Err(HalError::ModemError)
    );
    assert_eq!(run(driver.power_on()), Ok(()));
    assert_eq!(run(driver.print_version_and_supply()), Ok(()));
    assert!(was_logged("firmware 2374B05SIM767XM5A"));
    assert!(was_logged("supply 3.812V"));
}

#[test]
fn two_dns_replies_show_whether_the_modem_joins_datagrams() {
    for (joins, verdict) in [(false, "apart"), (true, "JOINED")] {
        let (_clock, modem, mut driver) = connected();
        modem.borrow_mut().joins = joins;
        assert_eq!(run(driver.test_joining()), Ok(()));
        for how in ["read on request", "pushed"] {
            assert!(was_logged(&format!(
                "dns, {how}: the replies arrive {verdict}"
            )));
        }

        // The relay is reached again, with the data read on request.
        modem.borrow_mut().joins = false;
        assert_eq!(run(driver.udp_send(b"x")), Ok(()));
        assert!(modem.borrow().reads_on_request);
        modem.borrow_mut().arrive(b"in");
        assert_eq!(received(&mut driver), Ok(b"in".to_vec()));
    }
}

#[test]
fn a_missing_dns_reply_gives_no_verdict() {
    let (_clock, modem, mut driver) = connected();
    modem.borrow_mut().drops_queries = true;
    assert_eq!(run(driver.test_joining()), Ok(()));
    assert!(was_logged("NO VERDICT"));
    assert!(!was_logged("JOINED") && !was_logged("apart"));
}

#[test]
fn the_dns_test_needs_a_connection() {
    let (_clock, modem, mut driver) = driver();
    assert_eq!(run(driver.test_joining()), Err(HalError::ModemError));
    assert!(modem.borrow().sent.is_empty());
}
