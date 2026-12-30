//! The [`Car`] with fake drivers, in driven time. The files beside this one test the rest.

extern crate std;

use core::fmt::Arguments;
use core::future::pending;
use core::ops::Range;
use core::pin::pin;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;
use std::vec;
use std::vec::Vec;

use embassy_futures::block_on;
use embassy_futures::select::{select, Either};
use embassy_futures::yield_now;
use embedded_storage_async::nor_flash::{ErrorType, MultiwriteNorFlash, NorFlash, ReadNorFlash};
use rstart_proto::{AlertEvent, CommandOutcome, FaultCode, IdleOutcome, LockState, RefusalReason};

use super::*;
use crate::clock::uptime_ms;
use crate::hal::*;
use crate::inputs::InputFilter;
use crate::offline_log::MEM_FLASH_PAGE;
use crate::testing::{fix, MockRng, TestClock};
use crate::{
    CanProfileConfig, DataBudgetGovernor, DriveMonitor, FlashPersistence, FobCommand,
    IgnitionConfig, IgnitionState, IgnitionSupervisor, MemFlash, MemFlashError, PersistentState,
    StateStore, TripQueue, VbatCalibration, VehicleCanState, WallClock,
};

mod boot;
mod commands;
mod controller;
mod journal;
mod module;
mod place;
mod power;
mod power_loss;
mod relay_link;
mod rest;
mod saves;
mod sending;
mod updates;
mod wifi;

const TICK_MS: u64 = 5;
const SELF_TEST_MS: u64 = 3_000;
/// The brake filter, one tick, and the reading that began just before the press.
const KILL_WITHIN_MS: u64 = 30;
/// A wait begins up to one period after the last tick, and its own first tick is due one later.
const LONGEST_GAP_MS: u64 = 3 * TICK_MS;
/// Fuel level of the last boot (`0.5%` units).
const FUEL_PCT_X2: u8 = 140;
const RESTING_MV: u16 = 12_600;
const CHARGING_MV: u16 = 14_200;
/// How long the CAN driver waits for an acknowledgement.
const SEND_TIMEOUT_MS: u64 = 20;
/// How long the CPU stops for one page.
const PAGE_ERASE_MS: u64 = 40;
/// As large as `sec_store` in the firmware's partition table.
const SEC_STORE: Range<u32> = 0..8 * MEM_FLASH_PAGE as u32;
/// The log's alerts and records, as small as they can be.
const LOG: [Range<u32>; 2] = [
    SEC_STORE.end..SEC_STORE.end + 2 * MEM_FLASH_PAGE as u32,
    SEC_STORE.end + 2 * MEM_FLASH_PAGE as u32..SEC_STORE.end + 4 * MEM_FLASH_PAGE as u32,
];

/// The time when every test begins.
const BEGIN_UNIX_S: u32 = 1_800_000_000;

/// The module's surroundings. The drivers of [`TestBoard`] are handles to it.
#[derive(Default)]
struct World {
    clock: TestClock,
    /// The time when this boot began.
    boot_unix_s: Cell<u32>,
    outputs: Cell<OutputMask>,
    /// Every fob button that was pressed.
    presses: RefCell<Vec<OutputMask>>,
    killed_at_ms: Cell<Option<u64>>,
    self_tests: Cell<u32>,
    /// The next probe finds an expander that lost its settings.
    expander_was_reset: Cell<bool>,
    /// KILL holds the expander in reset for a rest.
    reset_held: Cell<bool>,
    /// How long the expander is silent after that.
    expander_silent_ms: Cell<u64>,
    expander_up_at_ms: Cell<u64>,
    /// Every rest: when it began and when it ended.
    rests: RefCell<Vec<(u64, u64)>>,
    /// How long the expander takes to answer a probe.
    probe_ms: Cell<u64>,
    /// The pedal is pressed from the first of these times to the second.
    brake: Cell<(u64, u64)>,
    vbat_mv: Cell<u16>,
    /// What the engine computer answers. `None` while it is off: then no request is answered.
    rpm: Cell<Option<u16>>,
    speed_kmh: Cell<u8>,
    coolant_c: Cell<u8>,
    /// The byte of the fuel level. The engine computer does not tell it while it is 0.
    fuel: Cell<u8>,
    /// The START contact is welded.
    start_stuck: Cell<bool>,
    can_on: Cell<bool>,
    /// The engine bus is unplugged: nobody acknowledges a request.
    can_unplugged: Cell<bool>,
    /// Every request sent on HS-CAN.
    requests: RefCell<Vec<[u8; 8]>>,
    frames: RefCell<VecDeque<(CanBusId, CanFrame)>>,
    aux_on: Cell<bool>,
    aux_writes: Cell<u32>,
    fed_at_ms: Cell<u64>,
    longest_unfed_ms: Cell<u64>,
    /// The bench holds an output on.
    bench_output: Cell<bool>,
    /// The bench wants CAN on.
    wants_can: Cell<bool>,
    /// Something was switched off on the bench since its outputs were last ended.
    bench_cancelled: Cell<bool>,
    /// The alerts the hooks were told of.
    alerts: RefCell<Vec<AlertEvent>>,
    /// The next tick raises this alert.
    tick_alert: Cell<Option<AlertEvent>>,
    /// The `in_guard` of every tick the hooks were told of.
    in_guard: RefCell<Vec<bool>>,
    /// The supervisor's `outputs_busy` at the end of the last tick.
    outputs_busy: Cell<bool>,
    /// The content of the flash, which survives a power loss.
    flash: RefCell<Vec<u8>>,
    /// How many more writes to flash work. The next is torn, and so is every one after it.
    flash_fails_after: Cell<Option<u32>>,
    /// The flash just before and just after the first of those that failed. A module without power
    /// writes nothing after it.
    at_power_loss: RefCell<Option<[Vec<u8>; 2]>>,
    flash_writes: Cell<u32>,
    /// How long the CPU stops for one write.
    flash_write_ms: Cell<u64>,
    /// How many more reads from flash work before one fails. Those after it work again.
    flash_read_fails_after: Cell<Option<u32>>,
}

