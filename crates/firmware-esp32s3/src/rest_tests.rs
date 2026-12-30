//! Runs the sleep tests of the console ([`crate::bench_rest`]), between two passes of the main loop.
//! They use the sleep of a parked module ([`Sleeper`]), with KILL held, and a tick after each.

use esp_hal::time::Instant;
use esp_println::println;
use rstart_core::control::Controller;
use rstart_core::{CellularModem, RawInputs};

use crate::bench;
use crate::bench_rest::{print_hang, Plan, RestCommand, Results, MEASURE};
use crate::board::EspBoard;
use crate::config::mono_now_ms;
use crate::rest::{self, Sleeper};
use crate::restarts::LastStart;
use crate::woken::Woken;
use crate::{modem_uart, Modem};

/// After a byte from the console the module stays awake this long, for the command (ms).
const TYPING_MS: u64 = 30_000;
/// The same in a test, which only a whole line ends.
const TYPING_IN_TEST_MS: u64 = 3_000;
/// The rest of a line of the modem has come by then (ms).
const MODEM_LINE_MS: u64 = 200;
/// So often the modem is asked for something, to be woken by its answer.
const QUESTIONS: u32 = 10;
/// Readings averaged before a sleep and after it.
const READINGS: u32 = 16;
/// Every so many sleeps a line shows that the test goes on.
const PROGRESS: u32 = 10_000;

/// Says that the words after it are those of a `rest hang`.
const HANG_TAG: u32 = 0x4841_4E47;

/// The tag, and the RTC timer when `rest hang` went to sleep (ms).
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut HANG: [u32; 2] = [0; 2];

fn keep_hang(words: [u32; 2]) {
    // SAFETY: only the main task calls this module.
    unsafe { (&raw mut HANG).write_volatile(words) }
}

fn rtc_ms(sleeper: &Sleeper) -> u32 {
    sleeper.rtc_time().as_millis() as u32
}

/// At boot: the result of a `rest hang`, if that is what the last start ended with.
pub fn report_hang(sleeper: &Sleeper, last: &LastStart) {
    // SAFETY: as in `keep_hang`.
    let [tag, began_ms] = unsafe { (&raw const HANG).read_volatile() };
    keep_hang([0; 2]);
    if tag == HANG_TAG {
        let after_ms = rtc_ms(sleeper).wrapping_sub(began_ms);
        print_hang(after_ms, last.by_rtc_watchdog, last.sleep_was_marked);
    }
}

/// What the main loop keeps for the console's `rest` commands.
pub struct RestTests {
    pub sleeper: Sleeper,
    /// Whether this start may sleep at all: no earlier sleep failed.
    allowed: bool,
    is_on: bool,
    rested_ms: u64,
    since_ms: u64,
    last: Option<Results>,
}

impl RestTests {
    pub fn new(sleeper: Sleeper, last: &LastStart) -> Self {
        Self {
            sleeper,
            allowed: last.rests.allows_rest(),
            is_on: false,
            rested_ms: 0,
            since_ms: mono_now_ms(),
            last: None,
        }
    }

    /// A rest of the main loop. Someone who types keeps the module awake.
    pub fn rest(&mut self, max_ms: u64) -> Woken {
        if bench::typed_within(TYPING_MS) {
            return Woken::NoSleep;
        }
        let began_ms = mono_now_ms();
        let end = self.sleeper.rest(max_ms);
        self.rested_ms += mono_now_ms() - began_ms;
        if end == Woken::Console {
            bench::note_typed();
            println!(
                "rest: awake for {} s, type the command again",
                TYPING_MS / 1_000
            );
        }
        end
    }

