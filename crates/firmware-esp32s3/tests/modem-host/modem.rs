//! The SIM7080G driver against a fake modem, and the Wi-Fi link around it, in simulated time.
#![allow(dead_code)]

// The driver prints with `esp_println::println!`; here that is the standard macro.
extern crate self as esp_println;
pub use std::println;
// The Wi-Fi link prints how much of the firmware's heap is free.
extern crate self as esp_alloc;
pub static HEAP: Heap = Heap;
pub struct Heap;
impl Heap {
    pub fn free(&self) -> usize {
        0
    }
}

#[path = "../../src/at.rs"]
mod at;
#[path = "../../src/axp2101.rs"]
mod axp2101;
#[path = "../../src/link.rs"]
mod link;
#[path = "../../src/sim7080g.rs"]
mod sim7080g;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::{poll_fn, Future};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use embassy_time::{Duration, Instant, MockDriver};
use embedded_hal::digital::OutputPin;
use embedded_hal_async::i2c::{I2c, Operation};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use rstart_core::{CellularModem, GnssFix, HalError};

use at::{ModemConfig, ModemTimingConfig};
use axp2101::{Axp2101, AXP2101_ADDR};
use link::DualLink;
use sim7080g::Sim7080g;

/// What happens to the reply of a command that starts with `prefix`, `times` times.
struct Fault {
    prefix: &'static str,
    /// `None`: the command works but its reply is lost. `Some`: it does nothing but answer this.
    reply: Option<&'static str>,
    times: usize,
}

/// A SIM7080G as far as the driver can see it.
#[derive(Default)]
struct FakeModem {
    running: bool,
    /// Running, but deaf to AT commands and to PWRKEY. Only a power cycle ends this.
    hung: bool,
    /// The registers of the power chip.
    pmu: Registers,
    gnss_on: bool,
    /// Asked for a position while the antenna had no power.
    searched_deaf: bool,
    socket_open: bool,
    /// The network has dropped the data connection.
    data_lost: bool,
    faults: Vec<Fault>,
    key_down_at: Option<Instant>,
    /// Bytes on their way to the driver.
    to_driver: VecDeque<u8>,
    line: Vec<u8>,
    /// How long a CASEND takes to ask for its payload.
    prompt_delay: Duration,
    /// Payload bytes a CASEND still expects, and when it asks for them.
    input: Option<(usize, Instant)>,
    /// Payload bytes sent to the relay.
    sent: Vec<u8>,
}

/// How long `AT+CASEND` waits for its payload after the prompt when the command names no time.
const INPUT_TIME: Duration = Duration::from_secs(5);

struct Registers([u8; 256]);

impl Default for Registers {
    /// The chip answers with its ID, and DC3, the modem's supply, is on.
    fn default() -> Self {
        let mut registers = [0; 256];
        registers[usize::from(axp2101::reg::CHIP_ID)] = axp2101::EXPECTED_CHIP_ID;
        registers[DCDC_ONOFF] = DC3_ON;
        Self(registers)
    }
}

const DCDC_ONOFF: usize = 0x80;
const DC3_ON: u8 = 1 << 2;
const LDO_ONOFF_0: usize = 0x90;
const BLDO2_VOLT: usize = 0x97;
/// 0.5 V and 28 steps of 100 mV.
const BLDO2_3V3: u8 = 28;

impl FakeModem {
    fn has_supply(&self) -> bool {
        self.pmu.0[DCDC_ONOFF] & DC3_ON != 0
    }

    fn antenna_on(&self) -> bool {
        self.pmu.0[LDO_ONOFF_0] & axp2101::BLDO2_ENABLE != 0 && self.pmu.0[BLDO2_VOLT] == BLDO2_3V3
    }

    fn write_pmu(&mut self, register: u8, value: u8) {
        self.pmu.0[usize::from(register)] = value;
        if !self.has_supply() {
            self.running = false;
            self.hung = false;
            self.gnss_on = false;
            self.socket_open = false;
        }
    }

    fn fault(&mut self, prefix: &'static str, reply: Option<&'static str>, times: usize) {
        self.faults.push(Fault {
            prefix,
            reply,
            times,
        });
    }