/// How long a fob output must wait after the bench output has ended.
const BENCH_WAIT_MS: u64 = 400;

impl World {
    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    fn expander_answers(&self) -> bool {
        !self.reset_held.get() && self.now_ms() >= self.expander_up_at_ms.get()
    }

    /// The module sleeps, and no tick runs, until `is_woken` or for `max_ms`, which S2 limits to 5 s.
    async fn rest(&self, max_ms: u64, is_woken: impl Fn() -> bool) {
        const STEP_MS: u64 = 50;
        assert!((20..=5_000).contains(&max_ms), "{max_ms}");
        assert!(self.reset_held.get() && !self.can_on.get());
        self.check_outputs();
        let (from_ms, ticks) = (self.now_ms(), self.in_guard.borrow().len());
        while !is_woken() && self.now_ms() < from_ms + max_ms {
            let left_ms = from_ms + max_ms - self.now_ms();
            self.clock.advance(left_ms.min(STEP_MS));
            yield_now().await;
        }
        assert_eq!(self.in_guard.borrow().len(), ticks);
        self.rests.borrow_mut().push((from_ms, self.now_ms()));
        self.fed_at_ms.set(self.now_ms());
    }

    fn unix_s(&self) -> u32 {
        self.boot_unix_s.get() + (uptime_ms(self.now_ms()) / 1_000) as u32
    }

    /// The pedal goes down in `after_ms` and up again `held_ms` later. Returns when it goes down.
    fn press_brake(&self, after_ms: u64, held_ms: u64) -> u64 {
        let from_ms = self.now_ms() + after_ms;
        self.brake.set((from_ms, from_ms + held_ms));
        from_ms
    }

    /// How often the car says that the key is on.
    const KEY_ON_EVERY_MS: u64 = 100;

    fn begin_drive(&self, speed_kmh: u8) {
        self.vbat_mv.set(CHARGING_MV);
        self.rpm.set(Some(2_000));
        self.speed_kmh.set(speed_kmh);
    }

    fn send_key_on(&self) {
        let [rpm_high, rpm_low] = (4 * self.rpm.get().unwrap_or(0)).to_be_bytes();
        let key_on = CanFrame {
            id: CanProfileConfig::default_config().hs_id_key_on,
            dlc: 8,
            data: [rpm_high, rpm_low, 0, 0, 0, 0, 0, 0],
        };
        self.frames.borrow_mut().push_back((CanBusId::Hs, key_on));
    }

    fn end_drive(&self) {
        self.vbat_mv.set(RESTING_MV);
        self.rpm.set(None);
        self.speed_kmh.set(0);
    }

    /// The owner drives on the key for `ms`, while the module does something else.
    async fn drive_on_key(&self, speed_kmh: u8, ms: u64) {
        self.begin_drive(speed_kmh);
        for _ in 0..ms / Self::KEY_ON_EVERY_MS {
            self.send_key_on();
            self.clock.sleep_ms(Self::KEY_ON_EVERY_MS).await;
        }
        self.end_drive();
    }

    /// A write to flash stops the CPU: no output may be on or wait to come on.
    fn check_outputs(&self) {
        let output_on = self.outputs.get() != OutputMask::NONE || self.bench_output.get();
        assert!(
            !output_on && !self.outputs_busy.get(),
            "flash written with an output on"
        );
    }

    /// The flash for one write.
    fn flash_to_write<'a>(&self, content: &'a mut [u8]) -> MemFlash<'a> {
        self.check_outputs();
        self.flash_writes.set(self.flash_writes.get() + 1);
        let mut flash = MemFlash::new(content);
        let left = self.flash_fails_after.get();
        if left == Some(0) {
            flash.fail_after(0);
        }
        self.flash_fails_after
            .set(left.map(|n| n.saturating_sub(1)));
        flash
    }
}

type Handle = Rc<World>;

impl RelayOutputs for Handle {
    async fn set_outputs(&mut self, mask: OutputMask) -> Result<(), HalError> {
        assert_eq!(mask.validate_invariants(), Ok(()), "{mask:?}");
        if !self.expander_answers() {
            return Err(HalError::BusFault);
        }
        let button = mask & OutputMask::FOB;
        let bench_output = self.bench_output.get();
        assert!(button == OutputMask::NONE || !bench_output, "two outputs");
        if button != OutputMask::NONE && !self.outputs.get().contains(button) {
            self.presses.borrow_mut().push(button);
        }
        if mask.contains(OutputMask::START) {
            // The engine catches at once.
            self.rpm.set(Some(900));
        } else if mask.contains(OutputMask::RUN) && self.rpm.get().is_none() {
            self.rpm.set(Some(0));
        }
        self.outputs.set(mask);
        Ok(())
    }

    async fn force_hardware_reset(&mut self) {
        self.outputs.set(OutputMask::NONE);
        self.rpm.set(None);
        self.killed_at_ms.set(Some(self.now_ms()));
    }