    pub async fn run(&mut self, command: RestCommand, controller: &mut Controller<EspBoard>) {
        if command == RestCommand::Report {
            self.print_state();
            return;
        }
        if command != RestCommand::Allow(false) && !self.is_possible() {
            return;
        }
        match command {
            RestCommand::Report => {}
            RestCommand::Allow(on) => {
                controller.bench_allow_rest(on);
                self.is_on = on;
                (self.rested_ms, self.since_ms) = (0, mono_now_ms());
                self.print_state();
            }
            RestCommand::Probe { secs, modem_off } => {
                self.test(Plan::probe(secs, modem_off), controller).await
            }
            RestCommand::Count => self.test(Plan::COUNT, controller).await,
            RestCommand::Hang => self.hang(controller).await,
        }
    }

    fn is_possible(&self) -> bool {
        if !rest::POSSIBLE {
            println!("rest: refused, this board or build never sleeps");
        } else if !self.allowed {
            println!("rest: refused, an earlier sleep did not end; press RESET first");
        }
        rest::POSSIBLE && self.allowed
    }

    /// The share of time asleep since `rest on`. `None` while that is off.
    pub fn asleep_pct(&self) -> Option<u64> {
        let since_ms = (mono_now_ms() - self.since_ms).max(1);
        self.is_on.then_some(self.rested_ms * 100 / since_ms)
    }

    fn print_state(&self) {
        match self.asleep_pct() {
            Some(pct) => println!("rest: on, asleep {} % of the time since then", pct),
            None => println!("rest: off"),
        }
        if let Some(results) = &self.last {
            results.print();
        }
    }

    async fn hang(&mut self, controller: &mut Controller<EspBoard>) {
        if let Err(why) = controller.bench_before_sleep().await {
            println!("rest: {}", why);
            return;
        }
        println!(
            "rest hang: going to sleep with nothing to end it. The watchdog must restart the module \
             within 20 s; the result comes at the boot"
        );
        keep_hang([HANG_TAG, rtc_ms(&self.sleeper)]);
        let end = self.sleeper.hang();
        keep_hang([0; 2]);
        match end {
            Woken::NoSleep => println!("rest hang: not tested, no sleep began; try again"),
            _ => println!("FAIL: rest hang, the sleep ended by itself: {:?}", end),
        }
        self.let_outputs_go(controller);
    }

    async fn test(&mut self, plan: Plan, controller: &mut Controller<EspBoard>) {
        if let Err(why) = controller.bench_before_sleep().await {
            println!("rest: {}", why);
            return;
        }
        if plan.modem_off {
            let cut = async |modem: &mut Modem| modem.cut_supply().await;
            if controller.bench_modem(cut).await.is_err() {
                println!("rest: the modem could not be switched off");
                self.let_outputs_go(controller);
                return;
            }
        }
        println!(
            "rest: {} sleeps of {} ms. Nothing goes to the relay meanwhile. Enter ends it, twice if \
             needed",
            plan.sleeps, plan.sleep_ms
        );
        if plan.reads_inputs {
            println!("{}", MEASURE);
        }
        let mut results = Results::new(plan);
        if let Err(why) = self.run_sleeps(plan, controller, &mut results).await {
            println!("rest: stopped: {}", why);
        }
        // The driver must ask whether its connection is still there.
        controller
            .bench_modem(async |modem: &mut Modem| modem.note_wake())
            .await;
        self.let_outputs_go(controller);
        results.print();
        self.last = Some(results);
    }

    /// With `rest on` the next rest keeps KILL held anyway.
    fn let_outputs_go(&self, controller: &mut Controller<EspBoard>) {
        controller.bench_allow_rest(self.is_on);
    }

