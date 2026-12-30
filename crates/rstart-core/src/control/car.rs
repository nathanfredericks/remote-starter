use core::future::Future;
use core::marker::PhantomData;
use core::pin::{pin, Pin};

use rstart_proto::{AlertEvent, CommandOutcome, IdleRecord, LockState, TripRecord};

use super::board::{Board, Drivers, TickHooks};
use super::saves::Counter;
use super::ticking::wait_ticking;
use crate::clock::uptime_ms;
use crate::hal::{CanBus, Clock, HardwareWatchdog, RelayOutputs, SafetyInputs};
use crate::inputs::InputFilter;
use crate::{
    BleWindowController, DriveEvents, DriveMonitor, EngineView, FobCommand, HalError, IdleTracker,
    IgnitionState, IgnitionSupervisor, InputSnapshot, TripQueue, VehicleCanState, WallClock,
};

/// The inputs are known again after this much ticking (ms): longer than the brake's filter.
const INPUTS_FRESH_MS: u64 = 30;
/// How long the expander may take to answer after its reset was held for a rest (ms). The heartbeat
/// has to charge its circuit first.
const EXPANDER_WAKE_MAX_MS: u64 = 1_500;

/// Most frames taken from the CAN buses at a time.
const MAX_FRAMES_PER_TICK: usize = 24;

/// What the ticks know of the car. Only data: a change here switches nothing.
pub struct CarState {
    /// Ignition state machine.
    pub supervisor: IgnitionSupervisor,
    /// Decoded CAN state.
    pub can: VehicleCanState,
    /// Newest input snapshot (battery voltage already calibrated).
    pub snap: InputSnapshot,
    /// Newest engine readings.
    pub engine: EngineView,
    /// `true` when the last expander probe was answered.
    pub expander_ok: bool,
    /// Parked place, trip in progress, park and fill-up detection.
    pub drive: DriveMonitor,
    pub idle_tracker: IdleTracker,
    /// The record of a finished remote run, until the main loop takes it. There is never a
    /// second one: the next run begins in a later pass of that loop.
    pub idle_done: Option<IdleRecord>,
    pub wall: WallClock,
    /// Bluetooth update window, opened only by the signed `EnableBleOta` command.
    pub ble_window: BleWindowController,
    /// Trips the relay has not acknowledged.
    pub trips: TripQueue,
    /// `trips` holds a change (a new record or an ack) that is not yet in flash.
    pub trips_dirty: bool,
    alerts: [Option<AlertEvent>; 6],
}

impl CarState {
    /// `trips` are those the last boot left.
    pub fn new(
        supervisor: IgnitionSupervisor,
        can: VehicleCanState,
        drive: DriveMonitor,
        wall: WallClock,
        trips: TripQueue,
    ) -> Self {
        Self {
            supervisor,
            idle_tracker: IdleTracker::new(*can.config()),
            idle_done: None,
            can,
            // Until the first read, the brake counts as pressed.
            snap: InputSnapshot {
                brake: true,
                ..InputSnapshot::default()
            },
            engine: EngineView::default(),
            expander_ok: false,
            drive,
            wall,
            ble_window: BleWindowController::new(),
            trips,
            trips_dirty: false,
            alerts: [None; 6],
        }
    }

    /// Keeps an alert until the main loop takes it.
    pub fn push_alert(&mut self, alert: AlertEvent) {
        if let Some(slot) = self.alerts.iter_mut().find(|s| s.is_none()) {
            *slot = Some(alert);
        }
    }

    /// A tick has raised an alert that nobody has taken yet.
    pub(super) const fn has_alert(&self) -> bool {
        self.alerts[0].is_some()
    }

    /// Takes the oldest alert raised by a tick, if any.
    pub(super) fn take_alert(&mut self) -> Option<AlertEvent> {
        let first = self.alerts[0].take();
        if first.is_some() {
            self.alerts.rotate_left(1);
        }
        first
    }

    /// Queues a finished trip for the relay. `true` if the queue was full and lost its oldest.
    pub(super) fn queue_trip(&mut self, trip: TripRecord) -> bool {
        self.trips_dirty = true;
        self.trips.push(trip)
    }