    fn hold_reset(&mut self, hold: bool) {
        self.reset_held.set(hold);
        if hold {
            self.outputs.set(OutputMask::NONE);
            self.aux_on.set(false);
        } else {
            let up_at_ms = self.now_ms().saturating_add(self.expander_silent_ms.get());
            self.expander_up_at_ms.set(up_at_ms);
        }
    }

    async fn probe(&mut self) -> Result<(), HalError> {
        assert!(!self.reset_held.get(), "probed in a rest");
        self.clock.sleep_ms(self.probe_ms.get()).await;
        if !self.expander_answers() {
            return Err(HalError::BusFault);
        }
        if self.expander_was_reset.take() {
            return Err(HalError::OutputsReset);
        }
        Ok(())
    }

    async fn fail_safe_self_test(&mut self) -> Result<(), SelfTestFailure> {
        self.clock.sleep_ms(SELF_TEST_MS).await;
        self.self_tests.set(self.self_tests.get() + 1);
        Ok(())
    }

    fn is_aux_on(&self) -> bool {
        self.aux_on.get()
    }

    async fn set_aux_power(&mut self, on: bool) -> Result<(), HalError> {
        if !self.expander_answers() {
            return Err(HalError::BusFault);
        }
        self.aux_on.set(on);
        self.aux_writes.set(self.aux_writes.get() + 1);
        Ok(())
    }
}

impl SafetyInputs for Handle {
    fn read_raw(&mut self) -> RawInputs {
        let (from_ms, until_ms) = self.brake.get();
        let pressed = (from_ms..until_ms).contains(&self.now_ms());
        let start_on = self.outputs.get().contains(OutputMask::START) || self.start_stuck.get();
        RawInputs {
            start_mv: if start_on { 570 } else { 0 },
            brake_mv: if pressed { 570 } else { 0 },
            vbat_mv: self.vbat_mv.get(),
        }
    }

    fn cabin_mv(&mut self) -> Option<u16> {
        Some(1_650)
    }
}

impl CanBus for Handle {
    async fn set_power(&mut self, on: bool) -> Result<(), HalError> {
        self.can_on.set(on);
        Ok(())
    }

    async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
        self.frames.borrow_mut().pop_front()
    }

    async fn send_hs_uds(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError> {
        self.requests.borrow_mut().push(data);
        if self.can_unplugged.get() {
            self.clock.sleep_ms(SEND_TIMEOUT_MS).await;
            return Err(HalError::Timeout);
        }
        let Some(rpm) = self.rpm.get() else {
            return Ok(());
        };
        let [rpm_high, rpm_low] = (4 * rpm).to_be_bytes();
        let answer = match (data[1], data[2]) {
            (0x22, 0xF4) if self.fuel.get() != 0 => [4, 0x62, 0xF4, 0x2F, self.fuel.get(), 0, 0, 0],
            (0x01, 0x0C) => [4, 0x41, 0x0C, rpm_high, rpm_low, 0, 0, 0],
            (0x01, 0x05) => [3, 0x41, 0x05, self.coolant_c.get() + 40, 0, 0, 0, 0],
            (0x01, 0x0D) => [3, 0x41, 0x0D, self.speed_kmh.get(), 0, 0, 0, 0],
            // Not supported.
            (service, _) => [3, 0x7F, service, 0x12, 0, 0, 0, 0],
        };
        let frame = CanFrame {
            id: id + 8,
            dlc: 8,
            data: answer,
        };
        self.frames.borrow_mut().push_back((CanBusId::Hs, frame));
        Ok(())
    }
}

impl HardwareWatchdog for Handle {
    fn feed(&mut self) {
        let unfed_ms = self.now_ms() - self.fed_at_ms.replace(self.now_ms());
        self.longest_unfed_ms
            .set(self.longest_unfed_ms.get().max(unfed_ms));
    }
}

impl TickHooks<Handle, Handle, Handle> for Handle {
    fn outputs_on(&self) -> bool {
        self.bench_output.get()
    }

    fn wants_can(&mut self, _now_ms: u64) -> bool {
        self.wants_can.get()
    }

    fn on_alert(&mut self, alert: &AlertEvent) {
        self.alerts.borrow_mut().push(*alert);
    }

    async fn after_tick(
        &mut self,
        _now_ms: u64,
        in_guard: bool,
        state: &mut CarState,
        _drivers: Drivers<'_, Handle, Handle, Handle>,
    ) {
        self.in_guard.borrow_mut().push(in_guard);
        self.outputs_busy.set(state.supervisor.outputs_busy());
        if let Some(alert) = self.tick_alert.take() {
            state.push_alert(alert);
        }
    }

    async fn end_outputs(&mut self, _state: &CarState, _outputs: &mut Handle) -> u64 {
        self.bench_cancelled.set(false);
        if self.bench_output.take() {
            BENCH_WAIT_MS
        } else {
            0
        }
    }

    fn cancelled(&self) -> bool {
        self.bench_cancelled.get()
    }
}

#[derive(Clone)]
struct TestFlash(Handle);

