//! The module's drivers in the simulator: they act on the simulated car instead of hardware.

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::VecDeque;
use std::fmt::Arguments;
use std::future::Future;
use std::ops::Range;
use std::rc::Rc;

use embedded_storage_async::nor_flash::{ErrorType, MultiwriteNorFlash, NorFlash, ReadNorFlash};
use rstart_core::clock::uptime_ms;
use rstart_core::control::{Board, CarState, Drivers, TickHooks};
use rstart_core::offline_log::MEM_FLASH_PAGE;
use rstart_core::{
    BootRecord, CanBus, CanBusId, CanFrame, Clock, Csprng, HalError, HardwareWatchdog, MemFlash,
    MemFlashError, OtaStorage, OutputMask, RawInputs, RelayOutputs, SafetyInputs, SelfTestFailure,
};
use rstart_proto::AlertEvent;
use tokio::sync::Mutex;
use tokio::task::yield_now;

use crate::ble_sim::SimRadio;
use crate::net_sim::SimModem;
use crate::plant::SimulatedVehiclePlant;
use crate::trace;

/// The module's heartbeat stops when no tick has come for this long (ms).
const LOOP_GAP_LIMIT_MS: u64 = 500;

/// How long the expander is silent after its reset was held for a rest (ms). Not measured.
const EXPANDER_WAKE_MS: u64 = 400;

const FLASH_SIZE: usize = 34 * MEM_FLASH_PAGE;

/// As large as in the firmware's partition table.
pub const SEC_STORE: Range<u32> = 0..8 * MEM_FLASH_PAGE as u32;

/// The offline log: 2 pages of alerts, then 24 pages of records.
pub const LOG: [Range<u32>; 2] = [
    SEC_STORE.end..SEC_STORE.end + 2 * MEM_FLASH_PAGE as u32,
    SEC_STORE.end + 2 * MEM_FLASH_PAGE as u32..FLASH_SIZE as u32,
];

/// The module's drivers in the simulator.
pub struct SimBoard;

impl Board for SimBoard {
    type Clock = SharedPlant;
    type Outputs = SharedPlant;
    type Inputs = SharedPlant;
    type Can = SimCan;
    type Alive = SharedPlant;
    type Modem = SimModem;
    type Radio = SimRadio;
    type Flash = SimFlash;
    type Slots = SimSlots;
    type Rng = SimRng;
    type Hooks = AlertWatch;

    fn print(_line: Arguments<'_>) {}

    fn forget_crashes() {}
}

/// Notes every alert of the module for the scenario, and changes nothing in a tick.
#[derive(Clone)]
pub struct AlertWatch {
    clock: SharedPlant,
    alerts: Rc<RefCell<Vec<AlertEvent>>>,
}

impl AlertWatch {
    pub fn new(clock: SharedPlant) -> Self {
        Self {
            clock,
            alerts: Rc::default(),
        }
    }

    /// Every alert so far, in order.
    pub fn alerts(&self) -> Ref<'_, Vec<AlertEvent>> {
        self.alerts.borrow()
    }
}

impl TickHooks<SharedPlant, SharedPlant, SimCan> for AlertWatch {
    fn outputs_on(&self) -> bool {
        false
    }

    fn wants_can(&mut self, _: u64) -> bool {
        false
    }

    fn on_alert(&mut self, alert: &AlertEvent) {
        trace::alert(self.clock.now_ms(), *alert);
        self.alerts.borrow_mut().push(*alert);
    }

    async fn after_tick(
        &mut self,
        _: u64,
        _: bool,
        _: &mut CarState,
        _: Drivers<'_, SharedPlant, SharedPlant, SimCan>,
    ) {
    }

    async fn end_outputs(&mut self, _: &CarState, _: &mut SharedPlant) -> u64 {
        0
    }

    fn cancelled(&self) -> bool {
        false
    }
}

/// The simulated car, shared by the scenario and the module's drivers. It is itself the driver
/// of the outputs, the inputs, the clock and the watchdog.
#[derive(Clone)]
pub struct SharedPlant {
    plant: Rc<RefCell<SimulatedVehiclePlant>>,
    /// No sleep moves the time on.
    stopped: Rc<Cell<bool>>,
    /// The cabin sensor has power.
    aux_on: Rc<Cell<bool>>,
    /// KILL holds the expander in reset for a rest.
    reset_held: Rc<Cell<bool>>,
    /// After that the expander answers from this time on.
    expander_up_at_ms: Rc<Cell<u64>>,
}