    /// Follows a remote run and keeps its record once it is over.
    fn observe_idle(&mut self, now_ms: u64) {
        if let Some(outcome) = self.supervisor.idle_stop_outcome() {
            self.idle_tracker.stopping(outcome);
        }
        let done = self.idle_tracker.update(
            now_ms,
            self.supervisor.state(),
            self.can.maf_x100.map(|v| (v, self.can.maf_updated_ms)),
            self.can.fuel_pct_x2,
            self.drive.trip.last_parked_fix(),
            self.wall.unix_s(now_ms).unwrap_or(0),
        );
        self.idle_done = done.or(self.idle_done);
    }

    fn observe_drive(&mut self, now_ms: u64) -> DriveEvents {
        let wall_unix = self.wall.unix_s(now_ms).unwrap_or(0);
        let state = self.supervisor.state();
        self.drive.update(now_ms, state, &self.can, wall_unix)
    }
}

/// Proof that every output is off and no fob press is waiting, which a write to flash needs: it
/// stops the CPU, and with it the safety tick.
///
/// It borrows the [`Car`], so nothing can be switched on while there is one. This does not
/// compile:
/// ```compile_fail,E0502
/// use rstart_core::control::{Board, Car};
/// async fn save<B: Board>(car: &mut Car<B>) {
///     let permit = car.flash();
///     car.tick().await;
///     drop(permit);
/// }
/// ```
/// With the permit given back first it does:
/// ```
/// use rstart_core::control::{Board, Car};
/// async fn save<B: Board>(car: &mut Car<B>) {
///     let permit = car.flash();
///     drop(permit);
///     car.tick().await;
/// }
/// ```
pub struct FlashPermit<'a>(PhantomData<&'a ()>);

/// Something that writes to flash. Only a [`FlashPermit`] opens it.
pub(super) struct Guarded<T>(T);

impl<T> Guarded<T> {
    pub(super) const fn new(writer: T) -> Self {
        Self(writer)
    }

    pub(super) fn open<'a>(&'a mut self, _: &'a FlashPermit<'_>) -> &'a mut T {
        &mut self.0
    }
}

/// What a [`Car`] works with.
pub struct CarDrivers<B: Board> {
    pub outputs: B::Outputs,
    pub inputs: B::Inputs,
    pub filter: InputFilter,
    pub can: B::Can,
    pub alive: B::Alive,
    pub clock: B::Clock,
    pub hooks: B::Hooks,
    /// The time from one tick to the next.
    pub tick_ms: u64,
}

/// Whether the outputs can be used. A module that never rests always has them [`Self::InUse`].
#[derive(Clone, Copy, PartialEq)]
enum Expander {
    InUse,
    /// KILL holds it in reset. It stays so between two rests.
    HeldForRest,
    /// Let go at this time, and not yet known to work.
    Waking {
        since_ms: u64,
    },
}

/// The drivers that touch the car, and the safety tick that serves them. Only a bench build lends
/// the outputs to anything else, its console.
///
/// [`Self::tick`] reports in to the heartbeat, reads the sense inputs, runs the ignition
/// supervisor (so a pressed brake is a KILL within one tick plus the 20 ms brake filter), keeps
/// the CAN buses read and follows the drive. Everything slow is waited for in [`Self::guard`],
/// which keeps ticking: a slow cellular exchange can neither delay a KILL nor starve the
/// heartbeat.
pub struct Car<B: Board> {
    pub state: CarState,
    drivers: CarDrivers<B>,
    last_tick_ms: u64,
    /// The brake was read pressed while the last poll of the supervisor still ran.
    brake_during_poll: bool,
    /// [`Self::shut_down`] holds every output off.
    down: bool,
    expander: Expander,
    /// The ticks have gone on since then.
    awake_since_ms: u64,
    /// Ignition state, inputs and [`CarState::expander_ok`] as last printed.
    printed: (IgnitionState, InputSnapshot, bool),
}

impl<B: Board> Car<B> {
    /// Nothing is read or written yet.
    pub(super) fn new(drivers: CarDrivers<B>, state: CarState) -> Self {
        Self {
            state,
            awake_since_ms: drivers.clock.now_ms(),
            expander: Expander::InUse,
            drivers,
            last_tick_ms: 0,
            brake_during_poll: false,
            down: false,
            printed: (IgnitionState::Parked, InputSnapshot::default(), false),
        }
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.drivers.clock.now_ms()
    }