impl TestFlash {
    /// One write or erase.
    fn change(
        &self,
        change: impl AsyncFnOnce(MemFlash<'_>) -> Result<(), MemFlashError>,
    ) -> Result<(), MemFlashError> {
        let mut content = self.0.flash.borrow_mut();
        let mut at_power_loss = self.0.at_power_loss.borrow_mut();
        let fails_first = self.0.flash_fails_after.get() == Some(0) && at_power_loss.is_none();
        let before = fails_first.then(|| content.clone());
        let changed = block_on(change(self.0.flash_to_write(&mut content)));
        if let Some(before) = before {
            *at_power_loss = Some([before, content.clone()]);
        }
        changed
    }
}

impl ErrorType for TestFlash {
    type Error = MemFlashError;
}

impl ReadNorFlash for TestFlash {
    const READ_SIZE: usize = 4;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), MemFlashError> {
        let left = self.0.flash_read_fails_after.get();
        self.0
            .flash_read_fails_after
            .set(left.and_then(|n| n.checked_sub(1)));
        if left == Some(0) {
            return Err(MemFlashError::ReadFailed);
        }
        let mut content = self.0.flash.borrow_mut();
        block_on(MemFlash::new(&mut content).read(offset, bytes))
    }

    fn capacity(&self) -> usize {
        self.0.flash.borrow().len()
    }
}

impl NorFlash for TestFlash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = MEM_FLASH_PAGE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), MemFlashError> {
        for page in (from..to).step_by(MEM_FLASH_PAGE) {
            self.change(async |mut flash| flash.erase(page, page + MEM_FLASH_PAGE as u32).await)?;
            self.0.clock.advance(PAGE_ERASE_MS);
            yield_now().await;
        }
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), MemFlashError> {
        self.0.clock.advance(self.0.flash_write_ms.get());
        self.change(async |mut flash| flash.write(offset, bytes).await)
    }
}

impl MultiwriteNorFlash for TestFlash {}

std::thread_local! {
    static CRASHES_FORGOTTEN: Cell<bool> = const { Cell::new(false) };
}

struct TestBoard;

impl Board for TestBoard {
    type Clock = TestClock;
    type Outputs = Handle;
    type Inputs = Handle;
    type Can = Handle;
    type Alive = Handle;
    type Modem = relay_link::TestModem;
    type Radio = updates::TestRadio;
    type Flash = TestFlash;
    type Slots = updates::TestSlots;
    type Rng = MockRng;
    type Hooks = Handle;

    fn print(_line: Arguments<'_>) {}

    fn forget_crashes() {
        CRASHES_FORGOTTEN.set(true);
    }
}

/// Numbers below the one given, the same in every run of a test.
fn random(mut seed: u64) -> impl FnMut(u32) -> u32 {
    move |below| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as u32 % below
    }
}

fn new_world() -> Handle {
    let world = Handle::default();
    world.boot_unix_s.set(BEGIN_UNIX_S);
    world.vbat_mv.set(RESTING_MV);
    world.flash.replace(vec![0xFF; LOG[1].end as usize]);
    world
}

fn drivers(world: &Handle) -> CarDrivers<TestBoard> {
    CarDrivers {
        outputs: world.clone(),
        inputs: world.clone(),
        filter: InputFilter::new((0, 1), VbatCalibration::new([(None, None); 3])),
        can: world.clone(),
        alive: world.clone(),
        clock: world.clock.clone(),
        hooks: world.clone(),
        tick_ms: TICK_MS,
    }
}

/// A parked car before the first tick.
fn new_car() -> (Handle, Car<TestBoard>) {
    let world = new_world();
    let mut can = VehicleCanState::new();
    can.restore_cached_fuel(FUEL_PCT_X2, Some(world.now_ms()));
    let drive = DriveMonitor::new(*can.config(), &PersistentState::default(), world.now_ms());
    let state = CarState::new(
        IgnitionSupervisor::with_config(IgnitionConfig::default_config()),
        can,
        drive,
        WallClock::new(),
        TripQueue::new(),
    );
    let car = Car::new(drivers(&world), state);
    (world, car)
}

/// A parked car whose brake is known to be released.
async fn parked_car() -> (Handle, Car<TestBoard>) {
    let (world, mut car) = new_car();
    run_for(&mut car, &world, 50).await;
    world.longest_unfed_ms.set(0);
    (world, car)
}

/// The main loop with nothing else to do.
async fn run_for(car: &mut Car<TestBoard>, world: &World, ms: u64) {
    let end_ms = world.now_ms() + ms;
    while world.now_ms() < end_ms {
        car.tick().await;
        car.idle().await;
    }
}

/// What the module has in its flash.
fn sec_store(world: &Handle) -> FlashPersistence<TestFlash> {
    FlashPersistence::new(TestFlash(world.clone()), SEC_STORE)
}

/// A boot: everything but the flash is gone.
async fn boot_saves(world: &Handle) -> Saves<TestBoard> {
    let mut store = sec_store(world);
    let loaded = store.load().await;
    let fault = loaded.is_err();
    Saves::open(loaded.unwrap_or_default(), store, fault).await
}

/// Keeps the counter of a command as the main loop does. `None` while an output may be on.
async fn keep(car: &Car<TestBoard>, world: &Handle, counter: u64) -> Option<Counter> {
    let mut saves = boot_saves(world).await;
    let budget = &mut DataBudgetGovernor::new(world.now_ms());
    match saves.keep_counter(counter, car, budget).await {
        Kept::InFlash(counter) => Some(counter),
        Kept::InRam => None,
        Kept::NoStore | Kept::Failed(_) => panic!("the counter was not saved"),
    }
}

/// A signed start for 15 minutes.
async fn start(car: &mut Car<TestBoard>, world: &Handle, counter: u64) -> CommandOutcome {
    let saved = keep(car, world, counter).await;
    car.start(saved, 900, false)
}

/// A car in a session, with its first output on.
async fn started_car() -> (Handle, Car<TestBoard>) {
    let (world, mut car) = parked_car().await;
    assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
    while world.outputs.get() == OutputMask::NONE {
        assert!(car.state.supervisor.state().is_session());
        run_for(&mut car, &world, TICK_MS).await;
    }
    world.longest_unfed_ms.set(0);
    (world, car)
}