    fn receive(&mut self, byte: u8) {
        if !self.running || self.hung {
            return;
        }
        if let Some((left, prompt_at)) = self.input {
            if Instant::now() < prompt_at + INPUT_TIME {
                self.sent.push(byte);
                self.input = Some((left - 1, prompt_at));
                if left == 1 {
                    self.input = None;
                    self.to_driver.extend(b"\r\nOK\r\n");
                }
                return;
            }
            self.input = None;
        }
        self.line.push(byte);
        if self.line.ends_with(b"\r\n") {
            let line = std::mem::take(&mut self.line);
            self.command(std::str::from_utf8(&line).unwrap().trim_end());
        }
    }

    fn command(&mut self, cmd: &str) {
        self.searched_deaf |= cmd == "AT+CGNSINF" && !self.antenna_on();
        let fault = self
            .faults
            .iter_mut()
            .find(|f| f.times > 0 && cmd.starts_with(f.prefix));
        if let Some(fault) = fault {
            fault.times -= 1;
            match fault.reply {
                Some(reply) => self.to_driver.extend(reply.bytes()),
                None => drop(self.normal_reply(cmd)),
            }
            return;
        }
        let reply = self.normal_reply(cmd);
        self.to_driver.extend(reply.bytes());
    }

    /// Carries out `cmd` and gives its reply.
    fn normal_reply(&mut self, cmd: &str) -> &'static str {
        match cmd {
            "AT+CGNSPWR=1" => self.gnss_on = true,
            "AT+CGNSPWR=0" => self.gnss_on = false,
            "AT+CACLOSE=0" | "AT+CNACT=0,0" => self.socket_open = false,
            "AT+CPOWD=1" => self.running = false,
            _ if cmd.starts_with("AT+CAOPEN=") => self.socket_open = true,
            _ => {}
        }
        if let Some(len) = cmd.strip_prefix("AT+CASEND=0,") {
            self.input = Some((len.parse().unwrap(), Instant::now() + self.prompt_delay));
        }
        match cmd {
            "AT+CPOWD=1" => "\r\nNORMAL POWER DOWN\r\n",
            "AT+CPIN?" => "\r\n+CPIN: READY\r\n\r\nOK\r\n",
            // LTE and GNSS share the radio.
            "AT+CGATT?" if self.gnss_on => "\r\n+CGATT: 0\r\n\r\nOK\r\n",
            "AT+CGATT?" => "\r\n+CGATT: 1\r\n\r\nOK\r\n",
            "AT+CNACT?" if self.data_lost => "\r\n+CNACT: 0,0,\"0.0.0.0\"\r\n\r\nOK\r\n",
            "AT+CNACT?" => "\r\n+CNACT: 0,1,\"10.0.0.2\"\r\n\r\nOK\r\n",
            _ if cmd.starts_with("AT+CAOPEN=") => "\r\n+CAOPEN: 0,0\r\n\r\nOK\r\n",
            _ if cmd.starts_with("AT+CASEND=") => "\r\n>",
            _ if cmd.starts_with("AT+CARECV=") && self.data_lost => "\r\nERROR\r\n",
            _ if cmd.starts_with("AT+CARECV=") => "\r\n+CARECV: 0\r\n\r\nOK\r\n",
            _ => "\r\nOK\r\n",
        }
    }

    /// Working on a CASEND: it says nothing until the prompt.
    fn is_busy(&self) -> bool {
        self.input
            .is_some_and(|(_, prompt_at)| Instant::now() < prompt_at)
    }

    /// PWRKEY held for 1 s or more switches the module on, or off if it runs.
    fn key(&mut self, down: bool) {
        if down {
            self.key_down_at = Some(Instant::now());
        } else if let Some(at) = self.key_down_at.take() {
            let heard = self.has_supply() && !self.hung;
            if heard && at.elapsed() >= Duration::from_secs(1) {
                self.running = !self.running;
            }
        }
    }
}

type Shared = Rc<RefCell<FakeModem>>;

struct Uart(Shared);

impl ErrorType for Uart {
    type Error = ErrorKind;
}

impl Read for Uart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        poll_fn(|_| {
            let mut modem = self.0.borrow_mut();
            if modem.is_busy() {
                return Poll::Pending;
            }
            let waiting = &mut modem.to_driver;
            let n = waiting.len().min(buf.len());
            for (to, byte) in buf.iter_mut().zip(waiting.drain(..n)) {
                *to = byte;
            }
            if n == 0 {
                return Poll::Pending;
            }
            Poll::Ready(Ok(n))
        })
        .await
    }
}