impl SharedPlant {
    pub fn new(plant: SimulatedVehiclePlant) -> Self {
        Self {
            plant: Rc::new(RefCell::new(plant)),
            stopped: Rc::default(),
            aux_on: Rc::default(),
            reset_held: Rc::default(),
            expander_up_at_ms: Rc::default(),
        }
    }

    pub fn borrow(&self) -> Ref<'_, SimulatedVehiclePlant> {
        self.plant.borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, SimulatedVehiclePlant> {
        self.plant.borrow_mut()
    }

    /// Waits for something that takes real time. The car's time stands still meanwhile, so a
    /// scenario goes the same way on a slow machine.
    pub async fn stand_still<T>(&self, real_time: impl Future<Output = T>) -> T {
        self.stopped.set(true);
        let output = real_time.await;
        self.stopped.set(false);
        output
    }

    fn expander_answers(&self) -> bool {
        !self.reset_held.get() && self.now_ms() >= self.expander_up_at_ms.get()
    }

    /// Fails the scenario when the module sleeps although an output could be on.
    pub fn check_rest(&self) {
        let outputs = self.borrow().outputs;
        assert!(
            outputs == OutputMask::NONE && self.reset_held.get(),
            "asleep with {outputs:?} on or without KILL"
        );
    }

    /// The car lives through `ms` at once. Fails the scenario when an output stays on although
    /// the module's ticks have stopped.
    pub fn step(&self, ms: u64) {
        let mut plant = self.borrow_mut();
        plant.step(ms);
        let gap_ms = plant.unfed_ms;
        assert!(
            plant.outputs == OutputMask::NONE || gap_ms <= LOOP_GAP_LIMIT_MS,
            "no tick for {gap_ms} ms with an output on"
        );
    }

    /// Fails the scenario when flash is written with an output on.
    fn check_flash_write(&self) {
        let outputs = self.borrow().outputs;
        assert!(
            outputs == OutputMask::NONE,
            "flash written with an output on"
        );
    }
}

impl RelayOutputs for SharedPlant {
    async fn set_outputs(&mut self, mask: OutputMask) -> Result<(), HalError> {
        if !self.expander_answers() {
            return Err(HalError::BusFault);
        }
        let mut plant = self.borrow_mut();
        // The plant fails the scenario at once if the module ever asks for two fob buttons,
        // or a fob button together with START. It checks before the HAL invariants do, so a
        // bad mask can never be turned into a quiet KILL.
        if let Some(v) = SimulatedVehiclePlant::fob_violation(mask) {
            panic!("plant violation at t={} ms: {v}", uptime_ms(plant.time_ms));
        }
        mask.validate_invariants()?;
        plant.relay_write_count += 1;
        plant.apply_outputs(mask);
        Ok(())
    }

    async fn force_hardware_reset(&mut self) {
        self.borrow_mut().kill();
    }

    fn hold_reset(&mut self, hold: bool) {
        self.reset_held.set(hold);
        self.aux_on.set(false);
        self.expander_up_at_ms.set(self.now_ms() + EXPANDER_WAKE_MS);
    }

    async fn probe(&mut self) -> Result<(), HalError> {
        if self.borrow().expander_read_fail || !self.expander_answers() {
            return Err(HalError::BusFault);
        }
        Ok(())
    }

    async fn fail_safe_self_test(&mut self) -> Result<(), SelfTestFailure> {
        self.borrow_mut().run_self_test()
    }

    fn is_aux_on(&self) -> bool {
        self.aux_on.get()
    }

    async fn set_aux_power(&mut self, on: bool) -> Result<(), HalError> {
        self.aux_on.set(on);
        Ok(())
    }
}

impl SafetyInputs for SharedPlant {
    fn read_raw(&mut self) -> RawInputs {
        self.borrow().read_raw()
    }

    fn cabin_mv(&mut self) -> Option<u16> {
        let sensor_mv = self.borrow().cabin_sensor_mv();
        Some(if self.aux_on.get() { sensor_mv } else { 0 })
    }
}

impl Clock for SharedPlant {
    fn now_ms(&self) -> u64 {
        self.borrow().time_ms
    }

    /// Takes no real time. The car moves on by 1 ms at a time, so that a short sleep ends in the
    /// middle of a longer one.
    async fn sleep_ms(&self, ms: u64) {
        let end_ms = self.now_ms() + ms;
        while self.now_ms() < end_ms {
            // A real timer is never ready at once either.
            yield_now().await;
            if self.now_ms() < end_ms && !self.stopped.get() {
                self.step(1);
            }
        }
    }
}

impl HardwareWatchdog for SharedPlant {
    fn feed(&mut self) {
        self.borrow_mut().unfed_ms = 0;
    }
}