/// Goes on with an accepted start until the engine runs and the sequence is over.
async fn run_until_remote_running(car: &mut Car<TestBoard>, world: &World) {
    while !matches!(
        car.state.supervisor.state(),
        IgnitionState::RemoteRunning { .. }
    ) {
        assert!(car.state.supervisor.state().is_session());
        run_for(car, world, TICK_MS).await;
    }
}

/// The owner drives on the key for `ms`, with the alternator charging.
async fn drive_on_key(car: &mut Car<TestBoard>, world: &World, speed_kmh: u8, ms: u64) {
    world.begin_drive(speed_kmh);
    for _ in 0..ms / World::KEY_ON_EVERY_MS {
        world.send_key_on();
        run_for(car, world, World::KEY_ON_EVERY_MS).await;
    }
    assert!(car.state.supervisor.state().is_driving_key());
}

#[test]
fn a_brake_press_kills_while_a_modem_call_hangs() {
    block_on(async {
        let (world, mut car) = started_car().await;
        let pressed_ms = world.press_brake(12_345, 60_000);
        car.guard(pin!(world.clock.sleep_ms(60_000))).await;
        let killed_ms = world.killed_at_ms.get().expect("a KILL");
        assert!((pressed_ms..=pressed_ms + KILL_WITHIN_MS).contains(&killed_ms));
        assert_eq!(world.outputs.get(), OutputMask::NONE);
        assert!(!car.state.supervisor.state().is_session());
        // And the heartbeat never starved.
        assert!(world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
    });
}

#[test]
fn a_brake_press_waits_for_no_more_than_the_work_that_holds_the_cpu() {
    const WORK_MS: u64 = 100;
    block_on(async {
        let (world, mut car) = started_car().await;
        let pressed_ms = world.press_brake(0, 60_000);
        car.between_ticks(|| world.clock.advance(WORK_MS)).await;
        assert_eq!(world.killed_at_ms.get(), Some(pressed_ms + WORK_MS));
    });
}

#[test]
fn a_brake_press_kills_before_the_next_slow_probe_of_the_expander() {
    const PROBE_MS: u64 = 40;
    block_on(async {
        let (world, mut car) = started_car().await;
        world.probe_ms.set(PROBE_MS);
        let pressed_ms = world.press_brake(0, 60_000);
        run_for(&mut car, &world, 5 * PROBE_MS).await;
        let killed_ms = world.killed_at_ms.get().expect("a KILL");
        // The tick that first reads the pedal ends with a probe. The next one kills.
        assert!((pressed_ms..=pressed_ms + PROBE_MS + 2 * TICK_MS).contains(&killed_ms));
    });
}

#[test]
fn a_brake_tap_during_the_self_test_ends_the_start() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
        world.press_brake(SELF_TEST_MS / 2, 100);
        run_for(&mut car, &world, 2 * SELF_TEST_MS).await;
        assert_eq!(world.self_tests.get(), 1);
        assert!(world.killed_at_ms.get().is_some());
        assert!(!car.state.supervisor.state().is_session());
        assert!(!car.state.snap.brake, "the tap never ends");
    });
}

#[test]
fn the_self_test_waits_for_the_main_loop() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
        car.guard(pin!(world.clock.sleep_ms(1_000))).await;
        assert_eq!(world.self_tests.get(), 0);
        // So that both ticks around the work are due.
        car.idle().await;
        car.between_ticks(|| world.clock.advance(50)).await;
        assert_eq!(world.self_tests.get(), 0);
        run_for(&mut car, &world, 2 * TICK_MS).await;
        assert_eq!(world.self_tests.get(), 1);
    });
}

#[test]
fn an_expander_that_lost_its_settings_ends_the_session() {
    block_on(async {
        let (world, mut car) = started_car().await;
        world.expander_was_reset.set(true);
        run_for(&mut car, &world, TICK_MS).await;
        assert!(!car.state.supervisor.state().is_session());
        assert_eq!(world.outputs.get(), OutputMask::NONE);
    });
}

#[test]
fn flash_waits_until_every_output_is_off_and_no_press_is_queued() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        assert!(car.flash().is_some());
        let presses = [FobCommand::Lock, FobCommand::Unlock, FobCommand::Panic];
        for button in presses {
            assert_eq!(car.press(button).await, CommandOutcome::Confirmed);
        }
        let mut only_queued = false;
        for _ in 0..5_000 / TICK_MS {
            let output_on = world.outputs.get() != OutputMask::NONE;
            let queued = world.presses.borrow().len() < 4;
            if output_on || queued {
                assert!(car.flash().is_none());
                let written = car.write_ticking(async |_| "written").await;
                assert_eq!(written, None);
                only_queued |= !output_on;
            }
            run_for(&mut car, &world, TICK_MS).await;
        }
        assert!(only_queued);
        assert!(car.flash().is_some());

        let (_, car) = started_car().await;
        assert!(car.flash().is_none());
        let (world, car) = parked_car().await;
        world.bench_output.set(true);
        assert!(car.flash().is_none());
    });
}

#[test]
fn a_long_write_to_flash_lets_the_tick_go_on() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        let clock = world.clock.clone();
        let written = car
            .write_ticking(async |_| {
                clock.sleep_ms(1_000).await;
                "written"
            })
            .await;
        assert_eq!(written, Some("written"));
        // Ends the last gap.
        car.tick().await;
        assert!(world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
    });
}

