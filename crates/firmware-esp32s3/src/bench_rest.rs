//! What the sleep tests of the console are, and how their results are judged. They run in
//! [`crate::rest_tests`].

use esp_println::println;
use rstart_core::RawInputs;

use crate::woken::Woken;

/// How long `rest probe` runs (ms).
const PROBE_MS: u64 = 10 * 60 * 1_000;
/// `rest count` sleeps this often, for [`COUNT_SLEEP_MS`].
const COUNT: u32 = 120_000;
const COUNT_SLEEP_MS: u64 = 20;
/// The most that START and brake may read differently after a sleep (mV at the pin).
const READING_MAX_MV: u16 = 5;
/// The same for the battery, whose levels need 0.03 V: there this is ten times as much.
const BATTERY_MAX_MV: u16 = 3;
/// The most that the clock may be wrong by in a sleep (tenths of a percent).
const CLOCK_MAX_PERMILLE: u32 = 50;
/// A module that does not wake must have restarted by then (ms).
const RESTART_MAX_MS: u32 = 20_000;

/// `rest ...` on the console.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RestCommand {
    /// `rest`
    Report,
    /// `rest on` (`true`) / `rest off` (`false`)
    Allow(bool),
    /// `rest probe <s>`, or `rest probe <s> off` with the modem switched off.
    Probe {
        secs: u8,
        modem_off: bool,
    },
    Count,
    Hang,
}

/// Parses what follows `rest`.
pub fn parse<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<RestCommand> {
    let words = [words.next(), words.next(), words.next(), words.next()];
    Some(match words {
        [None, ..] => RestCommand::Report,
        [Some("on"), None, ..] => RestCommand::Allow(true),
        [Some("off"), None, ..] => RestCommand::Allow(false),
        [Some("count"), None, ..] => RestCommand::Count,
        [Some("hang"), None, ..] => RestCommand::Hang,
        [Some("probe"), Some(secs), off @ (None | Some("off")), None] => RestCommand::Probe {
            secs: secs.parse().ok().filter(|secs| (1..=5).contains(secs))?,
            modem_off: off.is_some(),
        },
        _ => return None,
    })
}

/// How often and for how long a test sleeps.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub sleep_ms: u64,
    pub sleeps: u32,
    /// The inputs are read around each sleep. That takes longer than a short sleep.
    pub reads_inputs: bool,
    pub modem_off: bool,
}

impl Plan {
    pub const COUNT: Self = Self {
        sleep_ms: COUNT_SLEEP_MS,
        sleeps: COUNT,
        reads_inputs: false,
        modem_off: false,
    };

    pub const fn probe(secs: u8, modem_off: bool) -> Self {
        let sleep_ms = secs as u64 * 1_000;
        Self {
            sleep_ms,
            sleeps: (PROBE_MS / sleep_ms) as u32,
            reads_inputs: true,
            modem_off,
        }
    }
}

/// What a test found.
#[derive(Copy, Clone, Debug)]
pub struct Results {
    plan: Plan,
    by_timer: u32,
    /// Ended by the timer, as it seems, but long before its time.
    cut_short: u32,
    by_modem: u32,
    by_console: u32,
    refused: u32,
    /// The largest difference of each input, before a sleep and after it.
    differences: RawInputs,
    clock_permille: Option<u32>,
    /// Of how many answers of the modem how many ended the sleep that waited for them.
    answers: Option<(u32, u32)>,
}

impl Results {
    pub const fn new(plan: Plan) -> Self {
        Self {
            plan,
            by_timer: 0,
            cut_short: 0,
            by_modem: 0,
            by_console: 0,
            refused: 0,
            differences: RawInputs {
                start_mv: 0,
                brake_mv: 0,
                vbat_mv: 0,
            },
            clock_permille: None,
            answers: None,
        }
    }

    pub fn note_sleep(&mut self, end: Woken, slept_ms: u64) {
        let count = match end {
            Woken::Timer if slept_ms * 2 < self.plan.sleep_ms => &mut self.cut_short,
            Woken::Timer => &mut self.by_timer,
            Woken::Modem => &mut self.by_modem,
            Woken::Console => &mut self.by_console,
            Woken::NoSleep => &mut self.refused,
        };
        *count += 1;
    }

    pub const fn done(&self) -> u32 {
        self.by_timer + self.cut_short + self.by_modem + self.by_console + self.refused
    }

    /// Every sleep took place, and most of them lasted until the timer.
    const fn sleeps_ok(&self) -> bool {
        self.refused == 0 && self.cut_short == 0 && self.by_timer * 2 >= self.done()
    }