    async fn run_sleeps(
        &mut self,
        plan: Plan,
        controller: &mut Controller<EspBoard>,
        results: &mut Results,
    ) -> Result<(), &'static str> {
        let lines = bench::lines_typed();
        self.compare_clocks(controller, results).await?;
        while results.done() < plan.sleeps {
            if bench::lines_typed() != lines {
                return Err("a line was typed");
            }
            controller.bench_before_sleep().await?;
            let before = plan.reads_inputs.then(|| average(controller));
            let began_ms = mono_now_ms();
            let end = self.sleeper.rest(plan.sleep_ms);
            let slept_ms = mono_now_ms() - began_ms;
            if let Some(before) = before.filter(|_| end != Woken::NoSleep) {
                results.note_readings(before, average(controller));
            }
            if end == Woken::NoSleep && modem_uart::data_waits() {
                // The modem was faster.
                self.hear_modem_out(controller).await?;
                continue;
            }
            results.note_sleep(end, slept_ms);
            match end {
                Woken::Modem => self.hear_modem_out(controller).await?,
                // Only a whole line ends the test: a cable that is pulled wakes the module too.
                Woken::Console => {
                    let began_ms = mono_now_ms();
                    while bench::lines_typed() == lines
                        && mono_now_ms() - began_ms < TYPING_IN_TEST_MS
                    {
                        stay_awake(controller, 100).await?;
                    }
                }
                Woken::Timer | Woken::NoSleep => {}
            }
            if results.done().is_multiple_of(PROGRESS) {
                println!("rest: {} sleeps", results.done());
            }
        }
        self.compare_clocks(controller, results).await?;
        if plan.reads_inputs && !plan.modem_off {
            self.ask_modem(controller, results).await?;
        }
        Ok(())
    }

    /// The bytes that woke the module are lost, and the rest of the line would keep it awake.
    async fn hear_modem_out(
        &mut self,
        controller: &mut Controller<EspBoard>,
    ) -> Result<(), &'static str> {
        stay_awake(controller, MODEM_LINE_MS).await?;
        modem_uart::discard();
        Ok(())
    }

    /// Asks the modem for something and sleeps before the answer comes.
    async fn ask_modem(
        &mut self,
        controller: &mut Controller<EspBoard>,
        results: &mut Results,
    ) -> Result<(), &'static str> {
        let (mut slept, mut woke) = (0, 0);
        for _ in 0..QUESTIONS {
            controller.bench_before_sleep().await?;
            let ask = async |modem: &mut Modem| modem.ask_only().await;
            if controller.bench_modem(ask).await.is_err() {
                return Ok(());
            }
            let end = self.sleeper.rest(1_000);
            // Without a sleep the answer was faster.
            slept += u32::from(end != Woken::NoSleep);
            woke += u32::from(end == Woken::Modem);
            self.hear_modem_out(controller).await?;
        }
        results.note_answers(slept, woke);
        Ok(())
    }

    /// Lets the clock of the sleep and the crystal count the same second.
    async fn compare_clocks(
        &mut self,
        controller: &mut Controller<EspBoard>,
        results: &mut Results,
    ) -> Result<(), &'static str> {
        let (rtc, crystal) = (self.sleeper.rtc_time(), Instant::now());
        stay_awake(controller, 1_000).await?;
        let rtc = self.sleeper.rtc_time() - rtc;
        results.note_clock(rtc.as_micros(), crystal.elapsed().as_micros());
        Ok(())
    }
}

async fn stay_awake(controller: &mut Controller<EspBoard>, ms: u64) -> Result<(), &'static str> {
    let began_ms = mono_now_ms();
    while mono_now_ms() - began_ms < ms {
        controller.bench_before_sleep().await?;
        controller.car.idle().await;
    }
    Ok(())
}

fn average(controller: &mut Controller<EspBoard>) -> RawInputs {
    let mut sums = [0u32; 3];
    for _ in 0..READINGS {
        let raw = controller.bench_read_inputs();
        for (sum, mv) in sums
            .iter_mut()
            .zip([raw.start_mv, raw.brake_mv, raw.vbat_mv])
        {
            *sum += u32::from(mv);
        }
    }
    let [start_mv, brake_mv, vbat_mv] = sums.map(|sum| (sum / READINGS) as u16);
    RawInputs {
        start_mv,
        brake_mv,
        vbat_mv,
    }
}