#[test]
fn a_start_waits_for_the_bench_outputs_and_the_accepted_presses() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        world.bench_output.set(true);
        let began_ms = world.now_ms();
        car.make_room_for_start().await;
        assert_eq!(world.now_ms() - began_ms, BENCH_WAIT_MS);
        assert!(!world.bench_output.get());

        car.press(FobCommand::Unlock).await;
        car.press(FobCommand::Lock).await;
        car.make_room_for_start().await;
        let (unlock, lock) = (OutputMask::UNLOCK, OutputMask::LOCK);
        assert_eq!(*world.presses.borrow(), [unlock, unlock, lock]);
        assert!(car.flash().is_some());
        assert!(world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
        assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
    });
}

#[test]
fn a_stop_and_a_press_wait_for_the_bench_outputs() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        world.bench_output.set(true);
        car.stop().await;
        assert!(!world.bench_output.get());

        world.bench_output.set(true);
        let began_ms = world.now_ms();
        car.press(FobCommand::Lock).await;
        assert!(!world.bench_output.get());
        assert_eq!(world.now_ms() - began_ms, BENCH_WAIT_MS);
        assert_eq!(*world.presses.borrow(), [OutputMask::LOCK]);
    });
}

#[test]
fn a_lock_press_is_remembered_until_someone_is_in_the_car() {
    block_on(async {
        let locks = |car: &Car<TestBoard>| {
            let can = &car.state.can;
            (can.lock_state, can.lock_is_from_press())
        };
        let (world, mut car) = parked_car().await;
        assert_eq!(locks(&car), (LockState::Unknown, false));
        for (button, state) in [
            (FobCommand::Unlock, LockState::Unlocked),
            (FobCommand::Lock, LockState::Locked),
            (FobCommand::Panic, LockState::Locked),
        ] {
            car.press(button).await;
            run_for(&mut car, &world, 5_000).await;
            assert_eq!(locks(&car), (state, true), "{button:?}");
        }

        // Remote running does not unlock the car.
        start(&mut car, &world, 1).await;
        run_until_remote_running(&mut car, &world).await;
        assert_eq!(locks(&car), (LockState::Locked, true));

        world.press_brake(100, 500);
        run_for(&mut car, &world, 1_000).await;
        assert_eq!(locks(&car), (LockState::Unknown, false));

        let (world, mut car) = parked_car().await;
        drive_on_key(&mut car, &world, 50, 10_000).await;
        car.press(FobCommand::Lock).await;
        run_for(&mut car, &world, 1_000).await;
        assert_eq!(locks(&car), (LockState::Unknown, false));

        let (world, mut car) = parked_car().await;
        car.press(FobCommand::Lock).await;
        world.expander_was_reset.set(true);
        run_for(&mut car, &world, 1_000).await;
        assert_eq!(locks(&car), (LockState::Unknown, false));
    });
}

#[test]
fn a_drive_is_seen_when_no_request_gets_through() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        world.can_unplugged.set(true);
        drive_on_key(&mut car, &world, 50, 10_000).await;
        assert_eq!(car.state.engine.rpm, Some(2_000));
        assert_eq!(car.state.engine.speed_kmh, None);
    });
}

/// The engine bus talks for `ms`. The module hears it only while the CAN boards have power.
async fn run_awake(car: &mut Car<TestBoard>, world: &World, ms: u64) {
    let end_ms = world.now_ms() + ms;
    while world.now_ms() < end_ms {
        if world.can_on.get() {
            let frame = CanFrame {
                id: 0x350,
                ..CanFrame::default()
            };
            world.frames.borrow_mut().push_back((CanBusId::Hs, frame));
        }
        run_for(car, world, TICK_MS).await;
    }
}

#[test]
fn a_lock_press_is_forgotten_when_the_car_wakes_by_itself() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        car.press(FobCommand::Lock).await;
        run_awake(&mut car, &world, 12_000).await;
        run_for(&mut car, &world, 90_000).await;
        assert_eq!(car.state.can.lock_state, LockState::Locked);

        // The module wakes the car itself, for longer than after a press.
        start(&mut car, &world, 1).await;
        run_until_remote_running(&mut car, &world).await;
        run_awake(&mut car, &world, 60_000).await;
        car.stop().await;
        run_awake(&mut car, &world, 9_000).await;
        run_for(&mut car, &world, 90_000).await;
        assert_eq!(car.state.can.lock_state, LockState::Locked);

        // The owner's fob, the door switch or a door wakes it for 12 s, seen by a parked listen.
        while world.can_on.get() {
            run_for(&mut car, &world, TICK_MS).await;
        }
        run_awake(&mut car, &world, 12_000).await;
        assert_eq!(car.state.can.lock_state, LockState::Unknown);
    });
}

#[test]
fn a_lock_press_the_car_does_not_wake_for_is_forgotten() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        car.press(FobCommand::Lock).await;
        run_for(&mut car, &world, 25_000).await;
        assert_eq!(car.state.can.lock_state, LockState::Unknown);
    });
}

#[test]
fn a_start_in_a_session_waits_for_nothing() {
    block_on(async {
        let (world, mut car) = started_car().await;
        assert_eq!(car.press(FobCommand::Lock).await, CommandOutcome::Confirmed);
        let began_ms = world.now_ms();
        car.make_room_for_start().await;
        assert_eq!(world.now_ms(), began_ms);
        assert_eq!(
            start(&mut car, &world, 2).await,
            CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning)
        );
    });
}