impl Write for Uart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        let mut modem = self.0.borrow_mut();
        buf.iter().for_each(|b| modem.receive(*b));
        Ok(buf.len())
    }

    async fn flush(&mut self) -> Result<(), ErrorKind> {
        Ok(())
    }
}

struct Pmu(Shared);

impl embedded_hal_async::i2c::ErrorType for Pmu {
    type Error = embedded_hal_async::i2c::ErrorKind;
}

impl I2c for Pmu {
    async fn transaction(
        &mut self,
        _address: u8,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        let mut modem = self.0.borrow_mut();
        let mut register = 0;
        for operation in operations {
            match operation {
                Operation::Write([r]) => register = *r,
                Operation::Write([r, value]) => modem.write_pmu(*r, *value),
                Operation::Write(_) => unreachable!("one register at a time"),
                Operation::Read(buf) => buf[0] = modem.pmu.0[usize::from(register)],
            }
        }
        Ok(())
    }
}

/// An output pin that reports each level to `on_level`.
struct Pin<F: FnMut(bool)>(F);

impl<F: FnMut(bool)> embedded_hal::digital::ErrorType for Pin<F> {
    type Error = std::convert::Infallible;
}

impl<F: FnMut(bool)> OutputPin for Pin<F> {
    fn set_low(&mut self) -> Result<(), Self::Error> {
        (self.0)(false);
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Self::Error> {
        (self.0)(true);
        Ok(())
    }
}

/// The driver on a new fake modem. The tests share one simulated clock, so each holds the lock.
fn driver() -> (MutexGuard<'static, ()>, Shared, impl CellularModem) {
    concrete_driver()
}

type Driver<P, D> = Sim7080g<'static, Uart, P, D, Pmu>;

fn concrete_driver() -> (
    MutexGuard<'static, ()>,
    Shared,
    Driver<impl OutputPin, impl OutputPin>,
) {
    static CLOCK: Mutex<()> = Mutex::new(());
    let clock = CLOCK.lock().unwrap_or_else(|e| e.into_inner());
    let modem = Shared::default();
    let key = modem.clone();
    let driver = Sim7080g::new(
        Uart(modem.clone()),
        Pin(move |down| key.borrow_mut().key(down)),
        Pin(|_| {}),
        Axp2101::new_with_addr(Pmu(modem.clone()), AXP2101_ADDR),
        ModemConfig {
            apn: "test",
            relay_host: "relay.test",
            relay_port: 1,
            timing: ModemTimingConfig::default_config(),
        },
    );
    (clock, modem, driver)
}

/// Runs `fut` to its end, moving the simulated clock on 1 ms whenever it waits.
fn run<F: Future>(fut: F) -> F::Output {
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return out;
        }
        MockDriver::get().advance(Duration::from_millis(1));
    }
}

#[test]
fn a_modem_that_is_off_is_switched_on() {
    let (_clock, modem, mut driver) = driver();
    assert_eq!(run(driver.power_on()), Ok(()));
    assert!(modem.borrow().running);
}

#[test]
fn a_lost_reply_to_the_first_at_does_not_switch_a_running_modem_off() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().running = true;
    modem.borrow_mut().fault("AT", None, 1);
    assert_eq!(run(driver.power_on()), Ok(()));
}

#[test]
fn a_receiver_left_on_across_an_esp32_reset_does_not_block_lte() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().running = true;
    modem.borrow_mut().gnss_on = true;
    assert_eq!(run(driver.power_on()), Ok(()));
}

#[test]
fn the_antenna_has_power_only_during_a_search() {
    let (_clock, modem, mut driver) = driver();
    // Left on by a reset during a search.
    modem.borrow_mut().pmu.0[LDO_ONOFF_0] = 0xFF;
    run(driver.power_on()).unwrap();
    assert!(!modem.borrow().antenna_on());

    // Once with the modem on for LTE, once from off.
    for _ in 0..2 {
        assert_eq!(run(driver.acquire_gnss_fix(3_000)), Ok(None));
        assert!(!modem.borrow().searched_deaf);
        assert!(!modem.borrow().antenna_on());
        run(driver.power_off()).unwrap();
    }

    modem
        .borrow_mut()
        .fault("AT+CGNSPWR=1", Some("\r\nERROR\r\n"), 1);
    assert!(run(driver.acquire_gnss_fix(3_000)).is_err());
    assert!(!modem.borrow().antenna_on());
}