    pub fn note_readings(&mut self, before: RawInputs, after: RawInputs) {
        let worst = |so_far: &mut u16, a: u16, b: u16| *so_far = a.abs_diff(b).max(*so_far);
        let worst_of = &mut self.differences;
        worst(&mut worst_of.start_mv, before.start_mv, after.start_mv);
        worst(&mut worst_of.brake_mv, before.brake_mv, after.brake_mv);
        worst(&mut worst_of.vbat_mv, before.vbat_mv, after.vbat_mv);
    }

    /// The same time by the clock of the sleep and by the crystal, both awake.
    pub fn note_clock(&mut self, rtc_us: u64, crystal_us: u64) {
        let permille = rtc_us.abs_diff(crystal_us) * 1_000 / crystal_us.max(1);
        self.clock_permille = self.clock_permille.max(Some(permille as u32));
    }

    /// The module slept `slept` times before an answer of the modem came, and `woke` of them ended
    /// the sleep.
    pub fn note_answers(&mut self, slept: u32, woke: u32) {
        self.answers = (slept > 0).then_some((slept, woke));
    }

    fn readings_ok(&self) -> bool {
        let RawInputs {
            start_mv,
            brake_mv,
            vbat_mv,
        } = self.differences;
        start_mv.max(brake_mv) <= READING_MAX_MV && vbat_mv <= BATTERY_MAX_MV
    }

    pub fn print(&self) {
        let plan = self.plan;
        println!("--- rest ---");
        println!(
            "{} of {} sleeps of {} ms: {} ended by the timer, {} long before their time, {} by the modem, {} by the console, {} refused",
            self.done(),
            plan.sleeps,
            plan.sleep_ms,
            self.by_timer,
            self.cut_short,
            self.by_modem,
            self.by_console,
            self.refused
        );
        if self.done() < plan.sleeps {
            println!("NOT COMPLETE: stopped early, so the lines below judge only a part");
        } else {
            println!(
                "{}: every sleep began, and most lasted until the timer",
                verdict(self.sleeps_ok())
            );
        }
        if self.done() == self.refused {
            println!("not tested: anything around a sleep, because none began");
            println!("--- end ---");
            return;
        }
        if plan.reads_inputs {
            let RawInputs {
                start_mv,
                brake_mv,
                vbat_mv,
            } = self.differences;
            println!(
                "{}: readings changed by at most: start {} mV, brake {} mV, battery {} mV (limits {}, {} and {} mV, no pin may be open)",
                verdict(self.readings_ok()),
                start_mv,
                brake_mv,
                vbat_mv,
                READING_MAX_MV,
                READING_MAX_MV,
                BATTERY_MAX_MV
            );
        }
        if plan.modem_off {
            println!(
                "{}: {} wakes by the serial line of the modem, which is off",
                verdict(self.by_modem == 0),
                self.by_modem
            );
        }
        match self.answers {
            Some((slept, woke)) => println!(
                "{}: {} of {} answers of the modem ended a sleep",
                verdict(woke == slept),
                woke,
                slept
            ),
            None => println!("not tested: a wake by the modem (it is off, or this is rest count)"),
        }
        if let Some(permille) = self.clock_permille {
            println!(
                "{}: the clock of the sleep is {}.{} % off (limit {} %)",
                verdict(permille < CLOCK_MAX_PERMILLE),
                permille / 10,
                permille % 10,
                CLOCK_MAX_PERMILLE / 10
            );
        }
        println!("--- end ---");
    }
}

fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}

/// What the board cannot see itself, for the time of a probe.
pub const MEASURE: &str = "measure during the test: the 12 V current (5.5 mA or less with the \
modem off); GPIO 4 (KILL) and GPIO 45 at 0 V, GPIO 39 at 3.3 V, GPIO 21 at 0 V with the modem off \
and at 3.3 V with it on";

/// Printed at the boot after `rest hang`, which was `after_ms` before.
pub fn print_hang(after_ms: u32, by_watchdog: bool, word_kept: bool) {
    println!(
        "{}: rest hang, running again {}.{} s after the sleep began (limit {} s)",
        verdict(by_watchdog && after_ms < RESTART_MAX_MS),
        after_ms / 1_000,
        after_ms % 1_000 / 100,
        RESTART_MAX_MS / 1_000
    );
    println!(
        "{}: ended by the RTC watchdog, and by nothing else",
        verdict(by_watchdog)
    );
    println!("{}: the mark in RTC memory was kept", verdict(word_kept));
    println!(
        "you measured: no output came on in the sleep, at the restart or after it. Rest stays \
         off now: press RESET before the next rest test"
    );
}