#[test]
fn idling_lasts_one_tick_and_takes_the_frames_as_they_arrive() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        let bus = async {
            loop {
                // The CAN chip has room for two frames.
                assert!(world.frames.borrow().len() < 2, "a frame is lost");
                let frame = (CanBusId::Ms, CanFrame::default());
                world.frames.borrow_mut().push_back(frame);
                world.clock.sleep_ms(1).await;
            }
        };
        let began_ms = world.now_ms();
        select(car.idle(), bus).await;
        let idled_ms = world.now_ms() - began_ms;
        assert!((TICK_MS..=TICK_MS + 1).contains(&idled_ms));
    });
}

#[test]
fn a_second_tick_in_the_same_period_only_takes_the_frames() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        car.tick().await;
        world.expander_was_reset.set(true);
        let frame = (CanBusId::Ms, CanFrame::default());
        world.frames.borrow_mut().push_back(frame);
        car.tick().await;
        assert!(world.frames.borrow().is_empty());
        assert!(world.expander_was_reset.get(), "the expander was probed");
    });
}

#[test]
fn shutting_down_kills_and_switches_can_off() {
    block_on(async {
        let (world, mut car) = started_car().await;
        assert!(world.can_on.get());
        car.shut_down().await;
        assert_eq!(world.killed_at_ms.get(), Some(world.now_ms()));
        assert_eq!(world.outputs.get(), OutputMask::NONE);
        assert!(!world.can_on.get());
        assert!(car.flash().is_some());
    });
}

#[test]
fn a_tick_waits_for_one_failed_request_at_most() {
    const FUEL_REQUEST: [u8; 3] = [3, 0x22, 0xF4];
    block_on(async {
        let (world, mut car) = started_car().await;
        world.fuel.set(200);
        run_until_remote_running(&mut car, &world).await;
        world.requests.borrow_mut().clear();
        while !world
            .requests
            .borrow()
            .iter()
            .any(|r| r.starts_with(&FUEL_REQUEST))
        {
            assert!(car.state.supervisor.state().is_session());
            run_for(&mut car, &world, TICK_MS).await;
        }
        // Just before the fuel level is due again, and all but the coolant with it.
        let interval_ms = car.state.can.config().fuel_poll_interval_ms;
        run_for(&mut car, &world, interval_ms - 100).await;

        world.requests.borrow_mut().clear();
        world.longest_unfed_ms.set(0);
        world.can_unplugged.set(true);
        run_for(&mut car, &world, 900).await;
        let asked: BTreeSet<[u8; 8]> = world.requests.take().into_iter().collect();
        assert_eq!(asked.len(), 4, "{asked:?}");
        assert!(world.longest_unfed_ms.get() <= SEND_TIMEOUT_MS + LONGEST_GAP_MS);
    });
}

#[test]
fn a_remote_run_ends_with_an_alert_when_the_fuel_is_found_low() {
    const NEARLY_EMPTY: u8 = 5;
    block_on(async {
        let (world, mut car) = started_car().await;
        // The start went by the level of the last drive; the running engine tells the real one.
        world.fuel.set(NEARLY_EMPTY);
        run_for(&mut car, &world, 30_000).await;
        assert!(world.killed_at_ms.get().is_some());
        assert_eq!(world.outputs.get(), OutputMask::NONE);
        let low_fuel = AlertEvent::Fault(FaultCode::LowFuelCutoff);
        assert_eq!(car.state.take_alert(), Some(low_fuel));
    });
}

#[test]
fn a_trip_that_ends_while_a_modem_call_hangs_is_kept() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        drive_on_key(&mut car, &world, 50, 20_000).await;
        world.end_drive();
        // The trip waits this long for the place where the car is parked.
        let fix_ms = car.state.can.config().trip_end_fix_timeout_ms;
        car.guard(pin!(world.clock.sleep_ms(fix_ms + 30_000))).await;
        let trip = car.state.trips.peek_oldest().expect("a trip");
        assert_eq!(trip.max_speed_kmh, 50);
        assert!(car.state.trips_dirty);
    });
}

#[test]
fn a_run_that_ends_while_a_modem_call_hangs_leaves_its_record_and_alert() {
    const COUNTER: u64 = 7;
    block_on(async {
        let (world, mut car) = parked_car().await;
        let place = Some(fix(449_000_000, -635_000_000));
        car.state.drive.trip.set_last_parked_fix(place);
        let saved = keep(&car, &world, COUNTER).await;
        assert_eq!(car.start(saved, 60, false), CommandOutcome::Confirmed);
        run_until_remote_running(&mut car, &world).await;
        car.guard(pin!(world.clock.sleep_ms(120_000))).await;

        let record = car.state.idle_done.expect("a record");
        assert_eq!(record.session_id, COUNTER);
        assert_eq!(record.outcome, IdleOutcome::Expired);
        assert_eq!(record.fuel_start_pct_x2, Some(FUEL_PCT_X2));
        assert_eq!(record.start_fix, place);

        let expired = AlertEvent::RemoteStartExpired;
        assert_eq!(*world.alerts.borrow(), [expired]);
        assert_eq!(car.state.take_alert(), Some(expired));
    });
}