#[test]
fn lte_comes_back_when_the_reply_to_gnss_on_is_lost() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().fault("AT+CGNSPWR=1", None, 1);
    assert!(run(driver.acquire_gnss_fix(1_000)).is_err());
    assert!(modem.borrow().socket_open);
}

#[test]
fn lte_comes_back_when_gnss_off_fails_once() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    let error = Some("\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CGNSPWR=0", error, 1);
    assert_eq!(run(driver.acquire_gnss_fix(1_000)), Ok(None));
    assert!(modem.borrow().socket_open);
}

#[test]
fn a_hung_modem_is_power_cycled() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().running = true;
    modem.borrow_mut().hung = true;
    assert!(run(driver.power_on()).is_err());
    assert_eq!(run(driver.power_on()), Ok(()));
}

#[test]
fn power_off_is_repeated_when_it_is_not_confirmed() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().fault("AT+CPOWD=1", Some(""), 1);
    assert_eq!(run(driver.power_off()), Ok(()));
    assert!(!modem.borrow().running);
    assert!(modem.borrow().has_supply());
}

#[test]
fn a_modem_that_does_not_switch_itself_off_loses_its_supply() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().hung = true;
    assert_eq!(run(driver.power_off()), Ok(()));
    assert!(!modem.borrow().running);
    assert_eq!(run(driver.power_on()), Ok(()));
}

#[test]
fn a_failed_power_chip_setup_does_not_keep_the_modem_off() {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().write_pmu(axp2101::reg::CHIP_ID, 0);
    modem.borrow_mut().write_pmu(axp2101::reg::DCDC_ONOFF, 0);
    assert_eq!(run(driver.power_on()), Ok(()));
}

/// What `power_on` of a running modem gives when it answers the first `times` questions about the
/// SIM with `reply`, whether that means that there is no SIM, and how long it took.
fn power_on_with_sim_reply(reply: &'static str, times: usize) -> (bool, bool, Duration) {
    let (_clock, modem, mut driver) = driver();
    modem.borrow_mut().running = true;
    modem.borrow_mut().fault("AT+CPIN?", Some(reply), times);
    let started = Instant::now();
    let is_on = run(driver.power_on()).is_ok();
    (is_on, driver.no_sim(), started.elapsed())
}

#[test]
fn a_missing_sim_is_reported_soon_and_a_slow_one_is_waited_for() {
    const NOT_INSERTED: &str = "\r\n+CME ERROR: 10\r\n";
    const BUSY: &str = "\r\n+CME ERROR: 14\r\n";
    const WANTS_PIN: &str = "\r\n+CPIN: SIM PIN\r\n\r\nOK\r\n";

    let (is_on, no_sim, took) = power_on_with_sim_reply(NOT_INSERTED, usize::MAX);
    assert!(!is_on && no_sim);
    assert!(took < Duration::from_secs(8), "{took:?}");

    for never_ready in [BUSY, WANTS_PIN] {
        let (is_on, no_sim, took) = power_on_with_sim_reply(never_ready, usize::MAX);
        assert!(!is_on && !no_sim, "{never_ready}");
        assert!(took >= Duration::from_secs(20), "{took:?}");
    }
    for late in [NOT_INSERTED, BUSY] {
        let (is_on, no_sim, _) = power_on_with_sim_reply(late, 3);
        assert!(is_on && !no_sim, "{late}");
    }
}

#[test]
fn a_sim_put_in_later_ends_the_report_of_a_missing_one() {
    let (_clock, modem, mut driver) = driver();
    let not_inserted = Some("\r\n+CME ERROR: 10\r\n");
    modem
        .borrow_mut()
        .fault("AT+CPIN?", not_inserted, usize::MAX);
    assert!(run(driver.power_on()).is_err());
    assert!(driver.no_sim());
    modem.borrow_mut().faults.clear();
    assert_eq!(run(driver.power_on()), Ok(()));
    assert!(!driver.no_sim());
}

