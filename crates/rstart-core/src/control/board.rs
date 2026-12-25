use core::fmt::Arguments;

use embedded_storage_async::nor_flash::MultiwriteNorFlash;
use rstart_proto::AlertEvent;

use super::CarState;
use crate::hal::{
    BleRadio, CanBus, CellularModem, Clock, Csprng, HardwareWatchdog, OtaStorage, RelayOutputs,
    SafetyInputs,
};

/// The drivers of one module: the real one, the simulator's, or those of a test.
pub trait Board: Sized {
    /// Its copies all show the same time.
    type Clock: Clock + Clone;
    type Outputs: RelayOutputs;
    type Inputs: SafetyInputs;
    type Can: CanBus;
    /// Fed by every tick. Without that the heartbeat stops, and later the watchdog restarts the
    /// module.
    type Alive: HardwareWatchdog;
    type Modem: CellularModem;
    type Radio: BleRadio;
    /// The flash of [`super::Saves`] and [`super::Journal`]. Its copies are all the same flash.
    type Flash: MultiwriteNorFlash + Clone;
    /// The two update slots.
    type Slots: OtaStorage;
    type Rng: Csprng;
    /// [`NoHooks`], except in a bench build.
    type Hooks: TickHooks<Self::Outputs, Self::Inputs, Self::Can>;

    /// Prints one line on the console.
    fn print(line: Arguments<'_>);
    /// Forgets how often the module has crashed: those crashes were of an image that no longer
    /// runs.
    fn forget_crashes();
}

/// What the bench console and the stop tests add to a tick. No method has a default, so that
/// neither can forget one. `O`, `I` and `C` are the drivers of outputs, inputs and CAN.
#[allow(async_fn_in_trait)]
pub trait TickHooks<O, I, C> {
    /// `true` while an output is on that the supervisor does not know of.
    fn outputs_on(&self) -> bool;
    /// `true` to power the CAN boards and ask the engine for RPM although the car is parked.
    fn wants_can(&mut self, now_ms: u64) -> bool;
    /// `alert` was raised.
    fn on_alert(&mut self, alert: &AlertEvent);
    /// The end of a tick that began at `now_ms`. With `in_guard` the main loop waits for
    /// something slow, and nothing may be switched on.
    async fn after_tick(
        &mut self,
        now_ms: u64,
        in_guard: bool,
        state: &mut CarState,
        drivers: Drivers<'_, O, I, C>,
    );
    /// Switches off what [`Self::outputs_on`] tells of. Returns how much longer (ms) every fob
    /// output must stay off after that.
    async fn end_outputs(&mut self, state: &CarState, outputs: &mut O) -> u64;
    /// `true` when something was switched off by hand since the last [`Self::end_outputs`]: a
    /// start that waits must not begin.
    fn cancelled(&self) -> bool;
}

/// The drivers as [`TickHooks::after_tick`] gets them.
pub struct Drivers<'a, O, I, C> {
    pub outputs: &'a mut O,
    pub inputs: &'a I,
    pub can: &'a C,
}

/// Adds nothing.
pub struct NoHooks;

impl<O, I, C> TickHooks<O, I, C> for NoHooks {
    fn outputs_on(&self) -> bool {
        false
    }

    fn wants_can(&mut self, _: u64) -> bool {
        false
    }

    fn on_alert(&mut self, _: &AlertEvent) {}

    async fn after_tick(&mut self, _: u64, _: bool, _: &mut CarState, _: Drivers<'_, O, I, C>) {}

    async fn end_outputs(&mut self, _: &CarState, _: &mut O) -> u64 {
        0
    }

    fn cancelled(&self) -> bool {
        false
    }
}