#[test]
fn the_hooks_learn_of_every_tick_whether_the_main_loop_waits() {
    const WAIT_MS: u64 = 100;
    block_on(async {
        let (world, mut car) = parked_car().await;
        let clock = world.clock.clone();
        let all_ticks_were = |in_guard: bool| {
            let ticks = world.in_guard.take();
            assert!(ticks.len() as u64 >= WAIT_MS / LONGEST_GAP_MS);
            assert!(ticks.iter().all(|&t| t == in_guard));
        };
        world.in_guard.take();
        run_for(&mut car, &world, WAIT_MS).await;
        all_ticks_were(false);
        car.guard(pin!(clock.sleep_ms(WAIT_MS))).await;
        all_ticks_were(true);
        car.write_ticking(async |_| clock.sleep_ms(WAIT_MS).await)
            .await;
        all_ticks_were(true);
    });
}

#[test]
fn a_parked_car_is_asked_for_rpm_only_when_the_bench_wants_can() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        run_for(&mut car, &world, 20_000).await;
        assert!(world.requests.borrow().is_empty());

        world.wants_can.set(true);
        for _ in 0..200 {
            run_for(&mut car, &world, 100).await;
            assert!(world.can_on.get());
        }
        assert!(!world.requests.borrow().is_empty());
    });
}

#[test]
fn nothing_powers_can_in_the_reduced_mode() {
    block_on(async {
        let (world, mut car) = new_car();
        car.state.supervisor.reduced = true;
        // Each is a reason to power CAN, beside the regular listen while parked.
        world.vbat_mv.set(CHARGING_MV);
        world.wants_can.set(true);
        for _ in 0..200 {
            run_for(&mut car, &world, 100).await;
            assert!(!world.can_on.get());
        }
    });
}

#[test]
fn nothing_is_sent_while_a_start_listens_whether_the_car_is_awake() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        world.wants_can.set(true);
        assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
        world.requests.take();
        loop {
            run_for(&mut car, &world, TICK_MS).await;
            // `RUN` is on: the listen is over.
            if matches!(car.state.supervisor.state(), IgnitionState::WakeWait { .. }) {
                break;
            }
            assert!(world.requests.borrow().is_empty());
        }
        // The listen went well, and now the engine is asked.
        run_until_remote_running(&mut car, &world).await;
        assert!(!world.requests.borrow().is_empty());
    });
}

#[test]
fn a_key_drive_goes_on_while_the_alternator_does_not_charge() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        drive_on_key(&mut car, &world, 0, 10_000).await;
        world.vbat_mv.set(RESTING_MV);
        run_for(&mut car, &world, 60_000).await;
        assert!(car.state.supervisor.state().is_driving_key());
    });
}

#[test]
fn the_trunk_is_refused_while_the_owner_drives() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        drive_on_key(&mut car, &world, 50, 10_000).await;
        assert_eq!(
            car.press(FobCommand::Trunk).await,
            CommandOutcome::Refused(RefusalReason::NotParked)
        );
        assert_eq!(world.outputs.get(), OutputMask::NONE);
    });
}

#[test]
fn the_link_is_set_up_only_with_idle_outputs_or_in_a_remote_run_without_a_press() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        assert!(car.reconnect_allowed());
        car.press(FobCommand::Lock).await;
        assert!(!car.reconnect_allowed());
        run_for(&mut car, &world, 2_000).await;
        assert!(car.reconnect_allowed());

        assert_eq!(start(&mut car, &world, 1).await, CommandOutcome::Confirmed);
        assert!(!car.reconnect_allowed());
        run_until_remote_running(&mut car, &world).await;
        assert!(car.reconnect_allowed());
        car.press(FobCommand::Lock).await;
        assert!(!car.reconnect_allowed());
    });
}

#[test]
fn only_an_accepted_start_begins_afresh() {
    const WARM_C: Option<i16> = Some(60);
    block_on(async {
        let (world, mut car) = parked_car().await;
        // Until the car is known to stand still.
        run_for(&mut car, &world, 10_000).await;
        let state = &mut car.state;
        let opened =
            state
                .ble_window
                .enable_ble_ota(world.now_ms(), &state.supervisor, &state.engine);
        assert_eq!(opened, Ok(()));
        // What the last run left.
        state.can.coolant_c = WARM_C;
        assert!(state.can.check_warmup_alert(true).is_some());

        let saved = keep(&car, &world, 1).await;
        assert_eq!(
            car.start(saved, 900, true),
            CommandOutcome::Refused(RefusalReason::LowBatteryLockout)
        );
        assert!(car.state.ble_window.is_armed());
        assert!(car.flash().is_some());
        assert_eq!(car.state.can.coolant_c, WARM_C);
        assert_eq!(car.state.can.check_warmup_alert(true), None);

        assert_eq!(start(&mut car, &world, 2).await, CommandOutcome::Confirmed);
        assert!(!car.state.ble_window.is_armed());
        assert!(car.flash().is_none());
        assert_eq!(car.state.can.coolant_c, None);
        car.state.can.coolant_c = WARM_C;
        assert!(car.state.can.check_warmup_alert(true).is_some());

        assert_eq!(
            start(&mut car, &world, 3).await,
            CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning)
        );
        run_until_remote_running(&mut car, &world).await;
        let run = car.state.idle_tracker.active().expect("a run");
        assert_eq!(run.session_id, 2);
    });
}

#[test]
fn the_cabin_sensor_is_read_only_with_its_supply_on() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        assert_eq!(car.cabin_mv(), None);
        assert_eq!(car.set_cabin_power(false).await, Ok(()));
        assert_eq!(world.aux_writes.get(), 0);

        assert_eq!(car.set_cabin_power(true).await, Ok(()));
        assert!(car.cabin_mv().is_some());
        assert_eq!(car.set_cabin_power(false).await, Ok(()));
        assert_eq!(car.cabin_mv(), None);
        assert_eq!(world.aux_writes.get(), 2);
    });
}