/// A position north of the equator and west of Greenwich.
const FIX_REPLY: &str = "\r\n+CGNSINF: 1,1,20260115123456.000,44.647612,-63.580634,25.400,0.00,\
                         0.00,1,,1.2,1.5,0.9,,12,8,,,38,,\r\n\r\nOK\r\n";

/// The position that the driver reports when the modem answers `AT+CGNSINF` with `reply`.
fn position(reply: &'static str) -> Option<GnssFix> {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem
        .borrow_mut()
        .fault("AT+CGNSINF", Some(reply), usize::MAX);
    run(driver.acquire_gnss_fix(3_000)).unwrap()
}

#[test]
fn a_position_keeps_its_signs_its_accuracy_and_its_time() {
    let expected = GnssFix {
        lat_e7: 446_476_120,
        lon_e7: -635_806_340,
        acc_m: 6,
        utc_unix_s: Some(1_768_480_496),
    };
    assert_eq!(position(FIX_REPLY), Some(expected));

    // The sign of less than one degree, and all seven digits. An HDOP of 12.3 is 61 m.
    let south_east = "\r\n+CGNSINF: 1,1,20260115123456.000,-0.1234567,0.5,25.400,0.00,0.00,\
                      1,,12.3,1.5,0.9,,12,8,,,38,,\r\n\r\nOK\r\n";
    let fix = position(south_east).unwrap();
    assert_eq!((fix.lat_e7, fix.lon_e7), (-1_234_567, 5_000_000));
    assert_eq!(fix.acc_m, 61);
}

#[test]
fn a_reply_without_a_fix_gives_no_position() {
    for reply in [
        "\r\n+CGNSINF: 1,0,,,,,,,,,,,,,,,,,,,\r\n\r\nOK\r\n",
        // An old position may still be in it.
        "\r\n+CGNSINF: 1,0,20260115123456.000,44.647612,-63.580634,25.400,0.00,0.00,0,,1.2,1.5,\
         0.9,,12,0,,,,,\r\n\r\nOK\r\n",
        "\r\n+CGNSINF: 1,1,20260115123456.000,,,25.400,0.00,0.00,1,,1.2,1.5,0.9,,12,8,,,38,,\
         \r\n\r\nOK\r\n",
    ] {
        assert_eq!(position(reply), None, "{reply}");
    }
}

#[test]
fn a_datagram_is_sent() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    assert_eq!(run(driver.udp_send(b"datagram")), Ok(()));
    assert_eq!(modem.borrow().sent, b"datagram");
}

#[test]
fn a_datagram_is_sent_when_the_prompt_is_late() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().prompt_delay = Duration::from_secs(3);
    assert_eq!(run(driver.udp_send(b"datagram")), Ok(()));
    assert_eq!(run(driver.udp_recv(&mut [0; 64])), Ok(0));
    assert_eq!(modem.borrow().sent, b"datagram");
}

#[test]
fn a_lost_send_prompt_does_not_turn_the_next_command_into_payload() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().prompt_delay = Duration::from_millis(50);
    modem.borrow_mut().fault("AT+CASEND=", None, 1);
    assert!(run(driver.udp_send(b"datagram")).is_err());
    assert_eq!(run(driver.udp_recv(&mut [0; 64])), Ok(0));
    assert_eq!(modem.borrow().sent, b"");
}

#[test]
fn a_datagram_that_contains_ok_is_received_whole() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    let reply = Some("\r\n+CARECV: 13,a\r\nOK\r\nbinary\r\nOK\r\n");
    modem.borrow_mut().fault("AT+CARECV=", reply, 1);
    let mut buf = [0; 64];
    assert_eq!(run(driver.udp_recv(&mut buf)), Ok(13));
    assert_eq!(&buf[..13], b"a\r\nOK\r\nbinary");
}

/// The main loop waits for it, so the missing end must not take the whole time of the command.
#[test]
fn a_datagram_whose_final_ok_is_lost_is_received_at_once() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    let reply = Some("\r\n+CARECV: 8,datagram");
    modem.borrow_mut().fault("AT+CARECV=", reply, 1);
    let mut buf = [0; 64];
    let started = Instant::now();
    assert_eq!(run(driver.udp_recv(&mut buf)), Ok(8));
    assert_eq!(&buf[..8], b"datagram");
    assert!(started.elapsed() < Duration::from_millis(300));
}