    pub(super) fn clock(&self) -> B::Clock {
        self.drivers.clock.clone()
    }

    /// `true` while any output may be on or a fob press is waiting.
    pub fn outputs_busy(&self) -> bool {
        !self.down && (self.state.supervisor.outputs_busy() || self.drivers.hooks.outputs_on())
    }

    /// `true` while the link may be set up again, slow modem start-up included: with every output
    /// idle, and during a remote run.
    pub(super) fn reconnect_allowed(&self) -> bool {
        crate::session::reconnect_allowed(
            self.state.supervisor.state(),
            self.outputs_busy(),
            self.state.supervisor.fob_busy(),
        )
    }

    /// Leave to write to flash. `None` while [`Self::outputs_busy`].
    pub fn flash(&self) -> Option<FlashPermit<'_>> {
        (!self.outputs_busy()).then_some(FlashPermit(PhantomData))
    }

    /// Runs `job`, which writes to flash for longer than a tick, and ticks meanwhile. Those ticks
    /// cannot switch anything on: every command comes from the main loop, which waits here.
    /// `None` while [`Self::outputs_busy`].
    pub(super) async fn write_ticking<T>(
        &mut self,
        job: impl AsyncFnOnce(FlashPermit<'_>) -> T,
    ) -> Option<T> {
        if self.outputs_busy() {
            return None;
        }
        let job = pin!(job(FlashPermit(PhantomData)));
        Some(self.guard(job).await)
    }

    /// One supervisory pass, for the main loop.
    pub async fn tick(&mut self) {
        self.tick_inner(false).await;
    }

    /// Waits for `fut` and ticks meanwhile.
    pub(super) async fn guard<F: Future>(&mut self, fut: Pin<&mut F>) -> F::Output {
        let (clock, tick_ms) = (self.clock(), self.drivers.tick_ms);
        wait_ticking(&clock, tick_ms, fut, async || self.tick_inner(true).await).await
    }

    async fn guarded_sleep(&mut self, ms: u64) {
        let clock = self.clock();
        self.guard(pin!(clock.sleep_ms(ms))).await;
    }

    /// Runs `work`, which holds the CPU for longer than a tick, with a tick right before and
    /// right after it, so that a pressed brake waits for no more than `work`.
    pub(super) async fn between_ticks<T>(&mut self, work: impl FnOnce() -> T) -> T {
        self.tick_inner(true).await;
        let out = work();
        self.tick_inner(true).await;
        out
    }

    /// Waits one tick period, taking CAN frames as they arrive (checked every 1 ms: the
    /// `MCP2515` holds only two frames and has no interrupt line).
    pub async fn idle(&mut self) {
        let end_ms = self.now_ms().saturating_add(self.drivers.tick_ms);
        loop {
            self.take_frames(self.now_ms()).await;
            if self.now_ms() >= end_ms {
                return;
            }
            self.drivers.clock.sleep_ms(1).await;
        }
    }

    async fn take_frames(&mut self, now_ms: u64) {
        for _ in 0..MAX_FRAMES_PER_TICK {
            let Some((bus, frame)) = self.drivers.can.try_recv().await else {
                return;
            };
            self.state.can.on_frame(bus, frame, now_ms);
        }
    }

    async fn tick_inner(&mut self, in_guard: bool) {
        self.drivers.alive.feed();
        let now_ms = self.now_ms();
        // First, so that the engine readings below are as fresh as possible.
        self.take_frames(now_ms).await;
        if now_ms.saturating_sub(self.last_tick_ms) < self.drivers.tick_ms {
            return;
        }
        self.last_tick_ms = now_ms;

        self.read_inputs(now_ms);
        // The session self-test takes seconds, so it runs only from the main loop, never in the
        // middle of a modem exchange.
        self.state.supervisor.self_test_allowed = !in_guard;
        if let Some(alert) = self.poll_supervisor(now_ms).await {
            self.push_alert(alert);
        }
        self.cut_off_on_low_fuel(now_ms).await;
        if self.state.supervisor.state() != IgnitionState::Parked {
            self.wake_outputs();
        }
        // The expander's probe comes after the brake was acted on: a held I2C bus makes it take
        // tens of milliseconds.
        self.probe_expander(now_ms).await;
        self.state.observe_idle(now_ms);
        self.follow_drive(now_ms);
        let _ = self.serve_can(now_ms).await;

        let drivers = Drivers {
            outputs: &mut self.drivers.outputs,
            inputs: &self.drivers.inputs,
            can: &self.drivers.can,
        };
        self.drivers
            .hooks
            .after_tick(now_ms, in_guard, &mut self.state, drivers)
            .await;
        self.print_changes();
    }

    /// Takes in the sense inputs and what the CAN frames say by now.
    fn read_inputs(&mut self, now_ms: u64) {
        let mut snap = self
            .drivers
            .filter
            .update(now_ms, self.drivers.inputs.read_raw());
        snap.expander_ok = self.state.expander_ok;
        snap.brake |= core::mem::take(&mut self.brake_during_poll);
        if self.is_awake_again(now_ms, snap.expander_ok) {
            self.expander = Expander::InUse;
        }
        let expander_failed = !snap.expander_ok && self.expander == Expander::InUse;
        let state = &mut self.state;
        state.snap = snap;
        if state.supervisor.state() != IgnitionState::Parked {
            state.can.note_own_wake(now_ms);
        }
        state.can.expire_stale(now_ms);
        state.can.update_charging(now_ms, snap.vbat_mv);
        state.engine = state.can.engine_view(now_ms);
        // Someone is in the car, or the outputs that press the fob can no longer be trusted.
        if snap.brake || expander_failed || state.supervisor.state().is_driving_key() {
            state.can.forget_lock_press();
        }
    }

    /// Polls the supervisor. No tick runs during the seconds of its session self-test, so the
    /// brake is read alongside and a press is handed to the next poll.
    async fn poll_supervisor(&mut self, now_ms: u64) -> Option<AlertEvent> {
        let (state, drivers) = (&mut self.state, &mut self.drivers);
        let (snap, engine) = (state.snap, state.engine);
        let poll = state
            .supervisor
            .poll(now_ms, snap, engine, &mut drivers.outputs);
        wait_ticking(&drivers.clock, drivers.tick_ms, pin!(poll), async || {
            let (now_ms, raw) = (drivers.clock.now_ms(), drivers.inputs.read_raw());
            self.brake_during_poll |= drivers.filter.update(now_ms, raw).brake;
        })
        .await
    }

    async fn cut_off_on_low_fuel(&mut self, now_ms: u64) {
        let state = &mut self.state;
        let alert = state
            .supervisor
            .check_live_fuel_cutoff(now_ms, state.can.fuel_pct_x2, &mut self.drivers.outputs)
            .await;
        if let Some(alert) = alert {
            self.push_alert(alert);
        }
    }

    /// Asks whether the expander still answers and has its outputs set up. No answer is expected
    /// while KILL holds its `/RESET`.
    async fn probe_expander(&mut self, now_ms: u64) {
        if self.expander == Expander::HeldForRest {
            return;
        }
        let probe = self.drivers.outputs.probe().await;
        self.state.expander_ok = probe.is_ok();
        if probe == Err(HalError::OutputsReset) {
            self.state
                .supervisor
                .expander_was_reset(now_ms, &mut self.drivers.outputs)
                .await;
        }
    }

    /// Follows the drive: alerts and a finished trip wait for the main loop.
    fn follow_drive(&mut self, now_ms: u64) {
        let found = self.state.observe_drive(now_ms);
        for alert in [found.parked, found.refuel].into_iter().flatten() {
            self.push_alert(alert);
        }
        if let Some(trip) = found.trip {
            self.queue_trip(trip);
        }
    }

    /// CAN power and the engine requests. The first request that fails is the last one of this
    /// tick: without an acknowledgement each one takes 20 ms.
    async fn serve_can(&mut self, now_ms: u64) -> Result<(), HalError> {
        let hooks_want_can = self.drivers.hooks.wants_can(now_ms);
        let supervisor = &self.state.supervisor;
        let (seen, can) = (&mut self.state.can, &mut self.drivers.can);
        let ignition = supervisor.state();
        // Charging voltage alone may be a battery charger: the parked listen then finds a real
        // key drive within `can_parked_sample_interval_ms`.
        let keep_on = ignition != IgnitionState::Parked || hooks_want_can;
        if !supervisor.reduced {
            let _ = seen.update_power(now_ms, keep_on, can).await;
        }
        let want_engine = supervisor.wants_engine_poll()
            || ((seen.key_drive_likely(now_ms) || hooks_want_can || ignition.is_driving_key())
                && !supervisor.hs_listen_only());
        seen.maybe_poll_engine(now_ms, want_engine, can).await?;
        // The slower requests. Nothing is sent while the session is in its passive listen checks.
        if !supervisor.hs_listen_only() {
            let remote_running = matches!(ignition, IgnitionState::RemoteRunning { .. });
            seen.maybe_poll_fuel(now_ms, can).await?;
            seen.maybe_poll_coolant(now_ms, remote_running, can).await?;
            seen.maybe_poll_odometer(now_ms, can).await?;
            seen.maybe_poll_maf(now_ms, can).await?;
        }
        Ok(())
    }

    fn push_alert(&mut self, alert: AlertEvent) {
        self.tell_hooks(&alert);
        self.state.push_alert(alert);
    }

    /// Tells the hooks of an alert. The main loop does so for those that it finds itself.
    pub(super) fn tell_hooks(&mut self, alert: &AlertEvent) {
        self.drivers.hooks.on_alert(alert);
    }

    /// Queues a finished trip for the relay. Only a full queue loses one, and then its oldest.
    pub(super) fn queue_trip(&mut self, trip: TripRecord) {
        if self.state.queue_trip(trip) {
            B::print(format_args!(
                "trips: queue full, the oldest unsent trip was dropped"
            ));
        }
    }

    /// Prints one line when the ignition state, a sense input or the expander changes.
    fn print_changes(&mut self) {
        let (state, snap) = (self.state.supervisor.state(), self.state.snap);
        let expander_ok = self.state.expander_ok;
        let (old_state, old_snap, old_expander_ok) =
            core::mem::replace(&mut self.printed, (state, snap, expander_ok));
        if core::mem::discriminant(&state) != core::mem::discriminant(&old_state) {
            B::print(format_args!("state: {state:?}"));
        }
        if snap.brake != old_snap.brake {
            let brake = if snap.brake { "pressed" } else { "released" };
            B::print(format_args!("brake: {brake}"));
        }
        if snap.start_sense != old_snap.start_sense {
            let level = if snap.start_sense { "high" } else { "low" };
            B::print(format_args!("start sense: {level}"));
        }
        if expander_ok != old_expander_ok {
            let answer = match expander_ok {
                true => "answers",
                false if self.expander == Expander::HeldForRest => "held in reset",
                false => "no answer",
            };
            let at_ms = uptime_ms(self.last_tick_ms);
            B::print(format_args!("expander: {answer} at t={at_ms}"));
        }
    }

    /// Nothing in the car needs a tick for the next seconds, as far as the last ticks could tell.
    pub(super) fn may_rest(&self) -> bool {
        let (state, supervisor) = (&self.state, &self.state.supervisor);
        supervisor.state() == IgnitionState::Parked
            // Ends by itself after a while, with a restart.
            && !supervisor.reduced
            && !self.outputs_busy()
            && !state.can.can_powered
            && !state.snap.brake
            && !state.snap.start_sense
            && !state.ble_window.is_armed()
            && self.inputs_are_fresh(self.now_ms())
    }

    /// The time until CAN is listened to again.
    pub(super) fn until_listen_ms(&self) -> u64 {
        let next_ms = self.state.can.next_listen_ms();
        next_ms.map_or(u64::MAX, |at_ms| at_ms.saturating_sub(self.now_ms()))
    }

    /// Before a rest: KILL holds the expander in reset, unless it still does.
    pub(super) fn begin_rest(&mut self) {
        if self.expander != Expander::HeldForRest {
            self.drivers.outputs.hold_reset(true);
            self.expander = Expander::HeldForRest;
            self.state.expander_ok = false;
        }
    }

    /// The module has rested: the inputs are not known until they were read for a while.
    pub(super) fn note_wake(&mut self) {
        self.awake_since_ms = self.now_ms();
    }

    fn inputs_are_fresh(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.awake_since_ms) >= INPUTS_FRESH_MS
    }

    /// The last tick read the inputs long enough after a rest.
    pub(super) fn inputs_known(&self) -> bool {
        self.inputs_are_fresh(self.last_tick_ms)
    }

    /// Lets the expander go after a rest. The ticks then set it up, with every output off.
    pub(super) fn wake_outputs(&mut self) {
        if self.expander == Expander::HeldForRest {
            self.drivers.outputs.hold_reset(false);
            self.expander = Expander::Waking {
                since_ms: self.now_ms(),
            };
        }
    }

    /// Whether the wait after [`Self::wake_outputs`] is over: the expander works and the inputs
    /// are fresh, or it has had its time.
    fn is_awake_again(&self, now_ms: u64, expander_ok: bool) -> bool {
        let Expander::Waking { since_ms } = self.expander else {
            return false;
        };
        (expander_ok && self.inputs_are_fresh(now_ms))
            || now_ms.saturating_sub(since_ms) >= EXPANDER_WAKE_MAX_MS
    }

    /// Before an output is used: waits, ticking, until the expander works after a rest and the
    /// inputs are fresh. `false` when it does not answer in time. Without a rest it is `true` at
    /// once: then the write to the outputs finds out.
    pub async fn outputs_ready(&mut self) -> bool {
        self.wake_outputs();
        if self.expander == Expander::InUse {
            return true;
        }
        while self.expander != Expander::InUse {
            // Longer than a tick, so that `guard` ticks.
            self.guarded_sleep(2 * self.drivers.tick_ms).await;
        }
        self.state.snap.expander_ok
    }

    /// Before a command acts on the outputs: ends the bench outputs, if any are on; a fob
    /// press in progress is never cut short. Then waits, ticking, until a fob output may go on,
    /// also when the bench outputs ended by themselves: the supervisor does not know of them.
    pub(super) async fn end_bench_outputs(&mut self) {
        let drivers = &mut self.drivers;
        let wait_ms = drivers
            .hooks
            .end_outputs(&self.state, &mut drivers.outputs)
            .await;
        self.guarded_sleep(wait_ms).await;
    }

    /// Before the counter of a start is saved: ends the bench outputs and waits, ticking, until
    /// every accepted fob command has been pressed, since nothing is written to flash meanwhile.
    /// Does not wait for them during a session, where a start is refused.
    pub(super) async fn make_room_for_start(&mut self) {
        self.end_bench_outputs().await;
        while self.state.supervisor.fob_busy() && !self.state.supervisor.state().is_session() {
            // Longer than a tick, so that `guard` ticks.
            self.guarded_sleep(4 * self.drivers.tick_ms).await;
        }
    }

    /// Runs a signed start. `saved` proves that its counter is in flash, so that nobody can send
    /// it again after a power loss.
    pub(super) fn start(
        &mut self,
        saved: Option<Counter>,
        run_s: u16,
        battery_refuses: bool,
    ) -> CommandOutcome {
        let now_ms = self.now_ms();
        let state = &mut self.state;
        let outcome = state.supervisor.start(
            now_ms,
            state.snap,
            state.engine,
            battery_refuses,
            state.can.fuel_pct_x2,
            run_s,
            saved.as_ref(),
        );
        if let (CommandOutcome::Confirmed, Some(counter)) = (outcome, saved) {
            state.idle_tracker.arm(counter.get());
            state.can.reset_warmup_alert();
            state.ble_window.close();
        }
        outcome
    }

    pub(super) async fn stop(&mut self) -> CommandOutcome {
        self.end_bench_outputs().await;
        let now_ms = self.now_ms();
        self.state
            .supervisor
            .request_stop(now_ms, &mut self.drivers.outputs)
            .await
    }

    pub async fn press(&mut self, button: FobCommand) -> CommandOutcome {
        self.end_bench_outputs().await;
        let now_ms = self.now_ms();
        let (supervisor, outputs) = (&mut self.state.supervisor, &mut self.drivers.outputs);
        let outcome = match button {
            FobCommand::Trunk => {
                let engine = self.state.engine;
                supervisor
                    .request_trunk_release(now_ms, engine, outputs)
                    .await
            }
            _ => supervisor.request_fob(now_ms, button, outputs).await,
        };
        if outcome == CommandOutcome::Confirmed {
            let can = &mut self.state.can;
            match button {
                FobCommand::Lock => can.note_lock_press(now_ms, LockState::Locked),
                FobCommand::Unlock => can.note_lock_press(now_ms, LockState::Unlocked),
                FobCommand::Trunk | FobCommand::Panic => can.note_own_wake(now_ms),
            }
        }
        outcome
    }

    /// Reads the cabin sensor's pin (mV). `None` while its supply is off.
    pub(super) fn cabin_mv(&mut self) -> Option<u16> {
        if !self.drivers.outputs.is_aux_on() {
            return None;
        }
        self.drivers.inputs.cabin_mv()
    }

    /// Switches the cabin sensor's supply. Writes nothing to switch it off when it is off.
    pub(super) async fn set_cabin_power(&mut self, on: bool) -> Result<(), HalError> {
        if !on && !self.drivers.outputs.is_aux_on() {
            return Ok(());
        }
        self.drivers.outputs.set_aux_power(on).await
    }

    /// KILL, then CAN off: before a deep sleep, with no tick after it. From here on flash may be
    /// written.
    pub(super) async fn shut_down(&mut self) {
        self.drivers.outputs.force_hardware_reset().await;
        self.down = true;
        let _ = self.drivers.can.set_power(false).await;
    }

    #[cfg(any(test, feature = "bench"))]
    pub(super) fn read_raw_inputs(&mut self) -> crate::RawInputs {
        self.drivers.inputs.read_raw()
    }

    /// What the bench console needs to switch an output on.
    #[cfg(any(test, feature = "bench"))]
    pub fn bench_parts(&mut self) -> (&mut B::Hooks, &mut CarState, &mut B::Outputs) {
        let drivers = &mut self.drivers;
        (&mut drivers.hooks, &mut self.state, &mut drivers.outputs)
    }
}