/// Gives the same numbers in every run.
pub struct SimRng(u64);

impl SimRng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
}

impl Csprng for SimRng {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for b in dest.iter_mut() {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *b = (self.0 >> 33) as u8;
        }
    }
}

/// The module's CAN boards on the buses of the simulated car.
pub struct SimCan {
    plant: SharedPlant,
    powered: bool,
    /// When the car's own frames were last heard. It sends each of them once per step.
    heard_ms: u64,
    rx_queue: VecDeque<(CanBusId, CanFrame)>,
}

impl SimCan {
    pub fn new(plant: SharedPlant) -> Self {
        Self {
            plant,
            powered: false,
            heard_ms: 0,
            rx_queue: VecDeque::new(),
        }
    }
}

impl CanBus for SimCan {
    async fn set_power(&mut self, on: bool) -> Result<(), HalError> {
        self.powered = on;
        Ok(())
    }

    async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
        let plant = self.plant.borrow();
        if self.heard_ms != plant.time_ms {
            self.heard_ms = plant.time_ms;
            if self.powered {
                self.rx_queue.extend(plant.can_frames());
            }
        }
        self.rx_queue.pop_front()
    }

    /// The simulated PCM answers requests only while it is powered; otherwise nothing comes
    /// back. The module's own transmissions are never looped back to it.
    async fn send_hs_uds(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError> {
        let mut plant = self.plant.borrow_mut();
        plant.hs_requests_seen += 1;
        self.rx_queue.extend(plant.respond_to_request(id, data));
        Ok(())
    }
}

/// The module's flash, for the module and for a look at what is in it. Fails the scenario when
/// it is written with an output on.
#[derive(Clone)]
pub struct SimFlash {
    plant: SharedPlant,
    flash: Rc<Mutex<MemFlash<'static>>>,
    writes: Rc<Cell<usize>>,
}

impl SimFlash {
    /// Erased flash (leaked: one per vehicle).
    pub fn new(plant: SharedPlant) -> Self {
        let mem = Box::leak(Box::new([0; FLASH_SIZE]));
        Self {
            plant,
            flash: Rc::new(Mutex::new(MemFlash::erased(mem))),
            writes: Rc::default(),
        }
    }

    /// How often the module has written to it or erased a part of it.
    pub fn writes(&self) -> usize {
        self.writes.get()
    }

    fn note_write(&self) {
        self.plant.check_flash_write();
        self.writes.set(self.writes.get() + 1);
    }
}

impl ErrorType for SimFlash {
    type Error = MemFlashError;
}

impl ReadNorFlash for SimFlash {
    const READ_SIZE: usize = MemFlash::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), MemFlashError> {
        self.flash.lock().await.read(offset, bytes).await
    }

    fn capacity(&self) -> usize {
        FLASH_SIZE
    }
}

impl NorFlash for SimFlash {
    const WRITE_SIZE: usize = MemFlash::WRITE_SIZE;
    const ERASE_SIZE: usize = MemFlash::ERASE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), MemFlashError> {
        self.note_write();
        self.flash.lock().await.erase(from, to).await
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), MemFlashError> {
        self.note_write();
        self.flash.lock().await.write(offset, bytes).await
    }
}

impl MultiwriteNorFlash for SimFlash {}

/// What is in the module's two update slots.
#[derive(Default)]
pub struct SlotContent {
    /// The image in the slot that does not run.
    pub buf: Vec<u8>,
    pub staged: bool,
    pending_verify: bool,
    pub marked_valid: bool,
    pub rolled_back: bool,
}

/// The module's update slots, for the module and for a look at what is in them. Fails the
/// scenario when they are written with an output on.
#[derive(Clone)]
pub struct SimSlots {
    plant: SharedPlant,
    content: Rc<RefCell<SlotContent>>,
}

impl SimSlots {
    pub fn new(plant: SharedPlant) -> Self {
        Self {
            plant,
            content: Rc::default(),
        }
    }

    /// The next start runs the image in the other slot, which has yet to prove itself.
    pub fn select_new_image(&self) {
        let buf = self.content.take().buf;
        self.content.replace(SlotContent {
            buf,
            pending_verify: true,
            ..SlotContent::default()
        });
    }

    pub fn borrow(&self) -> Ref<'_, SlotContent> {
        self.content.borrow()
    }

    fn write(&self) -> RefMut<'_, SlotContent> {
        self.plant.check_flash_write();
        self.content.borrow_mut()
    }
}