#[test]
fn half_a_datagram_is_a_timeout() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    let reply = Some("\r\n+CARECV: 8,data");
    modem.borrow_mut().fault("AT+CARECV=", reply, 1);
    assert_eq!(run(driver.udp_recv(&mut [0; 64])), Err(HalError::Timeout));
}

#[test]
fn receiving_fails_once_the_data_connection_is_gone() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().data_lost = true;
    assert!(run(driver.udp_recv(&mut [0; 64])).is_err());
}

#[test]
fn a_refused_receive_on_a_live_data_connection_means_no_data() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    let error = Some("\r\nERROR\r\n");
    modem.borrow_mut().fault("AT+CARECV=", error, 1);
    assert_eq!(run(driver.udp_recv(&mut [0; 64])), Ok(0));
}

/// The receive buffer in front of the driver holds 2 KB.
#[test]
fn a_full_receive_buffer_does_not_spoil_the_next_command() {
    let (_clock, modem, mut driver) = driver();
    run(driver.power_on()).unwrap();
    modem.borrow_mut().to_driver.extend([0; 2048]);
    assert_eq!(run(driver.udp_recv(&mut [0; 64])), Ok(0));
}

/// Stands in for `src/wifi_link.rs`, which needs the radio.
mod wifi_link {
    use super::*;

    #[derive(Debug, Clone, Copy)]
    pub enum WifiError {
        NotUp,
        Timeout,
        Dns,
        Send,
    }

    #[derive(Default)]
    pub struct Air {
        pub is_on: Cell<bool>,
        /// Joined, and with an address.
        pub is_up: Cell<bool>,
        /// The name server does not know the relay.
        pub no_relay: Cell<bool>,
        pub sent: Cell<usize>,
    }

    pub struct WifiLink(pub Rc<Air>);

    impl WifiLink {
        pub async fn set_on(&mut self, on: bool) {
            self.0.is_on.set(on);
        }
        pub fn is_up(&self) -> bool {
            self.0.is_up.get()
        }
        pub async fn connect(&mut self, _timeout_ms: u64) -> Result<(), WifiError> {
            if self.0.no_relay.get() {
                return Err(WifiError::Dns);
            }
            Ok(())
        }
        pub async fn udp_send(&mut self, _data: &[u8]) -> Result<(), WifiError> {
            self.0.sent.set(self.0.sent.get() + 1);
            Ok(())
        }
        pub async fn udp_recv(&mut self, _buf: &mut [u8]) -> Result<usize, WifiError> {
            Ok(0)
        }
        pub fn disconnect_socket(&mut self) {}
    }
}

fn dual_link(
    has_cellular: bool,
) -> (
    MutexGuard<'static, ()>,
    Shared,
    Rc<wifi_link::Air>,
    impl CellularModem,
) {
    let (clock, modem, driver) = concrete_driver();
    let air = Rc::<wifi_link::Air>::default();
    let link = DualLink::new(driver, wifi_link::WifiLink(air.clone()), has_cellular);
    (clock, modem, air, link)
}

#[test]
fn without_cellular_no_sim_is_waited_for() {
    let (_clock, modem, _air, mut link) = dual_link(false);
    let began = Instant::now();
    assert!(run(link.power_on()).is_err());
    assert_eq!(began.elapsed().as_millis(), 0);
    assert!(link.no_sim(), "the modem rests at once");
    assert!(!modem.borrow().running);
}

#[test]
fn without_cellular_the_modem_still_finds_the_place() {
    let (_clock, modem, air, mut link) = dual_link(false);
    air.is_up.set(true);
    assert_eq!(run(link.power_on()), Ok(()));
    modem
        .borrow_mut()
        .fault("AT+CGNSINF", Some(FIX_REPLY), usize::MAX);
    assert!(run(link.acquire_gnss_fix(30_000)).unwrap().is_some());
    assert!(!modem.borrow().running, "and it is off again");
    assert_eq!(run(link.udp_send(b"x")), Ok(()));
    assert_eq!(air.sent.get(), 1);
}