#[cfg(test)]
mod tests {
    use rstart_proto::FaultCode;

    use super::*;
    use crate::testing::trip;
    use crate::{IgnitionConfig, PersistentState, TRIP_QUEUE_CAP};

    fn parked_car() -> CarState {
        let can = VehicleCanState::new();
        let drive = DriveMonitor::new(*can.config(), &PersistentState::default(), 0);
        let supervisor = IgnitionSupervisor::with_config(IgnitionConfig::default_config());
        CarState::new(supervisor, can, drive, WallClock::new(), TripQueue::new())
    }

    #[test]
    fn nothing_is_taken_for_safe_before_the_first_reading() {
        let car = parked_car();
        assert!(car.snap.brake);
        assert!(!car.snap.expander_ok);
        assert_eq!((car.engine.rpm, car.engine.speed_kmh), (None, None));
    }

    #[test]
    fn alerts_are_taken_in_the_order_they_came() {
        let mut car = parked_car();
        let alerts = [
            AlertEvent::RemoteStartExpired,
            AlertEvent::Fault(FaultCode::LowFuelCutoff),
            AlertEvent::LowBatteryWarning { vbat_mv: 11_900 },
        ];
        car.push_alert(alerts[0]);
        car.push_alert(alerts[1]);
        assert_eq!(car.take_alert(), Some(alerts[0]));
        car.push_alert(alerts[2]);
        assert_eq!(car.take_alert(), Some(alerts[1]));
        assert_eq!(car.take_alert(), Some(alerts[2]));
        assert_eq!(car.take_alert(), None);
    }

    #[test]
    fn six_alerts_wait_and_a_seventh_does_not_push_one_out() {
        let mut car = parked_car();
        let alert = |vbat_mv| AlertEvent::LowBatteryWarning { vbat_mv };
        for n in 1..=7 {
            car.push_alert(alert(n));
        }
        for n in 1..=6 {
            assert_eq!(car.take_alert(), Some(alert(n)));
        }
        assert_eq!(car.take_alert(), None);
    }

    #[test]
    fn a_queued_trip_waits_for_flash_and_only_a_full_queue_loses_one() {
        let mut car = parked_car();
        assert!(!car.trips_dirty);
        for id in 0..TRIP_QUEUE_CAP as u32 {
            assert!(!car.queue_trip(trip(id)));
            assert!(car.trips_dirty);
        }
        assert!(car.queue_trip(trip(TRIP_QUEUE_CAP as u32)));
        assert_eq!(car.trips.peek_oldest().map(|t| t.trip_id), Some(1));
    }
}