impl OtaStorage for SimSlots {
    async fn begin(&mut self, image_size: u32) -> Result<(), HalError> {
        let mut content = self.write();
        content.buf = vec![0; image_size as usize];
        content.staged = false;
        Ok(())
    }

    async fn write_chunk(&mut self, offset: u32, data: &[u8]) -> Result<(), HalError> {
        let (from, mut content) = (offset as usize, self.write());
        let slot = content.buf.get_mut(from..from + data.len());
        slot.ok_or(HalError::StorageError)?.copy_from_slice(data);
        Ok(())
    }

    async fn read_back(&mut self, offset: u32, out: &mut [u8]) -> Result<(), HalError> {
        let from = offset as usize;
        out.copy_from_slice(&self.borrow().buf[from..from + out.len()]);
        Ok(())
    }

    async fn finalize_and_stage(&mut self) -> Result<(), HalError> {
        self.write().staged = true;
        Ok(())
    }

    async fn mark_boot_valid(&mut self) -> Result<(), HalError> {
        let mut content = self.write();
        content.pending_verify = false;
        content.marked_valid = true;
        Ok(())
    }

    async fn note_boot(&mut self) -> Result<BootRecord, HalError> {
        Ok(if self.borrow().pending_verify {
            BootRecord::Unconfirmed { boots: 1 }
        } else {
            BootRecord::Confirmed
        })
    }

    async fn rollback(&mut self) -> Result<(), HalError> {
        let mut content = self.write();
        content.pending_verify = false;
        content.rolled_back = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn the_cars_frames_are_heard_once_per_step_and_only_with_power() {
        let plant = SharedPlant::new(SimulatedVehiclePlant::new());
        plant.borrow_mut().wake_bus_for(60_000);
        let mut can = SimCan::new(plant.clone());

        plant.step(10);
        assert!(can.try_recv().await.is_none());
        can.set_power(true).await.unwrap();
        assert!(can.try_recv().await.is_none(), "sent before the power came");

        plant.step(10);
        let sent = plant.borrow().can_frames();
        assert!(!sent.is_empty());
        for frame in sent {
            assert_eq!(can.try_recv().await, Some(frame));
        }
        assert!(can.try_recv().await.is_none());
    }

    #[tokio::test]
    async fn a_short_sleep_ends_in_the_middle_of_a_longer_one() {
        let plant = SharedPlant::new(SimulatedVehiclePlant::new());
        let sleep = async |ms| {
            plant.sleep_ms(ms).await;
            plant.now_ms()
        };
        let (long_ms, short_ms) = tokio::join!(sleep(20), sleep(5));
        assert_eq!((short_ms, long_ms), (5, 20));
    }

    #[tokio::test]
    async fn waiting_in_real_time_takes_no_time_of_the_car() {
        let plant = SharedPlant::new(SimulatedVehiclePlant::new());
        let answer = async {
            let real_time = tokio::time::sleep(Duration::from_millis(2));
            plant.stand_still(real_time).await;
            plant.now_ms()
        };
        let tick = async {
            plant.sleep_ms(5).await;
            plant.now_ms()
        };
        assert_eq!(tokio::join!(answer, tick), (0, 5));
    }

    #[tokio::test]
    #[should_panic(expected = "no tick for 510 ms with an output on")]
    async fn an_output_left_on_without_ticks_fails_the_scenario() {
        let mut plant = SharedPlant::new(SimulatedVehiclePlant::new());
        plant.step(1_000);
        plant.feed();
        plant.set_outputs(OutputMask::M).await.unwrap();
        plant.step(500);
        plant.feed();
        plant.step(500);
        plant.step(10);
    }

    #[tokio::test]
    #[should_panic(expected = "flash written with an output on")]
    async fn a_write_to_flash_with_an_output_on_fails_the_scenario() {
        let mut plant = SharedPlant::new(SimulatedVehiclePlant::new());
        let mut flash = SimFlash::new(plant.clone());
        flash.write(0, &[0; 4]).await.unwrap();
        plant.set_outputs(OutputMask::M).await.unwrap();
        let _ = flash.write(4, &[0; 4]).await;
    }

    #[tokio::test]
    #[should_panic(expected = "flash written with an output on")]
    async fn a_write_to_an_update_slot_with_an_output_on_fails_the_scenario() {
        let mut plant = SharedPlant::new(SimulatedVehiclePlant::new());
        let mut slots = SimSlots::new(plant.clone());
        slots.begin(4).await.unwrap();
        plant.set_outputs(OutputMask::M).await.unwrap();
        let _ = slots.write_chunk(0, &[0; 4]).await;
    }
}