#[test]
fn a_modem_left_on_goes_off_once_wifi_carries_the_session() {
    let (_clock, modem, air, mut link) = dual_link(true);
    assert_eq!(run(link.power_on()), Ok(()));
    assert!(modem.borrow().running && link.metered());
    air.is_up.set(true);
    assert!(link.should_switch());
    run(link.release_cellular_data());
    assert_eq!(run(link.power_on()), Ok(()));
    assert!(!modem.borrow().running && !link.metered());
}

#[test]
fn every_return_of_wifi_is_told_once() {
    let (_clock, _modem, air, mut link) = dual_link(false);
    assert!(!link.take_link_up());
    air.is_up.set(true);
    assert!(link.take_link_up());
    assert!(!link.take_link_up());
    assert_eq!(run(link.power_on()), Ok(()));

    // Back before anyone asked for a new session, but seen by the one that was lost.
    air.is_up.set(false);
    assert!(run(link.udp_recv(&mut [0; 8])).is_err());
    air.is_up.set(true);
    assert!(link.take_link_up());

    air.is_up.set(false);
    assert!(!link.take_link_up());
    air.is_up.set(true);
    assert!(link.take_link_up());
}

#[test]
fn wifi_that_does_not_know_the_relay_rests_and_is_then_told_again() {
    let (_clock, _modem, air, mut link) = dual_link(false);
    air.is_up.set(true);
    air.no_relay.set(true);
    assert!(link.take_link_up());
    assert!(run(link.power_on()).is_err());
    assert!(!link.take_link_up());
    air.no_relay.set(false);
    assert!(run(link.power_on()).is_err(), "on hold");
    MockDriver::get().advance(Duration::from_secs(30));
    assert!(link.take_link_up());
    assert_eq!(run(link.power_on()), Ok(()));
}

#[test]
fn switching_wifi_off_ends_its_session() {
    let (_clock, _modem, air, mut link) = dual_link(false);
    run(link.set_wifi(true));
    assert!(air.is_on.get());
    air.is_up.set(true);
    assert_eq!(run(link.power_on()), Ok(()));
    run(link.set_wifi(false));
    assert!(!air.is_on.get());
    assert!(link.metered());
    assert!(run(link.udp_send(b"x")).is_err());
}

/// The router restarts, and the network is there before the internet. A stop may be waiting.
#[test]
fn a_new_wifi_link_ends_the_hold_of_the_last_one() {
    let (_clock, _modem, air, mut link) = dual_link(false);
    air.is_up.set(true);
    assert!(link.take_link_up());
    for _ in 0..2 {
        assert_eq!(run(link.power_on()), Ok(()));
        link.note_session(false);
    }
    assert!(!link.take_link_up());
    air.is_up.set(false);
    assert!(!link.take_link_up());
    air.is_up.set(true);
    assert!(link.take_link_up());
    assert_eq!(run(link.power_on()), Ok(()));
}

#[test]
fn wifi_that_comes_and_goes_without_the_relay_does_not_block_cellular() {
    let (_clock, _modem, air, mut link) = dual_link(true);
    for _ in 0..2 {
        air.is_up.set(true);
        assert!(link.take_link_up());
        assert_eq!(run(link.power_on()), Ok(()));
        assert!(!link.metered());
        link.note_session(false);
        air.is_up.set(false);
        assert!(!link.take_link_up());
    }
    air.is_up.set(true);
    assert!(!link.take_link_up());
    assert_eq!(run(link.power_on()), Ok(()));
    assert!(link.metered());
}

#[test]
fn switching_wifi_off_leaves_a_cellular_session_alone() {
    let (_clock, _modem, _air, mut link) = dual_link(true);
    assert_eq!(run(link.power_on()), Ok(()));
    run(link.set_wifi(false));
    assert!(link.metered());
    assert_eq!(run(link.udp_send(b"x")), Ok(()));
}

#[test]
fn wifi_that_does_not_reach_the_relay_gives_way_to_cellular_for_a_while() {
    let (_clock, _modem, air, mut link) = dual_link(true);
    air.is_up.set(true);
    for _ in 0..2 {
        assert_eq!(run(link.power_on()), Ok(()));
        assert!(!link.metered());
        link.note_session(false);
        assert!(run(link.udp_send(b"x")).is_err());
    }
    assert_eq!(run(link.power_on()), Ok(()));
    assert!(link.metered() && !link.should_switch());
    MockDriver::get().advance(Duration::from_secs(300));
    assert!(link.should_switch());
}
