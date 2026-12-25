//! Ignition, start-sequence, takeover and fob-press state machines.
//!
//! The start sequence:
//!
//! 1. Heartbeat and KILL self-tests, with every output off.
//! 2. Car-awake check: listen on HS-CAN with `M` off. A frame means the car is awake and the
//!    session is abandoned with no fault.
//! 3. `M` on, `START_SENSE` low. Listen again; a frame now also abandons the session with
//!    no fault.
//! 4. Bypass trigger, wait (a frame still abandons the session), `RUN`.
//! 5. Wait for a PID `0x0C` reply of 0 rpm (no START request without it).
//! 6. START request: one short pulse, or held until the engine runs, by
//!    [`StartMode`]. `START_SENSE` must read high during the request and low after it.
//!    One crank attempt per start command.
//! 7. Engine running: `ACC` on, bypass trigger released, run timer started.
//!
//! Every abort is a KILL ([`RelayOutputs::force_hardware_reset`]), which drops `M` and with
//! it everything else. The brake pedal, road speed above zero and a gear other than Park are
//! takeover KILLs; so is the START wire rising again after it read low with our START off (the
//! owner cranking on the key). There is no key-sense input and no anti-grind relay.
//!
//! The four fob outputs (LOCK, UNLOCK, TRUNK and HORN, which presses the fob's panic
//! button) are driven by one press engine: one button at a time, a release gap after every
//! press, never with START or within [`FOB_START_HOLDOFF_MS`] after it, and a queue of
//! [`FOB_QUEUE_LEN`] commands.

use rstart_proto::{
    AlertEvent, CommandOutcome, FaultCode, IdleOutcome, RefusalReason, VehicleState,
};

use crate::config::{vbat_plausible, IgnitionConfig, StartMode};
use crate::control::Counter;
use crate::hal::{EngineView, InputSnapshot, OutputMask, RelayOutputs};

/// Why a KILL was issued; decides what the watch window after it concludes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum KillReason {
    /// Brake pedal, road speed or gear: the driver may be taking over on the key.
    Takeover,
    /// Stop command, run timer, stall or low fuel: the engine is expected to stop.
    Stop,
    /// A failed start or a fault: as `Stop`, followed by the fault cooldown.
    Fault,
}

/// Internal ignition supervisor state.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum IgnitionState {
    /// Engine off, no session.
    Parked,
    /// Heartbeat and KILL self-tests, every output off.
    SelfTest {
        /// `true` once the self-test has run and passed.
        done: bool,
    },
    /// Car-awake check: `M` off, listening on HS-CAN and watching the START wire.
    AwakeCheck {
        /// Monotonic timestamp (ms) when listening began.
        started_ms: u64,
    },
    /// `M` on: settle, then the HS-CAN listen with `RUN` off.
    MasterCheck {
        /// Monotonic timestamp (ms) when `M` turned on.
        started_ms: u64,
        /// `true` once `M` has been on for `m_settle_ms` with the expander answering.
        m_ok: bool,
    },
    /// `M` and the bypass trigger on, waiting to add `RUN`.
    Bypass {
        /// Monotonic timestamp (ms) when the bypass trigger turned on.
        started_ms: u64,
    },
    /// `RUN` on, waiting for a 0 rpm reply (and an idle fob) before the START request.
    WakeWait {
        /// Monotonic timestamp (ms) when `RUN` turned on.
        started_ms: u64,
    },
    /// START requested; waiting for the engine to run.
    Cranking {
        /// Monotonic timestamp (ms) when the START output turned on.
        started_ms: u64,
        /// `true` once `START_SENSE` has read high inside its window.
        sense_ok: bool,
    },
    /// Engine running; adding `ACC` and releasing the bypass trigger.
    PostCrank {
        /// Monotonic timestamp (ms) when the engine was confirmed running.
        running_ms: u64,
    },
    /// Engine running under the module; watching for stall, brake, speed and the run timer.
    RemoteRunning {
        /// Timestamp (ms) when RPM dropped below `stall_rpm_threshold`.
        stall_since_ms: Option<u64>,
    },
    /// After a KILL: watching whether the engine keeps running.
    HandingOff {
        /// Monotonic timestamp (ms) of the KILL.
        started_ms: u64,
        /// Why the KILL was issued.
        reason: KillReason,
        /// The engine ran under the module until the KILL.
        engine_ran: bool,
    },
    /// The owner is driving on the key.
    DrivingKey {
        /// Timestamp (ms) since which the engine has been seen off.
        off_since_ms: Option<u64>,
    },
    /// Lockout after a failed start or a fault.
    FaultCooldown {
        /// Monotonic timestamp (ms) when the cooldown expires.
        until_ms: u64,
    },
}

impl IgnitionState {
    /// `true` while the owner is driving on the key.
    pub const fn is_driving_key(&self) -> bool {
        matches!(self, Self::DrivingKey { .. })
    }

    /// `true` from the start request until the session ends (KILL, stop or expiry).
    pub const fn is_session(&self) -> bool {
        matches!(
            self,
            Self::SelfTest { .. }
                | Self::AwakeCheck { .. }
                | Self::MasterCheck { .. }
                | Self::Bypass { .. }
                | Self::WakeWait { .. }
                | Self::Cranking { .. }
                | Self::PostCrank { .. }
                | Self::RemoteRunning { .. }
        )
    }

    /// `true` while the module is running the engine (`PostCrank` or `RemoteRunning`).
    pub const fn is_remote_run(&self) -> bool {
        matches!(self, Self::PostCrank { .. } | Self::RemoteRunning { .. })
    }
}

/// A fob button command: one or more presses of one fob button.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FobCommand {
    /// `lock_presses` presses of LOCK.
    Lock,
    /// `unlock_presses` presses of UNLOCK.
    Unlock,
    /// `trunk_presses` presses of TRUNK.
    Trunk,
    /// `panic_presses` presses of the panic button (the HORN output).
    Panic,
}

impl FobCommand {
    /// The output this command presses.
    pub const fn output(self) -> OutputMask {
        match self {
            Self::Lock => OutputMask::LOCK,
            Self::Unlock => OutputMask::UNLOCK,
            Self::Trunk => OutputMask::TRUNK,
            Self::Panic => OutputMask::HORN,
        }
    }

    /// How many presses `config` gives this command.
    pub const fn presses(self, config: &IgnitionConfig) -> u8 {
        match self {
            Self::Lock => config.lock_presses,
            Self::Unlock => config.unlock_presses,
            Self::Trunk => config.trunk_presses,
            Self::Panic => config.panic_presses,
        }
    }
}

/// Fob commands that may wait behind the one being pressed. A further command is refused
/// with [`RefusalReason::Busy`].
pub const FOB_QUEUE_LEN: usize = 4;

/// No fob output turns on within this time after START drops (ms).
pub const FOB_START_HOLDOFF_MS: u64 = 100;

/// How much longer (ms) every fob output must stay off: until [`FOB_START_HOLDOFF_MS`] after
/// START went off and `fob_gap_ms` after a fob output did.
pub fn fob_wait_ms(
    now_ms: u64,
    start_off_ms: Option<u64>,
    fob_off_ms: Option<u64>,
    fob_gap_ms: u64,
) -> u64 {
    let left = |off_ms: Option<u64>, rest_ms: u64| {
        off_ms.map_or(0, |t| t.saturating_add(rest_ms).saturating_sub(now_ms))
    };
    left(start_off_ms, FOB_START_HOLDOFF_MS).max(left(fob_off_ms, fob_gap_ms))
}

/// Polls that must follow a change of our START contact before the START wire is judged: the
/// START reading is a majority of three samples, so with fewer a stalled loop would leave
/// samples from before the change in it.
const START_WIRE_POLLS: u8 = 3;

/// Longest a key crank can hold the START wire high (ms): the PCM ends a crank after
/// [`crate::config::CRANK_CAP_LIMIT_MS`]. Longer before a start is a stuck wire.
const KEY_CRANK_MAX_MS: u64 = 15_000;

/// Longest a takeover of a running engine without RPM replies waits for a sign that the engine
/// is off (ms): the cluster talks for about 9 s after the key is off. After that it counts as a
/// key drive.
const TAKEOVER_WATCH_MAX_MS: u64 = 10_000;

/// Oldest listen that still shows a quiet bus (ms): three parked listens.
const LISTEN_MAX_AGE_MS: u64 = 15_000;

/// How long the voltage must stay below `vbat_running_mv` to count as a resting battery (ms):
/// a heavy load pulls a charging battery below it for a moment.
const VBAT_REST_CONFIRM_MS: u64 = 5_000;

/// The fob command being pressed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct FobPress {
    cmd: FobCommand,
    /// Presses still to make after the current one.
    remaining: u8,
    /// `true` while the button is held; `false` during the release gap after a press.
    on: bool,
    /// Monotonic timestamp (ms) when the current press or gap began.
    since_ms: u64,
}

const ALERT_QUEUE: usize = 4;

/// Deterministic, zero-allocation ignition and door supervisor.
pub struct IgnitionSupervisor {
    config: IgnitionConfig,
    state: IgnitionState,
    /// Requested run length for the session being started (s).
    requested_run_s: u16,
    run_cap_deadline_ms: Option<u64>,
    /// Monotonic timestamp (ms) at which the engine was confirmed running.
    run_start_ms: u64,
    idle_stop: IdleOutcome,
    /// Monotonic timestamp (ms) of the last fresh RPM reply while running.
    last_rpm_ms: u64,
    ignition_mask: OutputMask,
    /// The fob command being pressed, if any.
    fob_press: Option<FobPress>,
    /// Fob commands waiting behind `fob_press`, oldest first.
    fob_queue: [Option<FobCommand>; FOB_QUEUE_LEN],
    last_applied_mask: OutputMask,
    /// Monotonic timestamp (ms) at which our START contact last changed: START went on or
    /// off, or `M` closed.
    start_changed_ms: u64,
    /// Polls made `start_sense_min_ms` or more after that change, when the contact has moved.
    start_wire_polls: u8,
    /// The START wire has read low since that change with START off: our contact is open.
    start_wire_fell: bool,
    /// Monotonic timestamp (ms) since which the START wire has been high before the
    /// self-test, with every output off.
    prestart_high_since_ms: Option<u64>,
    /// Monotonic timestamp (ms) of the last write or KILL that dropped START.
    start_dropped_ms: Option<u64>,
    /// Monotonic timestamp (ms) of the last write or KILL that released a fob output.
    fob_off_ms: Option<u64>,
    /// Engine and bus readings from the latest poll or trunk request, used to check a
    /// queued trunk command again when its first press would begin.
    last_engine: EngineView,
    /// Battery voltage of the latest poll (mV).
    vbat_mv: u16,
    vbat_high_since_ms: Option<u64>,
    vbat_low_since_ms: Option<u64>,
    latched_fault: Option<FaultCode>,
    /// Highest speed of the key drive since its last stop (km/h).
    drive_peak_kmh: u16,
    /// The brake has read released since boot. Until then a press may be the start value of
    /// the input filter, and no stop is judged.
    brake_released: bool,
    /// The brake has been pressed since the last key drive ended.
    drive_brake_seen: bool,
    /// Stop time of a car that reached the minimum speed with no brake seen yet, while
    /// `brake_after_stop_ms` runs.
    drive_stopped_ms: Option<u64>,
    /// Stops in a row, over key drives too, with no brake seen at all.
    drive_unbraked_stops: u8,
    /// Monotonic timestamp (ms) since which expander reads have failed, if they are failing.
    expander_fail_since_ms: Option<u64>,
    /// Pending alerts, oldest first; the flag marks an alert for a latched fault.
    alerts: [Option<(AlertEvent, bool)>; ALERT_QUEUE],
    /// Configurable low-fuel threshold in `0.5%` units (initialized from `config`).
    pub low_fuel_threshold_x2: u8,
    /// Whether the session self-test may run now. It blocks [`Self::poll`] for seconds, so the
    /// firmware clears this while its main loop waits for the modem; the start waits meanwhile.
    pub self_test_allowed: bool,
    /// After repeated crashes ([`crate::restarts`]) CAN stays off, and the callers refuse
    /// everything that would switch an output on.
    pub reduced: bool,
}

impl Default for IgnitionSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl IgnitionSupervisor {
    /// Creates a new [`IgnitionSupervisor`] with default [`IgnitionConfig`].
    pub const fn new() -> Self {
        Self::with_config(IgnitionConfig::default_config())
    }

    /// Creates a new [`IgnitionSupervisor`] with an explicit [`IgnitionConfig`].
    pub const fn with_config(config: IgnitionConfig) -> Self {
        Self {
            low_fuel_threshold_x2: config.low_fuel_threshold_x2,
            self_test_allowed: true,
            reduced: false,
            config,
            state: IgnitionState::Parked,
            requested_run_s: 0,
            run_cap_deadline_ms: None,
            run_start_ms: 0,
            idle_stop: IdleOutcome::Stopped,
            last_rpm_ms: 0,
            ignition_mask: OutputMask::NONE,
            fob_press: None,
            fob_queue: [None; FOB_QUEUE_LEN],
            last_applied_mask: OutputMask::NONE,
            start_changed_ms: 0,
            start_wire_polls: 0,
            start_wire_fell: false,
            prestart_high_since_ms: None,
            start_dropped_ms: None,
            fob_off_ms: None,
            last_engine: EngineView {
                rpm: None,
                speed_kmh: None,
                last_hs_rx_ms: None,
                last_listen_ms: None,
                gear_is_park: None,
                key_off: false,
            },
            vbat_mv: 0,
            vbat_high_since_ms: None,
            vbat_low_since_ms: None,
            latched_fault: None,
            expander_fail_since_ms: None,
            drive_peak_kmh: 0,
            brake_released: false,
            drive_brake_seen: false,
            drive_stopped_ms: None,
            drive_unbraked_stops: 0,
            alerts: [None; ALERT_QUEUE],
        }
    }

    /// Returns the active [`IgnitionConfig`].
    pub const fn config(&self) -> &IgnitionConfig {
        &self.config
    }

    /// Refines Stop for accounting without consuming alerts or changing ignition decisions.
    pub const fn idle_stop_outcome(&self) -> Option<IdleOutcome> {
        match self.state {
            IgnitionState::HandingOff {
                reason: KillReason::Stop,
                ..
            } => Some(self.idle_stop),
            _ => None,
        }
    }

    /// Returns the current [`IgnitionState`].
    pub const fn state(&self) -> IgnitionState {
        self.state
    }

    /// `true` while a fob command is being pressed or waiting in the queue.
    pub fn fob_busy(&self) -> bool {
        self.fob_press.is_some() || self.fob_queue.iter().any(Option::is_some)
    }

    /// `true` while an output is on, or may go on without a new command: a session, the watch
    /// after a KILL, or a fob press running or queued. Nothing is written to flash meanwhile.
    pub fn outputs_busy(&self) -> bool {
        !matches!(
            self.state,
            IgnitionState::Parked
                | IgnitionState::DrivingKey { .. }
                | IgnitionState::FaultCooldown { .. }
        ) || self.last_applied_mask != OutputMask::NONE
            || self.fob_busy()
    }

    /// The fault that makes the supervisor refuse sessions, if any.
    pub const fn latched_fault(&self) -> Option<FaultCode> {
        self.latched_fault
    }

    /// Restores a latched fault read from flash at boot. No alert is raised.
    pub fn restore_latched_fault(&mut self, code: Option<FaultCode>) {
        self.latched_fault = code;
    }

    /// Clears the latched fault (bench command, after the repair).
    pub fn clear_latched_fault(&mut self) {
        self.latched_fault = None;
    }

    /// The output mask last written to the driver.
    pub const fn applied_mask(&self) -> OutputMask {
        self.last_applied_mask
    }

    /// `true` while engine requests (PID `0x0C` and `0x0D`) are needed for the session:
    /// from `RUN` on until the watch window after a KILL has ended.
    pub const fn wants_engine_poll(&self) -> bool {
        matches!(
            self.state,
            IgnitionState::WakeWait { .. }
                | IgnitionState::Cranking { .. }
                | IgnitionState::PostCrank { .. }
                | IgnitionState::RemoteRunning { .. }
                | IgnitionState::HandingOff { .. }
        )
    }

    /// `true` while HS-CAN must stay silent from our side (the passive listen checks).
    pub const fn hs_listen_only(&self) -> bool {
        matches!(
            self.state,
            IgnitionState::SelfTest { .. }
                | IgnitionState::AwakeCheck { .. }
                | IgnitionState::MasterCheck { .. }
                | IgnitionState::Bypass { .. }
        )
    }

    /// Maps the internal ignition state to the wire [`VehicleState`].
    pub fn vehicle_state(&self, now_ms: u64) -> VehicleState {
        match self.state {
            IgnitionState::Parked | IgnitionState::HandingOff { .. } => VehicleState::Parked,
            // Always 1: each start command gets one attempt.
            IgnitionState::SelfTest { .. }
            | IgnitionState::AwakeCheck { .. }
            | IgnitionState::MasterCheck { .. }
            | IgnitionState::Bypass { .. }
            | IgnitionState::WakeWait { .. }
            | IgnitionState::Cranking { .. } => VehicleState::Cranking { attempt: 1 },
            IgnitionState::PostCrank { .. } | IgnitionState::RemoteRunning { .. } => {
                let remaining_ms = self
                    .run_cap_deadline_ms
                    .map(|d| d.saturating_sub(now_ms))
                    .unwrap_or(0);
                VehicleState::RemoteRunning {
                    remaining_s: (remaining_ms / 1_000).min(u16::MAX as u64) as u16,
                }
            }
            IgnitionState::DrivingKey { .. } => VehicleState::DrivingHidden,
            IgnitionState::FaultCooldown { until_ms } => {
                let remaining_ms = until_ms.saturating_sub(now_ms);
                VehicleState::FaultCooldown {
                    remaining_s: (remaining_ms / 1_000).min(u16::MAX as u64) as u16,
                }
            }
        }
    }

    /// Runs a signed start of `run_s` seconds with the last known fuel level (`0.5%` units).
    ///
    /// `Confirmed` means the sequence has begun, not that the engine runs: the self-tests
    /// and checks that follow report through [`Self::poll`].
    ///
    /// `saved` proves that the command's counter is in flash. Without it no start runs. It is
    /// missing only while an output may be on, and then another reason refuses the start first.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        now_ms: u64,
        inputs: InputSnapshot,
        engine: EngineView,
        battery_lockout: bool,
        fuel_pct_x2: Option<u8>,
        run_s: u16,
        saved: Option<&Counter>,
    ) -> CommandOutcome {
        let checked = self.check_start(now_ms, inputs, engine, battery_lockout, fuel_pct_x2, run_s);
        match (checked, saved) {
            (Err(reason), _) => CommandOutcome::Refused(reason),
            (Ok(()), None) => CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning),
            (Ok(()), Some(_)) => self.begin(run_s),
        }
    }

    /// A start without a counter, for the bench console and the tests.
    #[cfg(any(test, feature = "bench"))]
    pub fn request_start_with_fuel(
        &mut self,
        now_ms: u64,
        inputs: InputSnapshot,
        engine: EngineView,
        battery_lockout: bool,
        cached_fuel_pct_x2: Option<u8>,
        run_s: u16,
    ) -> CommandOutcome {
        match self.check_start(
            now_ms,
            inputs,
            engine,
            battery_lockout,
            cached_fuel_pct_x2,
            run_s,
        ) {
            Ok(()) => self.begin(run_s),
            Err(reason) => CommandOutcome::Refused(reason),
        }
    }

    /// Why no start may begin now:
    /// - [`RefusalReason::InvalidArgument`]: `run_s` outside `min_run_s..=max_run_s`.
    /// - [`RefusalReason::FaultLatched`]: a self-check fault has not been cleared.
    /// - [`RefusalReason::CooldownActive`], [`RefusalReason::AlreadyDriving`],
    ///   [`RefusalReason::AlreadyRemoteRunning`].
    /// - [`RefusalReason::CarAwake`]: an HS-CAN frame was seen within `listen_ms`.
    /// - [`RefusalReason::LowBatteryLockout`].
    /// - [`RefusalReason::FuelUnknown`]: `cached_fuel_pct_x2` is `None` (no reading ever).
    /// - [`RefusalReason::LowFuelLockout`]: a known reading below the threshold, however old.
    /// - [`RefusalReason::BrakePressed`].
    fn check_start(
        &mut self,
        now_ms: u64,
        inputs: InputSnapshot,
        engine: EngineView,
        battery_lockout: bool,
        cached_fuel_pct_x2: Option<u8>,
        run_s: u16,
    ) -> Result<(), RefusalReason> {
        if run_s < self.config.min_run_s || run_s > self.config.max_run_s {
            return Err(RefusalReason::InvalidArgument);
        }
        if self.latched_fault.is_some() {
            return Err(RefusalReason::FaultLatched);
        }
        match self.state {
            IgnitionState::Parked => {}
            IgnitionState::FaultCooldown { until_ms } if now_ms < until_ms => {
                return Err(RefusalReason::CooldownActive);
            }
            IgnitionState::FaultCooldown { .. } => self.state = IgnitionState::Parked,
            IgnitionState::DrivingKey { .. } => {
                return Err(RefusalReason::AlreadyDriving);
            }
            _ => return Err(RefusalReason::AlreadyRemoteRunning),
        }
        if self.engine_runs(&engine) {
            self.state = IgnitionState::DrivingKey { off_since_ms: None };
            return Err(RefusalReason::AlreadyDriving);
        }
        if self.hs_bus_awake(now_ms, &engine) {
            return Err(RefusalReason::CarAwake);
        }
        if battery_lockout {
            return Err(RefusalReason::LowBatteryLockout);
        }
        match cached_fuel_pct_x2 {
            None => return Err(RefusalReason::FuelUnknown),
            Some(fuel_x2) if fuel_x2 < self.low_fuel_threshold_x2 => {
                return Err(RefusalReason::LowFuelLockout);
            }
            Some(_) => {}
        }
        if inputs.brake {
            return Err(RefusalReason::BrakePressed);
        }
        Ok(())
    }

    fn begin(&mut self, run_s: u16) -> CommandOutcome {
        self.requested_run_s = run_s;
        self.run_cap_deadline_ms = None;
        self.ignition_mask = OutputMask::NONE;
        self.prestart_high_since_ms = None;
        self.state = IgnitionState::SelfTest { done: false };
        CommandOutcome::Confirmed
    }

    /// Checks live fuel level during `PostCrank` or `RemoteRunning`; below the threshold
    /// the session is ended by KILL and `LowFuelCutoff` is returned.
    pub async fn check_live_fuel_cutoff<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        live_fuel_pct_x2: Option<u8>,
        relays: &mut R,
    ) -> Option<AlertEvent> {
        if !self.state.is_remote_run() {
            return None;
        }
        let fuel_x2 = live_fuel_pct_x2?;
        if fuel_x2 >= self.low_fuel_threshold_x2 {
            return None;
        }
        self.kill(now_ms, KillReason::Stop, relays).await;
        self.idle_stop = IdleOutcome::Fault;
        Some(AlertEvent::Fault(FaultCode::LowFuelCutoff))
    }

    /// Stops a session by KILL. Refused while the owner drives on the key.
    pub async fn request_stop<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        relays: &mut R,
    ) -> CommandOutcome {
        if self.state.is_driving_key() {
            return CommandOutcome::Refused(RefusalReason::AlreadyDriving);
        }
        if self.state.is_session() {
            self.kill(now_ms, KillReason::Stop, relays).await;
        }
        CommandOutcome::Confirmed
    }

    /// Extends the active remote run by `add_s` seconds.
    ///
    /// - [`RefusalReason::InvalidArgument`] unless `config.min_run_s <= add_s <= config.max_run_s`.
    /// - [`RefusalReason::AlreadyDriving`] while driving on the key; any other state that is
    ///   not `PostCrank` or `RemoteRunning` is refused with [`RefusalReason::NotRunning`].
    /// - The total run time since the engine started may not exceed `config.max_run_s`: the
    ///   extension is clamped to that cap, and [`RefusalReason::RunLimitReached`] is
    ///   returned only if the run is already at the cap.
    pub fn extend_run(&mut self, add_s: u16) -> CommandOutcome {
        if add_s < self.config.min_run_s || add_s > self.config.max_run_s {
            return CommandOutcome::Refused(RefusalReason::InvalidArgument);
        }
        match self.state {
            IgnitionState::PostCrank { .. } | IgnitionState::RemoteRunning { .. } => {}
            IgnitionState::DrivingKey { .. } => {
                return CommandOutcome::Refused(RefusalReason::AlreadyDriving);
            }
            _ => return CommandOutcome::Refused(RefusalReason::NotRunning),
        }
        let Some(deadline) = self.run_cap_deadline_ms else {
            return CommandOutcome::Refused(RefusalReason::NotRunning);
        };
        let max_deadline = self
            .run_start_ms
            .saturating_add(u64::from(self.config.max_run_s) * 1_000);
        if deadline >= max_deadline {
            return CommandOutcome::Refused(RefusalReason::RunLimitReached);
        }
        let wanted = deadline.saturating_add(u64::from(add_s) * 1_000);
        self.run_cap_deadline_ms = Some(wanted.min(max_deadline));
        CommandOutcome::Confirmed
    }

    /// Queues a trunk command: `trunk_presses` presses of the fob's TRUNK button.
    ///
    /// Allowed only when [`Self::trunk_allowed`] holds; otherwise refused with
    /// [`RefusalReason::NotParked`]. The same check runs again, with the readings of that
    /// moment, when the command's first press would begin; a queued trunk command that no
    /// longer passes is dropped without pressing. See [`Self::request_fob`] for what
    /// `Confirmed` means.
    pub async fn request_trunk_release<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        engine: EngineView,
        relays: &mut R,
    ) -> CommandOutcome {
        self.last_engine = engine;
        if !self.trunk_allowed(now_ms, &engine) {
            return CommandOutcome::Refused(RefusalReason::NotParked);
        }
        self.request_fob(now_ms, FobCommand::Trunk, relays).await
    }

    /// Whether the trunk may be released now: parked with the engine off and no session
    /// (state `Parked` or `FaultCooldown`), the gear not known to be out of Park, and
    /// [`Self::vehicle_stationary`].
    pub fn trunk_allowed(&self, now_ms: u64, engine: &EngineView) -> bool {
        matches!(
            self.state,
            IgnitionState::Parked | IgnitionState::FaultCooldown { .. }
        ) && self.vehicle_stationary(now_ms, engine)
            && engine.gear_is_park != Some(false)
    }

    /// Whether there is evidence the car stands still with the engine off: no fresh RPM or
    /// speed above 0, and either a fresh road speed of exactly 0, or both a quiet HS-CAN bus (no
    /// frame within `listen_ms`, the same rule as the start's car-awake refusal, although
    /// the receivers listened within [`LISTEN_MAX_AGE_MS`]) and a resting battery. A quiet
    /// bus alone is not enough, since a bus that was never heard may be a dead receiver; an
    /// awake bus with a stale or missing speed refuses. Uses the voltage of the latest
    /// [`Self::poll`].
    pub fn vehicle_stationary(&self, now_ms: u64, engine: &EngineView) -> bool {
        if seen_moving(engine) {
            return false;
        }
        let listened = engine
            .last_listen_ms
            .is_some_and(|t| now_ms.saturating_sub(t) <= LISTEN_MAX_AGE_MS);
        let quiet = listened && !self.hs_bus_awake(now_ms, engine);
        engine.speed_kmh == Some(0) || (quiet && self.battery_resting(now_ms))
    }

    /// Whether an update may run, or restart the module, as far as the car is concerned: it is
    /// known to stand still. The reduced mode cannot know that with CAN off, and updates are what
    /// it is for; no output is on in it.
    pub fn update_allowed(&self, now_ms: u64, engine: &EngineView) -> bool {
        self.reduced || self.vehicle_stationary(now_ms, engine)
    }

    /// The battery is not charging, so the engine is off. A reading that cannot be true says
    /// nothing.
    fn battery_resting(&self, now_ms: u64) -> bool {
        vbat_plausible(self.vbat_mv)
            && self
                .vbat_low_since_ms
                .is_some_and(|t| now_ms.saturating_sub(t) >= VBAT_REST_CONFIRM_MS)
    }

    /// An HS-CAN frame was seen within `listen_ms`.
    fn hs_bus_awake(&self, now_ms: u64, engine: &EngineView) -> bool {
        engine
            .last_hs_rx_ms
            .is_some_and(|t| now_ms.saturating_sub(t) < self.config.listen_ms)
    }

    /// Adds `cmd` to the fob queue and, if no other command is being pressed and START
    /// allows it, begins its first press with this call's write. Allowed in every state; a trunk
    /// command goes through [`Self::request_trunk_release`].
    ///
    /// `Confirmed` means the command was accepted: it is being pressed, or it waits its
    /// turn behind the command being pressed (or behind START) and will be pressed in full.
    /// Only a KILL or an output fault, which clear the queue, can stop it; an output fault
    /// raises an alert.
    /// - [`RefusalReason::Busy`]: [`FOB_QUEUE_LEN`] commands are already waiting.
    /// - `FaultAborted(ExpanderBusFault)`: the expander write failed (KILL, which ends a
    ///   session; a parked car enters the fault cooldown).
    pub async fn request_fob<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        cmd: FobCommand,
        relays: &mut R,
    ) -> CommandOutcome {
        let Some(slot) = self.fob_queue.iter_mut().find(|s| s.is_none()) else {
            return CommandOutcome::Refused(RefusalReason::Busy);
        };
        *slot = Some(cmd);
        self.apply_or_fault(now_ms, relays).await
    }

    /// How much longer (ms) every fob output must stay off after the outputs written here: see
    /// [`fob_wait_ms`].
    pub fn fob_wait_ms(&self, now_ms: u64) -> u64 {
        fob_wait_ms(
            now_ms,
            self.start_dropped_ms,
            self.fob_off_ms,
            self.config.fob_gap_ms,
        )
    }

    /// Ends the fob press in progress and drops every fob command waiting (bench commands). A
    /// session goes on.
    pub async fn cancel_fob<R: RelayOutputs>(&mut self, now_ms: u64, relays: &mut R) {
        self.clear_fob();
        let _ = self.apply_outputs(now_ms, relays).await;
    }

    /// Advances the self-checks, the start sequence, takeover, stall detection and the fob
    /// presses. Call on every supervisory tick (5 ms or faster).
    ///
    /// Returns at most one alert per call; further alerts are returned by later calls.
    pub async fn poll<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        inputs: InputSnapshot,
        engine: EngineView,
        relays: &mut R,
    ) -> Option<AlertEvent> {
        self.last_engine = engine;
        self.step(now_ms, inputs, engine, relays).await;
        let _ = self.apply_outputs(now_ms, relays).await;
        self.pop_alert()
    }

    /// Call when [`RelayOutputs::probe`] finds that the expander was reset, by a stopped
    /// heartbeat or a dip of its supply, or lost the set-up of an output pin. That switched
    /// outputs off. The next write would switch them back on, so what they were on for ends
    /// here, as after a failed write.
    pub async fn expander_was_reset<R: RelayOutputs>(&mut self, now_ms: u64, relays: &mut R) {
        if self.last_applied_mask != OutputMask::NONE {
            self.output_fault(now_ms, relays).await;
        }
    }

    async fn step<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        inputs: InputSnapshot,
        engine: EngineView,
        relays: &mut R,
    ) {
        let cfg = self.config;
        let running = self.engine_runs(&engine);

        if inputs.expander_ok {
            self.expander_fail_since_ms = None;
        } else {
            self.expander_fail_since_ms.get_or_insert(now_ms);
        }

        // Second engine-running sign: battery voltage, used only without an RPM reply.
        self.vbat_mv = inputs.vbat_mv;
        if vbat_plausible(inputs.vbat_mv) && inputs.vbat_mv >= cfg.vbat_running_mv {
            self.vbat_high_since_ms.get_or_insert(now_ms);
            self.vbat_low_since_ms = None;
        } else {
            self.vbat_low_since_ms.get_or_insert(now_ms);
            self.vbat_high_since_ms = None;
        }

        self.note_brake(inputs.brake);

        // Takeover detectors: the brake pedal, any road speed, or a gear other than Park is a
        // KILL. The gear also tells when the brake wire is broken and reads as released.
        if self.state.is_session() {
            let moving = engine.speed_kmh.is_some_and(|s| s > 0);
            if inputs.brake || moving || engine.gear_is_park == Some(false) {
                self.kill(now_ms, KillReason::Takeover, relays).await;
                return;
            }
        }

        let since_start_change = now_ms.saturating_sub(self.start_changed_ms);
        if since_start_change >= cfg.start_sense_min_ms {
            self.start_wire_polls = self.start_wire_polls.saturating_add(1);
        }
        let start_wire_known = self.start_wire_polls >= START_WIRE_POLLS;

        // The START wire with M on and the START output off. High without having fallen since
        // M closed, or since our own START, is a stuck or welded START contact: latched. A
        // wire that fell and rises again is the owner cranking on the key: a takeover,
        // nothing latched.
        if self.ignition_mask.contains(OutputMask::M)
            && !self.ignition_mask.contains(OutputMask::START)
            && since_start_change >= cfg.start_release_ms
            && start_wire_known
        {
            if !inputs.start_sense {
                self.start_wire_fell = true;
            } else if self.start_wire_fell {
                self.kill(now_ms, KillReason::Takeover, relays).await;
                return;
            } else {
                self.latch(FaultCode::StartStuck);
                self.kill(now_ms, KillReason::Fault, relays).await;
                return;
            }
        }

        // Run timer.
        if self.state.is_remote_run() {
            if let Some(deadline) = self.run_cap_deadline_ms {
                if now_ms >= deadline {
                    self.kill(now_ms, KillReason::Stop, relays).await;
                    self.idle_stop = IdleOutcome::Expired;
                    self.push_alert(AlertEvent::RemoteStartExpired);
                    return;
                }
            }
        }

        match self.state {
            IgnitionState::Parked => {
                if running {
                    self.state = IgnitionState::DrivingKey { off_since_ms: None };
                }
            }
            IgnitionState::DrivingKey { off_since_ms } => {
                self.track_brake_plausibility(now_ms, engine);
                let since = off_since_ms.unwrap_or(now_ms);
                if !self.engine_seen_off(now_ms, &engine) {
                    self.state = IgnitionState::DrivingKey { off_since_ms: None };
                } else if now_ms.saturating_sub(since) < cfg.engine_off_confirm_ms {
                    self.state = IgnitionState::DrivingKey {
                        off_since_ms: Some(since),
                    };
                } else {
                    self.end_key_drive();
                }
            }
            IgnitionState::FaultCooldown { until_ms } => {
                if running {
                    // The owner started the car on the key after a failed remote start.
                    self.state = IgnitionState::DrivingKey { off_since_ms: None };
                } else if now_ms >= until_ms {
                    self.state = IgnitionState::Parked;
                }
            }
            IgnitionState::SelfTest { done: false } => {
                // Nothing is energised here, so a high START wire is the owner cranking on
                // the key, unless it lasts longer than any crank.
                if inputs.start_sense {
                    let since = *self.prestart_high_since_ms.get_or_insert(now_ms);
                    if now_ms.saturating_sub(since) >= KEY_CRANK_MAX_MS {
                        self.latch(FaultCode::StartStuck);
                        self.fail_to_cooldown(now_ms);
                    }
                    return;
                }
                if self.prestart_high_since_ms.is_some() {
                    self.state = IgnitionState::Parked;
                    self.push_alert(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake));
                    return;
                }
                // The self-test resets the expander, so it waits until every accepted fob
                // command has been pressed.
                if self.fob_busy() || !self.self_test_allowed {
                    return;
                }
                let result = relays.fail_safe_self_test().await;
                self.last_applied_mask = OutputMask::NONE;
                if result.is_err() {
                    self.latch(FaultCode::FailSafeSelfTestFailed);
                    self.fail_to_cooldown(now_ms);
                } else {
                    // `now_ms` is stale after the test; the next poll timestamps the listen.
                    self.state = IgnitionState::SelfTest { done: true };
                }
            }
            IgnitionState::SelfTest { done: true } => {
                self.state = IgnitionState::AwakeCheck { started_ms: now_ms };
            }
            IgnitionState::AwakeCheck { started_ms } => {
                // With M off our contact cannot raise the START wire: it is the key, perhaps
                // before the first frame. Held until M closes, it would pass for a weld.
                let bus_awake = engine.last_hs_rx_ms.is_some_and(|t| t >= started_ms);
                if bus_awake || inputs.start_sense {
                    // The car is awake: abandon this session, no fault.
                    self.state = IgnitionState::Parked;
                    self.push_alert(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake));
                } else if now_ms.saturating_sub(started_ms) >= cfg.listen_ms {
                    self.enter_master_check(now_ms);
                }
            }
            IgnitionState::MasterCheck { started_ms, m_ok } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                if !inputs.expander_ok {
                    // The expander does not answer with M on: wait a bounded time for it,
                    // then abandon the start without latching anything.
                    let failing_for = self
                        .expander_fail_since_ms
                        .map_or(0, |t| now_ms.saturating_sub(t.max(started_ms)));
                    if failing_for >= cfg.expander_fail_abort_ms {
                        self.push_alert(AlertEvent::Fault(FaultCode::ExpanderBusFault));
                        self.kill(now_ms, KillReason::Fault, relays).await;
                    }
                } else if !m_ok {
                    if elapsed >= cfg.m_settle_ms {
                        self.state = IgnitionState::MasterCheck {
                            started_ms,
                            m_ok: true,
                        };
                    }
                } else if engine.last_hs_rx_ms.is_some_and(|t| t >= started_ms) {
                    self.abandon_car_awake(now_ms, relays).await;
                } else if elapsed >= cfg.listen_ms {
                    self.ignition_mask = OutputMask::M | OutputMask::BYPASS;
                    self.state = IgnitionState::Bypass { started_ms: now_ms };
                }
            }
            IgnitionState::Bypass { started_ms } => {
                if engine.last_hs_rx_ms.is_some_and(|t| t >= started_ms) {
                    self.abandon_car_awake(now_ms, relays).await;
                } else if now_ms.saturating_sub(started_ms) >= cfg.bypass_lead_ms {
                    self.ignition_mask = OutputMask::M | OutputMask::BYPASS | OutputMask::RUN;
                    self.state = IgnitionState::WakeWait { started_ms: now_ms };
                }
            }
            IgnitionState::WakeWait { started_ms } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                match engine.rpm {
                    // Anti-grind: no START request unless a reply confirms 0 rpm, and a
                    // fresh reply confirms the car stands still (an unknown speed waits and
                    // ends like a missing RPM reply). A fob command being pressed finishes
                    // first (no fob output with START).
                    Some(0) if engine.speed_kmh == Some(0) => {
                        if self.start_due(now_ms) && self.fob_press.is_none() {
                            self.ignition_mask = OutputMask::M
                                | OutputMask::BYPASS
                                | OutputMask::RUN
                                | OutputMask::START;
                            self.state = IgnitionState::Cranking {
                                started_ms: now_ms,
                                sense_ok: false,
                            };
                        }
                    }
                    Some(rpm) if rpm > 0 => {
                        // The engine is turning without a request from us.
                        self.kill(now_ms, KillReason::Takeover, relays).await;
                    }
                    _ if elapsed >= cfg.pcm_wake_ms => {
                        self.push_alert(AlertEvent::Fault(FaultCode::CanBusFault));
                        self.kill(now_ms, KillReason::Fault, relays).await;
                    }
                    _ => {}
                }
            }
            IgnitionState::Cranking {
                started_ms,
                sense_ok,
            } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                let mut sense_ok = sense_ok;

                // (a) START_SENSE must read high once during the commanded request, which goes
                // on until then.
                if !sense_ok {
                    if elapsed >= cfg.start_sense_min_ms && inputs.start_sense {
                        sense_ok = true;
                    } else if elapsed >= cfg.start_sense_max_ms && start_wire_known {
                        self.latch(FaultCode::StartSenseFault);
                        self.kill(now_ms, KillReason::Fault, relays).await;
                        return;
                    }
                }

                // Without an RPM reply, a battery voltage that rose to charging level after
                // the request began is the second sign that the engine runs.
                let vbat_running = engine.rpm.is_none()
                    && self.vbat_high_since_ms.is_some_and(|t| {
                        t > started_ms && now_ms.saturating_sub(t) >= cfg.vbat_running_confirm_ms
                    });
                if running || vbat_running {
                    self.ignition_mask = OutputMask::M | OutputMask::BYPASS | OutputMask::RUN;
                    self.run_start_ms = now_ms;
                    self.last_rpm_ms = now_ms;
                    self.run_cap_deadline_ms =
                        Some(now_ms.saturating_add(u64::from(self.requested_run_s) * 1_000));
                    self.state = IgnitionState::PostCrank { running_ms: now_ms };
                    return;
                }

                if elapsed >= cfg.crank_cap() {
                    // The one attempt failed: the session ends with the fault cooldown.
                    self.push_alert(AlertEvent::Fault(FaultCode::CrankFailedNoRpm));
                    self.kill(now_ms, KillReason::Fault, relays).await;
                    return;
                }

                // The pulse rule releases the request after `start_pulse_ms`; the hold
                // rule keeps it until the engine runs or the cap passes (both above).
                if cfg.start_mode == StartMode::Pulse && elapsed >= cfg.start_pulse_ms && sense_ok {
                    self.ignition_mask = OutputMask::M | OutputMask::BYPASS | OutputMask::RUN;
                }
                self.state = IgnitionState::Cranking {
                    started_ms,
                    sense_ok,
                };
            }
            IgnitionState::PostCrank { running_ms } => {
                let elapsed = now_ms.saturating_sub(running_ms);
                if engine.rpm.is_some() {
                    self.last_rpm_ms = now_ms;
                }
                let mut mask = OutputMask::M | OutputMask::RUN;
                if elapsed < cfg.bypass_release_ms {
                    mask.insert(OutputMask::BYPASS);
                }
                if elapsed >= cfg.postcrank_acc_ms {
                    mask.insert(OutputMask::ACC);
                }
                self.ignition_mask = mask;
                if elapsed >= cfg.bypass_release_ms && elapsed >= cfg.postcrank_acc_ms {
                    self.state = IgnitionState::RemoteRunning {
                        stall_since_ms: None,
                    };
                }
            }
            IgnitionState::RemoteRunning { stall_since_ms } => match engine.rpm {
                Some(rpm) => {
                    self.last_rpm_ms = now_ms;
                    if rpm < cfg.stall_rpm_threshold {
                        let since = stall_since_ms.unwrap_or(now_ms);
                        if now_ms.saturating_sub(since) >= cfg.stall_confirm_ms {
                            self.kill(now_ms, KillReason::Stop, relays).await;
                            self.idle_stop = IdleOutcome::Stalled;
                            self.push_alert(AlertEvent::Fault(FaultCode::MidRunStall));
                        } else {
                            self.state = IgnitionState::RemoteRunning {
                                stall_since_ms: Some(since),
                            };
                        }
                    } else if stall_since_ms.is_some() {
                        self.state = IgnitionState::RemoteRunning {
                            stall_since_ms: None,
                        };
                    }
                }
                None => {
                    // No RPM reply: the battery voltage is the second sign. Below charging
                    // level for long enough, the engine has stopped. Otherwise the session
                    // is capped at engine start + 10 minutes, but not by a gap in the replies.
                    if self.vbat_low_since_ms.is_some_and(|t| {
                        now_ms.saturating_sub(t.max(self.last_rpm_ms)) >= cfg.vbat_stall_confirm_ms
                    }) {
                        self.kill(now_ms, KillReason::Stop, relays).await;
                        self.idle_stop = IdleOutcome::Stalled;
                        self.push_alert(AlertEvent::Fault(FaultCode::MidRunStall));
                    } else if now_ms.saturating_sub(self.run_start_ms) >= cfg.no_can_session_cap_ms
                        && now_ms.saturating_sub(self.last_rpm_ms) >= cfg.vbat_stall_confirm_ms
                    {
                        self.kill(now_ms, KillReason::Stop, relays).await;
                        self.idle_stop = IdleOutcome::Expired;
                        self.push_alert(AlertEvent::RemoteStartExpired);
                    }
                }
            },
            IgnitionState::HandingOff {
                started_ms,
                reason,
                engine_ran,
            } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                if elapsed >= cfg.handoff_window_ms {
                    if running {
                        // With no key sense, an engine that runs after KILL is taken to be
                        // on the key. After a stop or a fault it is reported, never latched.
                        if reason != KillReason::Takeover {
                            self.push_alert(AlertEvent::Fault(FaultCode::EngineStillRunning));
                        }
                        self.state = IgnitionState::DrivingKey { off_since_ms: None };
                    } else {
                        match reason {
                            // Without RPM replies the driver may be leaving on the key.
                            KillReason::Takeover
                                if engine_ran && !self.engine_seen_off(now_ms, &engine) =>
                            {
                                if elapsed >= TAKEOVER_WATCH_MAX_MS {
                                    self.state = IgnitionState::DrivingKey { off_since_ms: None };
                                }
                            }
                            KillReason::Takeover => {
                                self.push_alert(AlertEvent::Fault(
                                    FaultCode::UnauthorizedBrakeAbort,
                                ));
                                self.state = IgnitionState::Parked;
                            }
                            KillReason::Stop => self.state = IgnitionState::Parked,
                            KillReason::Fault => self.fail_to_cooldown(now_ms),
                        }
                    }
                }
            }
        }
    }

    /// A fresh RPM reply says that the engine runs.
    fn engine_runs(&self, engine: &EngineView) -> bool {
        engine
            .rpm
            .is_some_and(|r| r > self.config.running_rpm_threshold)
    }

    /// Evidence that the engine is off. Without an RPM reply that is a key seen off, or a
    /// battery that is not charging in a car not seen moving or out of Park: the engine bus may
    /// be dead.
    fn engine_seen_off(&self, now_ms: u64, engine: &EngineView) -> bool {
        match engine.rpm {
            Some(_) => !self.engine_runs(engine),
            None => {
                let moving = engine.speed_kmh.is_some_and(|s| s > 0);
                let in_gear = engine.gear_is_park == Some(false);
                engine.key_off || (self.battery_resting(now_ms) && !moving && !in_gear)
            }
        }
    }

    /// START goes on as soon as no fob button is pressed: `RUN` has been on long enough, and
    /// fresh replies confirm 0 rpm and a standing car.
    fn start_due(&self, now_ms: u64) -> bool {
        let IgnitionState::WakeWait { started_ms, .. } = self.state else {
            return false;
        };
        now_ms.saturating_sub(started_ms) >= self.config.run_before_start_ms
            && self.last_engine.rpm == Some(0)
            && self.last_engine.speed_kmh == Some(0)
    }

    /// The next key drive is judged afresh from here, not from where it is noticed: the brake
    /// is often pressed before that, or is what took over from a remote run.
    fn end_key_drive(&mut self) {
        self.drive_peak_kmh = 0;
        self.drive_brake_seen = false;
        // A stop still waiting for a late brake press is not counted either way.
        self.drive_stopped_ms = None;
        self.state = IgnitionState::Parked;
    }

    /// Any brake press, in any state, proves that the brake sense path works.
    fn note_brake(&mut self, pressed: bool) {
        if !pressed {
            self.brake_released = true;
        } else if self.brake_released {
            self.drive_brake_seen = true;
            self.drive_unbraked_stops = 0;
        }
    }

    /// Brake plausibility: a stop from `brake_plausibility_min_kmh` or
    /// more counts as unbraked when no brake press was seen between the end of the last key
    /// drive and `brake_after_stop_ms` after the stop. Two in a row mean the brake sense path
    /// is broken (latched). After a press the rest of the drive is not judged, so wheels
    /// spinning in snow are no fault. A wire that breaks after it is found on the next drive.
    fn track_brake_plausibility(&mut self, now_ms: u64, engine: EngineView) {
        if self.drive_brake_seen || !self.brake_released {
            return;
        }
        if self
            .drive_stopped_ms
            .is_some_and(|t| now_ms.saturating_sub(t) >= self.config.brake_after_stop_ms)
        {
            self.drive_stopped_ms = None;
            self.drive_unbraked_stops = self.drive_unbraked_stops.saturating_add(1);
            if self.drive_unbraked_stops >= 2 && self.latched_fault.is_none() {
                self.latch(FaultCode::BrakeSenseFault);
            }
        }
        match engine.speed_kmh {
            Some(0) => {
                if self.drive_peak_kmh >= self.config.brake_plausibility_min_kmh {
                    self.drive_stopped_ms = Some(now_ms);
                }
                self.drive_peak_kmh = 0;
            }
            Some(speed) => self.drive_peak_kmh = self.drive_peak_kmh.max(speed),
            None => {}
        }
    }

    fn enter_master_check(&mut self, now_ms: u64) {
        self.ignition_mask = OutputMask::M;
        // START has been off throughout, but its contact is only fed from M-on.
        self.watch_start_wire(now_ms);
        self.state = IgnitionState::MasterCheck {
            started_ms: now_ms,
            m_ok: false,
        };
    }

    /// Our START contact is changing now: the START wire is judged afresh.
    fn watch_start_wire(&mut self, now_ms: u64) {
        self.start_changed_ms = now_ms;
        self.start_wire_polls = 0;
        self.start_wire_fell = false;
    }

    /// Drops every output through the hardware reset path. The fob press in progress and
    /// every queued fob command end with it and are not resumed.
    async fn drop_all<R: RelayOutputs>(&mut self, now_ms: u64, relays: &mut R) {
        relays.force_hardware_reset().await;
        self.note_dropped(now_ms, OutputMask::NONE);
        self.ignition_mask = OutputMask::NONE;
        self.last_applied_mask = OutputMask::NONE;
        self.clear_fob();
        self.run_cap_deadline_ms = None;
    }

    /// KILL: drops every output, then watches whether the engine keeps running.
    async fn kill<R: RelayOutputs>(&mut self, now_ms: u64, reason: KillReason, relays: &mut R) {
        self.drop_all(now_ms, relays).await;
        self.idle_stop = IdleOutcome::Stopped;
        self.state = IgnitionState::HandingOff {
            started_ms: now_ms,
            reason,
            engine_ran: self.state.is_remote_run(),
        };
    }

    /// The car woke by itself with `M` on and `RUN` still off: ends the session, no fault.
    async fn abandon_car_awake<R: RelayOutputs>(&mut self, now_ms: u64, relays: &mut R) {
        self.kill(now_ms, KillReason::Stop, relays).await;
        self.push_alert(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake));
    }

    fn fail_to_cooldown(&mut self, now_ms: u64) {
        self.ignition_mask = OutputMask::NONE;
        self.run_cap_deadline_ms = None;
        self.state = IgnitionState::FaultCooldown {
            until_ms: now_ms.saturating_add(self.config.fault_cooldown_ms),
        };
    }

    fn latch(&mut self, code: FaultCode) {
        self.latched_fault = Some(code);
        self.enqueue_alert(AlertEvent::Fault(code), true);
    }

    /// Records START or a fob output leaving the written mask (`next` is what replaces it).
    fn note_dropped(&mut self, now_ms: u64, next: OutputMask) {
        if self.last_applied_mask.contains(OutputMask::START) && !next.contains(OutputMask::START) {
            self.start_dropped_ms = Some(now_ms);
        }
        let fob = self.last_applied_mask & OutputMask::FOB;
        if !next.contains(fob) {
            self.fob_off_ms = Some(now_ms);
        }
    }

    fn clear_fob(&mut self) {
        self.fob_press = None;
        self.fob_queue = [None; FOB_QUEUE_LEN];
    }

    /// Queues an alert for a condition that latches nothing.
    fn push_alert(&mut self, alert: AlertEvent) {
        self.enqueue_alert(alert, false);
    }

    /// Queues an alert. When the queue is full, a non-latching alert is dropped; an alert
    /// for a latched fault instead evicts the oldest non-latching entry. If every entry is
    /// already a latched-fault alert, the new one is dropped (the earliest fault is kept;
    /// the latched code itself is still held in `latched_fault`).
    fn enqueue_alert(&mut self, alert: AlertEvent, latching: bool) {
        if let Some(slot) = self.alerts.iter_mut().find(|s| s.is_none()) {
            *slot = Some((alert, latching));
            return;
        }
        if !latching {
            return;
        }
        if let Some(i) = self
            .alerts
            .iter()
            .position(|s| matches!(s, Some((_, false))))
        {
            // Remove the evicted entry, keep the order, and append the new one last.
            self.alerts[i..].rotate_left(1);
            self.alerts[ALERT_QUEUE - 1] = Some((alert, true));
        }
    }

    fn pop_alert(&mut self) -> Option<AlertEvent> {
        let first = self.alerts[0].take();
        self.alerts.rotate_left(1);
        first.map(|(alert, _)| alert)
    }

    /// Advances the fob press engine and returns the fob output to write now.
    ///
    /// A press lasts `fob_press_ms`; a gap of `fob_gap_ms` with every fob output off follows
    /// each press, and any release. A press begins only while START is off in both the
    /// wanted and the written mask and has been off for [`FOB_START_HOLDOFF_MS`].
    fn compute_fob_mask(&mut self, now_ms: u64) -> OutputMask {
        let cfg = self.config;
        let may_press = !self.ignition_mask.contains(OutputMask::START)
            && !self.last_applied_mask.contains(OutputMask::START)
            && self.fob_wait_ms(now_ms) == 0;
        if let Some(mut p) = self.fob_press {
            let elapsed = now_ms.saturating_sub(p.since_ms);
            if p.on {
                if elapsed < cfg.fob_press_ms {
                    return p.cmd.output();
                }
                p.on = false;
                p.since_ms = now_ms;
                self.fob_press = Some(p);
                return OutputMask::NONE;
            }
            if elapsed < cfg.fob_gap_ms {
                return OutputMask::NONE;
            }
            if p.remaining > 0 {
                if !may_press {
                    return OutputMask::NONE;
                }
                p.remaining -= 1;
                p.on = true;
                p.since_ms = now_ms;
                self.fob_press = Some(p);
                return p.cmd.output();
            }
            self.fob_press = None;
        }
        // Queued commands let START go first, or a full queue would delay the crank for
        // seconds with `RUN` and the bypass on.
        if !may_press || self.start_due(now_ms) {
            return OutputMask::NONE;
        }
        // Begin the oldest queued command. A command with no presses is skipped, and a trunk
        // command that is no longer allowed is dropped without pressing.
        while let Some(cmd) = self.fob_queue[0] {
            self.fob_queue.rotate_left(1);
            self.fob_queue[FOB_QUEUE_LEN - 1] = None;
            let presses = cmd.presses(&cfg);
            if presses == 0 {
                continue;
            }
            if cmd == FobCommand::Trunk && !self.trunk_allowed(now_ms, &self.last_engine) {
                continue;
            }
            self.fob_press = Some(FobPress {
                cmd,
                remaining: presses - 1,
                on: true,
                since_ms: now_ms,
            });
            return cmd.output();
        }
        OutputMask::NONE
    }

    async fn apply_or_fault<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        relays: &mut R,
    ) -> CommandOutcome {
        if self.apply_outputs(now_ms, relays).await.is_err() {
            return CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault);
        }
        CommandOutcome::Confirmed
    }

    async fn apply_outputs<R: RelayOutputs>(
        &mut self,
        now_ms: u64,
        relays: &mut R,
    ) -> Result<(), ()> {
        let fob_mask = self.compute_fob_mask(now_ms);
        let desired = self.ignition_mask | fob_mask;
        if desired == self.last_applied_mask {
            return Ok(());
        }
        // Fail-safe: validate the invariants before every write.
        if desired.validate_invariants().is_err() || relays.set_outputs(desired).await.is_err() {
            // The write may have reached the chip before it failed, so what it was to switch
            // on counts as on until now.
            self.last_applied_mask = self.last_applied_mask | desired;
            self.output_fault(now_ms, relays).await;
            return Err(());
        }
        if self.last_applied_mask.contains(OutputMask::START) != desired.contains(OutputMask::START)
        {
            self.watch_start_wire(now_ms);
        }
        self.note_dropped(now_ms, desired);
        self.last_applied_mask = desired;
        Ok(())
    }

    /// The expander failed: drops every output and raises an alert. A session ends as with any
    /// fault and a parked car enters the fault cooldown; a key drive and the watch after a KILL
    /// go on, since only a fob press was lost.
    async fn output_fault<R: RelayOutputs>(&mut self, now_ms: u64, relays: &mut R) {
        self.push_alert(AlertEvent::Fault(FaultCode::ExpanderBusFault));
        if self.state.is_session() {
            self.kill(now_ms, KillReason::Fault, relays).await;
            return;
        }
        self.drop_all(now_ms, relays).await;
        if self.state == IgnitionState::Parked {
            self.fail_to_cooldown(now_ms);
        }
    }
}

/// A fresh reading says that the engine turns or the car moves.
pub(crate) fn seen_moving(engine: &EngineView) -> bool {
    engine.rpm.is_some_and(|r| r > 0) || engine.speed_kmh.is_some_and(|s| s > 0)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use embassy_futures::block_on;

    use super::*;
    use crate::config::CRANK_CAP_LIMIT_MS;
    use crate::hal::SelfTestFailure;
    use crate::storage::PersistentState;
    use crate::testing::{Rig, DEAD_BUS, TICK};

    /// The car answers that the engine and the wheels stand still.
    fn standing() -> EngineView {
        EngineView {
            rpm: Some(0),
            speed_kmh: Some(0),
            ..EngineView::default()
        }
    }

    fn is_handing_off(s: IgnitionState, reason: KillReason) -> bool {
        matches!(s, IgnitionState::HandingOff { reason: r, .. } if r == reason)
    }

    #[test]
    fn start_sequence_pulse_mode_exact_masks() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            assert_eq!(cfg.start_mode, StartMode::Pulse);
            let run_s = 60;

            let t_req = rig.now;
            assert_eq!(rig.request(run_s).await, CommandOutcome::Confirmed);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(matches!(
                rig.state(),
                IgnitionState::SelfTest { done: false }
            ));

            // The self-test runs once, with every output off.
            let t_awake = rig
                .run_until(1_000, |r| {
                    matches!(r.state(), IgnitionState::AwakeCheck { .. })
                })
                .await;
            assert_eq!(rig.relays.self_test_calls, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(rig.relays.history().is_empty());

            // AwakeCheck: M stays off for listen_ms, then M alone.
            let t_m = rig
                .run_until(cfg.listen_ms + 100, |r| r.mask() == OutputMask::M)
                .await;
            assert_eq!(t_m - t_awake, cfg.listen_ms);
            assert_eq!(rig.relays.history(), &[(t_m, OutputMask::M)]);

            // MasterCheck: M counts as settled after m_settle_ms.
            assert!(matches!(
                rig.state(),
                IgnitionState::MasterCheck { m_ok: false, .. }
            ));
            let t_ok = rig
                .run_until(cfg.listen_ms, |r| {
                    matches!(r.state(), IgnitionState::MasterCheck { m_ok: true, .. })
                })
                .await;
            assert_eq!(t_ok - t_m, cfg.m_settle_ms);
            assert_eq!(rig.mask(), OutputMask::M);

            // After the listen: M | BYPASS.
            let t_b = rig
                .run_until(cfg.listen_ms + 100, |r| {
                    r.mask() == (OutputMask::M | OutputMask::BYPASS)
                })
                .await;
            assert_eq!(t_b - t_m, cfg.listen_ms);

            // After bypass_lead_ms: M | BYPASS | RUN.
            let run_mask = OutputMask::M | OutputMask::BYPASS | OutputMask::RUN;
            let t_run = rig
                .run_until(cfg.bypass_lead_ms + 100, |r| r.mask() == run_mask)
                .await;
            assert_eq!(t_run - t_b, cfg.bypass_lead_ms);
            assert!(matches!(rig.state(), IgnitionState::WakeWait { .. }));

            // No START without a fresh 0 rpm reply, however long RUN has been on...
            rig.run_for(100).await;
            assert_eq!(rig.mask(), run_mask);
            // ...and not before run_before_start_ms even with the reply in hand.
            rig.eng.rpm = Some(0);
            let t_start = rig
                .run_until(cfg.run_before_start_ms + 100, |r| {
                    r.mask().contains(OutputMask::START)
                })
                .await;
            assert_eq!(t_start - t_run, cfg.run_before_start_ms);
            assert_eq!(rig.mask(), run_mask | OutputMask::START);
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));

            // START drops at start_pulse_ms; the sequence still waits for the engine.
            let t_off = rig
                .run_until(cfg.start_pulse_ms + 100, |r| {
                    !r.mask().contains(OutputMask::START)
                })
                .await;
            assert_eq!(t_off - t_start, cfg.start_pulse_ms);
            assert_eq!(rig.mask(), run_mask);
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));
            rig.run_for(300).await;
            assert_eq!(rig.mask(), run_mask);

            // Engine catches: PostCrank, outputs unchanged at first.
            rig.eng.rpm = Some(900);
            let t_post = rig
                .run_until(100, |r| {
                    matches!(r.state(), IgnitionState::PostCrank { .. })
                })
                .await;
            assert_eq!(rig.mask(), run_mask);

            // ACC at postcrank_acc_ms.
            let t_acc = rig
                .run_until(cfg.postcrank_acc_ms + 100, |r| {
                    r.mask().contains(OutputMask::ACC)
                })
                .await;
            assert_eq!(t_acc - t_post, cfg.postcrank_acc_ms);
            assert_eq!(rig.mask(), run_mask | OutputMask::ACC);

            // BYPASS released at bypass_release_ms: RemoteRunning with M | RUN | ACC.
            let t_rel = rig
                .run_until(cfg.bypass_release_ms + 100, |r| {
                    !r.mask().contains(OutputMask::BYPASS)
                })
                .await;
            assert_eq!(t_rel - t_post, cfg.bypass_release_ms);
            assert_eq!(
                rig.mask(),
                OutputMask::M | OutputMask::RUN | OutputMask::ACC
            );
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(
                rig.sup.vehicle_state(rig.now),
                VehicleState::RemoteRunning {
                    remaining_s: (run_s - (cfg.bypass_release_ms / 1_000) as u16)
                }
            );

            // The run timer counts from the engine running, not from the request.
            let t_expiry = t_post + u64::from(run_s) * 1_000;
            assert!(
                t_post - t_req > 5_000,
                "timer must not count the pre-start checks"
            );
            rig.run_for(t_expiry - rig.now - TICK).await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.alert_count(AlertEvent::RemoteStartExpired), 0);
            assert_eq!(rig.relays.reset_count, 0);
            assert_eq!(
                rig.tick().await,
                Some(AlertEvent::RemoteStartExpired),
                "expiry at engine start + run_s"
            );
            assert_eq!(
                rig.sup.idle_stop_outcome(),
                Some(rstart_proto::IdleOutcome::Expired)
            );
            assert_eq!(rig.now, t_expiry);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Stop));

            // Engine stops: back to Parked after the watch window, nothing else raised.
            rig.eng.rpm = Some(0);
            let t_parked = rig
                .run_until(cfg.handoff_window_ms + 100, |r| {
                    r.state() == IgnitionState::Parked
                })
                .await;
            assert_eq!(t_parked - t_expiry, cfg.handoff_window_ms);
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.self_test_calls, 1);
            // The module never issued START outside the one pulse.
            let starts = rig
                .relays
                .history()
                .iter()
                .filter(|(_, m)| m.contains(OutputMask::START))
                .count();
            assert_eq!(starts, 1);
        });
    }

    #[test]
    fn start_hold_until_running_mode() {
        block_on(async {
            let mut cfg = IgnitionConfig::default_config();
            cfg.start_mode = StartMode::HoldUntilRunning;
            let run_mask = OutputMask::M | OutputMask::BYPASS | OutputMask::RUN;

            // START stays on past start_pulse_ms and drops as soon as the engine runs.
            let mut rig = Rig::with_config(cfg);
            let t_c = rig.drive_to_cranking(900).await;
            assert_eq!(rig.mask(), run_mask | OutputMask::START);
            rig.run_for(cfg.start_pulse_ms + 1_000).await;
            assert_eq!(rig.now - t_c, cfg.start_pulse_ms + 1_000);
            assert_eq!(rig.mask(), run_mask | OutputMask::START);
            assert_eq!(rig.relays.reset_count, 0);
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert_eq!(rig.mask(), run_mask);
            assert!(matches!(rig.state(), IgnitionState::PostCrank { .. }));

            // If the engine never runs, START is KILLed at crank_cap_ms.
            let mut rig = Rig::with_config(cfg);
            let t_c = rig.drive_to_cranking(900).await;
            while rig.mask().contains(OutputMask::START) {
                assert!(rig.now - t_c <= cfg.crank_cap(), "START held past the cap");
                rig.tick().await;
            }
            assert_eq!(rig.now - t_c, cfg.crank_cap());
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Fault));
        });
    }

    #[test]
    fn one_crank_attempt_then_cooldown_and_no_second_crank() {
        block_on(async {
            for mode in [StartMode::Pulse, StartMode::HoldUntilRunning] {
                let mut cfg = IgnitionConfig::default_config();
                cfg.start_mode = mode;
                let mut rig = Rig::with_config(cfg);

                // The engine never catches; the RPM reply stays a fresh 0 throughout, so
                // nothing but the one-attempt rule stops a second START request.
                let t_c = rig.drive_to_cranking(900).await;
                let t_k = rig
                    .run_until(cfg.crank_cap() + 100, |r| {
                        is_handing_off(r.state(), KillReason::Fault)
                    })
                    .await;
                assert_eq!(t_k - t_c, cfg.crank_cap(), "{mode:?}");
                assert_eq!(
                    rig.alert_count(AlertEvent::Fault(FaultCode::CrankFailedNoRpm)),
                    1,
                    "{mode:?}"
                );
                assert_eq!(rig.relays.reset_count, 1);
                assert_eq!(rig.mask(), OutputMask::NONE);

                // The watch window, then the fault cooldown.
                let t_cd = rig
                    .run_until(cfg.handoff_window_ms + 100, |r| {
                        matches!(r.state(), IgnitionState::FaultCooldown { .. })
                    })
                    .await;
                assert_eq!(t_cd - t_k, cfg.handoff_window_ms);
                assert_eq!(
                    rig.state(),
                    IgnitionState::FaultCooldown {
                        until_ms: t_cd + cfg.fault_cooldown_ms
                    }
                );
                assert_eq!(
                    rig.sup.vehicle_state(t_cd),
                    VehicleState::FaultCooldown { remaining_s: 60 }
                );
                assert_eq!(
                    rig.request(900).await,
                    CommandOutcome::Refused(RefusalReason::CooldownActive)
                );

                // No second crank after any wait: nothing is written through the cooldown
                // and ten minutes after it.
                let idx = rig.relays.hist_len;
                rig.run_for(cfg.fault_cooldown_ms + 600_000).await;
                assert_eq!(rig.relays.hist_len, idx, "{mode:?}");
                assert_eq!(rig.state(), IgnitionState::Parked);
                let starts = rig
                    .relays
                    .history()
                    .windows(2)
                    .filter(|w| {
                        w[1].1.contains(OutputMask::START) && !w[0].1.contains(OutputMask::START)
                    })
                    .count();
                assert_eq!(starts, 1, "{mode:?}");
                assert_eq!(rig.relays.self_test_calls, 1);
                assert_eq!(rig.sup.latched_fault(), None);

                // A new command is a new start.
                assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
            }
        });
    }

    // ---- Self-checks: each latches and refuses the next start ----------------------------

    #[test]
    fn selfcheck_failed_fail_safe_self_test_latches() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.relays.self_test_result = Err(SelfTestFailure::HeartbeatDidNotReset);
            rig.begin(900).await;
            rig.run_for(2 * TICK).await;
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::FailSafeSelfTestFailed)),
                1
            );
            assert_eq!(
                rig.sup.latched_fault(),
                Some(FaultCode::FailSafeSelfTestFailed)
            );
            assert_eq!(rig.relays.self_test_calls, 1);
            // M was never turned on and nothing needed a KILL.
            assert!(rig.relays.history().is_empty());
            assert_eq!(rig.relays.reset_count, 0);
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));

            // Refused as FaultLatched (before the cooldown is even considered) until cleared.
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );
            rig.advance(cfg.fault_cooldown_ms);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );
            rig.sup.clear_latched_fault();
            rig.relays.self_test_result = Ok(());
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
            rig.continue_to_running().await;
        });
    }

    #[test]
    fn hs_frame_during_master_listen_abandons_without_fault() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.begin(900).await;
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::MasterCheck { m_ok: true, .. })
            })
            .await;
            rig.run_for(500).await;
            assert_eq!(rig.sup.latched_fault(), None);
            // The car wakes while M is on and RUN is off.
            rig.eng.last_hs_rx_ms = Some(rig.now);
            rig.tick().await;
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            // RUN was never turned on.
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::RUN)));

            // The engine never ran: Parked after the watch window, no cooldown, nothing else.
            rig.run_until(cfg.handoff_window_ms + 100, |r| {
                r.state() == IgnitionState::Parked
            })
            .await;
            assert_eq!(rig.n_alerts, 1);
            assert_eq!(rig.sup.latched_fault(), None);

            // A later start is accepted and runs.
            rig.begin(900).await;
            rig.continue_to_running().await;
            assert_eq!(rig.sup.latched_fault(), None);
        });
    }

    #[test]
    fn selfcheck_start_sense_never_high() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.start_override = Some(false);
            let t_c = rig.drive_to_cranking(900).await;
            let t_k = rig
                .run_until(cfg.start_sense_max_ms + 100, |r| {
                    matches!(r.state(), IgnitionState::HandingOff { .. })
                })
                .await;
            assert_eq!(t_k - t_c, cfg.start_sense_max_ms);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartSenseFault)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartSenseFault));
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );
        });
    }

    #[test]
    fn start_sense_seen_high_once_is_not_judged_again_during_the_crank() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.drive_to_cranking(900).await;
            rig.run_for(cfg.start_sense_max_ms).await;
            // The cranking motor pulls the wire's voltage down.
            rig.start_override = Some(false);
            rig.run_for(cfg.start_pulse_ms).await;
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));
            assert_eq!(rig.sup.latched_fault(), None);
        });
    }

    #[test]
    fn selfcheck_start_stuck_after_release() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.drive_to_cranking(900).await;
            let t_off = rig
                .run_until(cfg.start_pulse_ms + 100, |r| {
                    !r.mask().contains(OutputMask::START)
                })
                .await;
            // The START wire stays high after the output turned off.
            rig.start_override = Some(true);
            let t_k = rig
                .run_until(cfg.start_release_ms + 100, |r| {
                    matches!(r.state(), IgnitionState::HandingOff { .. })
                })
                .await;
            assert_eq!(t_k - t_off, cfg.start_release_ms);
            assert_eq!(rig.alert_count(AlertEvent::Fault(FaultCode::StartStuck)), 1);
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartStuck));
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );

            // A falling edge inside start_release_ms is normal.
            let mut rig = Rig::new();
            rig.drive_to_cranking(900).await;
            rig.run_until(cfg.start_pulse_ms + 100, |r| {
                !r.mask().contains(OutputMask::START)
            })
            .await;
            rig.start_override = Some(true);
            rig.run_for(cfg.start_release_ms - TICK).await;
            rig.start_override = None;
            rig.run_for(500).await;
            assert_eq!(rig.sup.latched_fault(), None);
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));
            assert_eq!(rig.relays.reset_count, 0);
        });
    }

    // ---- Expander read failures: the checks pause, nothing latches ----------------------

    #[test]
    fn expander_read_fail_in_master_check_aborts_without_latch() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.begin(900).await;
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::MasterCheck { .. })
            })
            .await;
            assert_eq!(rig.mask(), OutputMask::M);
            // Probes fail from the first M-on tick, before M counted as settled.
            rig.expander_fail = true;
            let t0 = rig.now + TICK;
            let t_k = rig
                .run_until(5_000, |r| {
                    matches!(r.state(), IgnitionState::HandingOff { .. })
                })
                .await;
            assert_eq!(t_k - t0, cfg.expander_fail_abort_ms);
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::RUN)));

            // Recovered: the cooldown passes and the next start runs.
            rig.expander_fail = false;
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::FaultCooldown { .. })
            })
            .await;
            rig.run_for(cfg.fault_cooldown_ms).await;
            assert_eq!(rig.sup.latched_fault(), None);
            rig.begin(900).await;
            rig.continue_to_running().await;
            assert_eq!(rig.sup.latched_fault(), None);
        });
    }

    #[test]
    fn expander_read_blip_in_master_check_is_ridden_through() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.begin(900).await;
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::MasterCheck { .. })
            })
            .await;
            // A failure shorter than the abort limit that spans the M settle point.
            rig.expander_fail = true;
            rig.run_for(cfg.expander_fail_abort_ms - TICK).await;
            assert!(matches!(
                rig.state(),
                IgnitionState::MasterCheck { m_ok: false, .. }
            ));
            rig.expander_fail = false;
            rig.continue_to_running().await;
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 0);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)),
                0
            );
        });
    }

    // ---- Alert queue: a latched fault is never dropped for an advisory -----------------

    #[test]
    fn alert_queue_full_keeps_latching_faults() {
        let mut sup = IgnitionSupervisor::new();
        let adv = [
            AlertEvent::Fault(FaultCode::OtaVerifyFailed),
            AlertEvent::Fault(FaultCode::CanBusFault),
            AlertEvent::RemoteStartExpired,
            AlertEvent::Fault(FaultCode::MidRunStall),
        ];
        for a in adv {
            sup.enqueue_alert(a, false);
        }
        // Full of advisories: a further advisory is dropped...
        sup.enqueue_alert(AlertEvent::Fault(FaultCode::OtaRolledBack), false);
        // ...but a latched fault evicts the oldest advisory.
        let l1 = AlertEvent::Fault(FaultCode::EngineStillRunning);
        sup.enqueue_alert(l1, true);
        // Advisories still cannot displace it.
        sup.enqueue_alert(AlertEvent::Fault(FaultCode::LowFuelCutoff), false);
        // Two more latched faults evict the next two oldest advisories.
        let l2 = AlertEvent::Fault(FaultCode::StartSenseFault);
        let l3 = AlertEvent::Fault(FaultCode::StartStuck);
        sup.enqueue_alert(l2, true);
        sup.enqueue_alert(l3, true);
        assert_eq!(sup.pop_alert(), Some(adv[3]));
        assert_eq!(sup.pop_alert(), Some(l1));
        assert_eq!(sup.pop_alert(), Some(l2));
        assert_eq!(sup.pop_alert(), Some(l3));
        assert_eq!(sup.pop_alert(), None);

        // All four latched: a fifth latched alert is dropped, the earliest are kept.
        let latched = [
            AlertEvent::Fault(FaultCode::EngineStillRunning),
            AlertEvent::Fault(FaultCode::FailSafeSelfTestFailed),
            AlertEvent::Fault(FaultCode::StartStuck),
            AlertEvent::Fault(FaultCode::StartSenseFault),
        ];
        for a in latched {
            sup.enqueue_alert(a, true);
        }
        sup.enqueue_alert(AlertEvent::Fault(FaultCode::BrakeSenseFault), true);
        sup.enqueue_alert(AlertEvent::Fault(FaultCode::OtaVerifyFailed), false);
        for a in latched {
            assert_eq!(sup.pop_alert(), Some(a));
        }
        assert_eq!(sup.pop_alert(), None);
    }

    #[test]
    fn alert_queue_latch_through_poll_survives_full_queue() {
        block_on(async {
            // Fill the queue with advisories, then raise a real latched fault through the
            // supervisor (START sense never high) on the same poll: it must come out.
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.start_override = Some(false);
            rig.drive_to_cranking(900).await;
            rig.run_for(cfg.start_sense_max_ms - TICK).await;
            for _ in 0..4 {
                rig.sup
                    .enqueue_alert(AlertEvent::Fault(FaultCode::CanBusFault), false);
            }
            for _ in 0..6 {
                rig.tick().await;
            }
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartSenseFault));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartSenseFault)),
                1
            );
        });
    }

    // ---- Car awake -----------------------------------------------------------------------

    #[test]
    fn car_awake_during_awake_check_abandons_without_fault() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.begin(900).await;
            rig.run_until(1_000, |r| {
                matches!(r.state(), IgnitionState::AwakeCheck { .. })
            })
            .await;
            rig.run_for(1_000).await;
            // An HS-CAN frame while M is still off.
            rig.eng.last_hs_rx_ms = Some(rig.now);
            rig.tick().await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 0);
            assert!(rig.relays.history().is_empty(), "M must never turn on");

            // Still awake: refused. After listen_ms of silence a new start is accepted.
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::CarAwake)
            );
            rig.advance(cfg.listen_ms);
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
        });
    }

    #[test]
    fn request_refused_car_awake_within_listen_window() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.advance(10_000);
            rig.eng.last_hs_rx_ms = Some(rig.now - 1_000);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::CarAwake)
            );
            rig.eng.last_hs_rx_ms = Some(rig.now - cfg.listen_ms + 1);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::CarAwake)
            );
            // Exactly listen_ms ago is no longer "within".
            rig.eng.last_hs_rx_ms = Some(rig.now - cfg.listen_ms);
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
        });
    }

    #[test]
    fn a_signed_start_without_its_saved_counter_is_refused() {
        block_on(async {
            let mut rig = Rig::new();
            let mut start = |braking: bool| {
                let inputs = InputSnapshot {
                    brake: braking,
                    ..rig.inp
                };
                rig.sup
                    .start(rig.now, inputs, rig.eng, false, Some(200), 900, None)
            };
            assert_eq!(
                start(false),
                CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning)
            );
            // Every other reason comes first.
            assert_eq!(
                start(true),
                CommandOutcome::Refused(RefusalReason::BrakePressed)
            );
            assert_eq!(rig.state(), IgnitionState::Parked);
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
        });
    }

    #[test]
    fn request_refusals() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            // Brake.
            rig.inp.brake = true;
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::BrakePressed)
            );
            rig.inp.brake = false;
            // Low-battery lockout.
            let (inp, eng) = (rig.inp, rig.eng);
            assert_eq!(
                rig.sup
                    .request_start_with_fuel(rig.now, inp, eng, true, Some(200), 900),
                CommandOutcome::Refused(RefusalReason::LowBatteryLockout)
            );
            // Argument bounds.
            for bad in [0u16, cfg.min_run_s - 1, cfg.max_run_s + 1, u16::MAX] {
                assert_eq!(
                    rig.request(bad).await,
                    CommandOutcome::Refused(RefusalReason::InvalidArgument)
                );
            }
            // Nothing was energised by the refusals.
            assert!(rig.relays.history().is_empty());
            // Second request while a session is under way.
            assert_eq!(rig.request(cfg.min_run_s).await, CommandOutcome::Confirmed);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning)
            );

            // Engine already running on the key.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(900);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::AlreadyDriving)
            );
            assert!(rig.state().is_driving_key());
        });
    }

    #[test]
    fn no_rpm_reply_after_run_is_can_bus_fault_and_never_cranks() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            let t_ww = rig.drive_to_wake_wait(900).await;
            rig.eng.rpm = None;
            rig.run_for(cfg.pcm_wake_ms - TICK).await;
            assert!(matches!(rig.state(), IgnitionState::WakeWait { .. }));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::CanBusFault)),
                0
            );
            assert_eq!(
                rig.tick().await,
                Some(AlertEvent::Fault(FaultCode::CanBusFault))
            );
            assert_eq!(rig.now - t_ww, cfg.pcm_wake_ms);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            assert!(
                !rig.relays.ever(|m| m.contains(OutputMask::START)),
                "START must never be asserted without an RPM reply"
            );
            // Not a latched fault: it ends in the cooldown.
            assert_eq!(rig.sup.latched_fault(), None);
            rig.run_for(cfg.handoff_window_ms + TICK).await;
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
        });
    }

    #[test]
    fn nonzero_rpm_before_start_is_not_cranked() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_wake_wait(900).await;
            // The engine is turning without our request: KILL, never START.
            rig.eng.rpm = Some(200);
            rig.tick().await;
            assert_eq!(rig.relays.reset_count, 1);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
        });
    }

    // ---- Brake and speed are KILLs; hand-off ---------------------------------------------

    const STAGES: [&str; 8] = [
        "SelfTest",
        "AwakeCheck",
        "MasterCheck",
        "Bypass",
        "WakeWait",
        "Cranking",
        "PostCrank",
        "RemoteRunning",
    ];

    #[test]
    fn brake_is_kill_in_every_session_state() {
        block_on(async {
            for stage in STAGES {
                let mut rig = Rig::new();
                rig.drive_to_stage(stage).await;
                let resets = rig.relays.reset_count;
                rig.inp.brake = true;
                rig.tick().await;
                assert_eq!(rig.relays.reset_count, resets + 1, "brake in {stage}");
                assert_eq!(rig.mask(), OutputMask::NONE, "brake in {stage}");
                assert!(
                    is_handing_off(rig.state(), KillReason::Takeover),
                    "brake in {stage}: {:?}",
                    rig.state()
                );
                // One KILL, not one per tick.
                rig.run_for(100).await;
                assert_eq!(rig.relays.reset_count, resets + 1, "brake in {stage}");
            }
        });
    }

    #[test]
    fn speed_above_zero_is_kill_in_every_session_state() {
        block_on(async {
            for stage in STAGES {
                let mut rig = Rig::new();
                rig.drive_to_stage(stage).await;
                let resets = rig.relays.reset_count;
                rig.eng.speed_kmh = Some(1);
                rig.tick().await;
                assert_eq!(rig.relays.reset_count, resets + 1, "speed in {stage}");
                assert_eq!(rig.mask(), OutputMask::NONE, "speed in {stage}");
                assert!(
                    is_handing_off(rig.state(), KillReason::Takeover),
                    "speed in {stage}: {:?}",
                    rig.state()
                );
            }
            // An unknown speed (no fresh reply) is not a KILL by itself.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            rig.eng.speed_kmh = None;
            rig.run_for(500).await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
        });
    }

    #[test]
    fn brake_kill_with_engine_still_running_hands_over_to_key() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();
            rig.inp.brake = true;
            rig.tick().await;
            let t_kill = rig.now;
            rig.inp.brake = false;
            // Engine keeps reporting running (the driver turned the key).
            let t_dk = rig
                .run_until(cfg.handoff_window_ms + 100, |r| r.state().is_driving_key())
                .await;
            assert_eq!(t_dk - t_kill, cfg.handoff_window_ms);
            assert_eq!(rig.n_alerts, 0, "a takeover raises no alert");
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            // Stop is refused while the owner drives.
            assert_eq!(
                rig.sup.request_stop(rig.now, &mut rig.relays).await,
                CommandOutcome::Refused(RefusalReason::AlreadyDriving)
            );
        });
    }

    #[test]
    fn brake_kill_with_engine_not_running_is_unauthorized_abort() {
        block_on(async {
            for stage in ["MasterCheck", "Cranking", "RemoteRunning"] {
                let mut rig = Rig::new();
                let cfg = rig.cfg();
                rig.drive_to_stage(stage).await;
                rig.clear_alerts();
                rig.inp.brake = true;
                rig.tick().await;
                let t_kill = rig.now;
                rig.inp.brake = false;
                rig.eng.rpm = Some(0);
                let t_p = rig
                    .run_until(cfg.handoff_window_ms + 100, |r| {
                        r.state() == IgnitionState::Parked
                    })
                    .await;
                assert_eq!(t_p - t_kill, cfg.handoff_window_ms, "{stage}");
                assert_eq!(
                    rig.alert_count(AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort)),
                    1,
                    "{stage}"
                );
                assert_eq!(rig.n_alerts, 1, "{stage}");
                assert_eq!(rig.sup.latched_fault(), None, "{stage}");
            }
        });
    }

    #[test]
    fn stop_command_kills_and_reports_engine_still_running() {
        block_on(async {
            // Normal stop: KILL, engine stops, Parked, no alert.
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();
            assert_eq!(
                rig.sup.request_stop(rig.now, &mut rig.relays).await,
                CommandOutcome::Confirmed
            );
            let t_kill = rig.now;
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            rig.eng.rpm = Some(0);
            let t_p = rig
                .run_until(cfg.handoff_window_ms + 100, |r| {
                    r.state() == IgnitionState::Parked
                })
                .await;
            assert_eq!(t_p - t_kill, cfg.handoff_window_ms);
            assert_eq!(rig.n_alerts, 0);
            assert_eq!(rig.sup.latched_fault(), None);
            // Stop while idle is a harmless no-op.
            let resets = rig.relays.reset_count;
            assert_eq!(
                rig.sup.request_stop(rig.now, &mut rig.relays).await,
                CommandOutcome::Confirmed
            );
            assert_eq!(rig.relays.reset_count, resets);

            // The engine still runs after the window (taken to be the key): reported as
            // EngineStillRunning, handed to the key drive, nothing latched.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();
            rig.sup.request_stop(rig.now, &mut rig.relays).await;
            let t_kill = rig.now;
            let t_dk = rig
                .run_until(cfg.handoff_window_ms + 100, |r| r.state().is_driving_key())
                .await;
            assert_eq!(t_dk - t_kill, cfg.handoff_window_ms);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::EngineStillRunning)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.reset_count, 1);
        });
    }

    #[test]
    fn stop_while_cranking_is_a_kill() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            assert!(rig.mask().contains(OutputMask::START));
            assert_eq!(
                rig.sup.request_stop(rig.now, &mut rig.relays).await,
                CommandOutcome::Confirmed
            );
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
        });
    }

    #[test]
    fn battery_voltage_is_the_second_engine_running_sign() {
        block_on(async {
            // Hold rule, no RPM reply while cranking, voltage rises: START is released.
            let mut cfg = IgnitionConfig::default_config();
            cfg.start_mode = StartMode::HoldUntilRunning;
            let mut rig = Rig::with_config(cfg);
            rig.drive_to_cranking(600).await;
            assert!(rig.mask().contains(OutputMask::START));
            rig.eng.rpm = None;
            rig.inp.vbat_mv = 10_500;
            rig.run_for(500).await;
            assert!(rig.mask().contains(OutputMask::START));
            rig.inp.vbat_mv = 14_200;
            rig.run_for(cfg.vbat_running_confirm_ms - TICK).await;
            assert!(rig.mask().contains(OutputMask::START));
            rig.run_for(3 * TICK).await;
            assert!(!rig.mask().contains(OutputMask::START));
            assert!(rig.sup.state().is_remote_run());

            // A voltage that was already high before the request (a charger) is not a rise.
            let mut rig = Rig::with_config(cfg);
            rig.inp.vbat_mv = 14_200;
            rig.drive_to_cranking(600).await;
            rig.eng.rpm = None;
            rig.run_for(cfg.vbat_running_confirm_ms + 500).await;
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));

            // Nor is one that rises just as the request begins: the engine cannot run yet.
            let mut rig = Rig::with_config(cfg);
            rig.drive_to_stage("WakeWait").await;
            rig.advance(cfg.run_before_start_ms);
            rig.eng.rpm = Some(0);
            rig.inp.vbat_mv = 14_200;
            rig.tick().await;
            assert!(rig.mask().contains(OutputMask::START));
            rig.eng.rpm = None;
            rig.run_for(cfg.vbat_running_confirm_ms + 500).await;
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));

            // Remote run, replies stop and the voltage is below charging level: stalled.
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.inp.vbat_mv = 14_200;
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();
            rig.eng.rpm = None;
            rig.inp.vbat_mv = 12_300;
            rig.run_for(cfg.vbat_stall_confirm_ms - 2 * TICK).await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            rig.run_for(4 * TICK).await;
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::MidRunStall)),
                1
            );
            assert_eq!(
                rig.sup.idle_stop_outcome(),
                Some(rstart_proto::IdleOutcome::Stalled)
            );
            assert_eq!(rig.mask(), OutputMask::NONE);
        });
    }

    #[test]
    fn latched_fault_survives_a_reboot() {
        block_on(async {
            let state = PersistentState {
                latched_fault: Some(FaultCode::StartStuck.to_u8()),
                ..PersistentState::default()
            };
            let decoded = PersistentState::decode(&state.encode()).unwrap();
            assert_eq!(decoded.latched_fault, Some(FaultCode::StartStuck.to_u8()));
            assert_eq!(PersistentState::default().encode()[55], 0);
            assert_eq!(
                PersistentState::decode(&PersistentState::default().encode())
                    .unwrap()
                    .latched_fault,
                None
            );

            let mut rig = Rig::new();
            rig.sup.restore_latched_fault(
                decoded
                    .latched_fault
                    .and_then(|t| FaultCode::from_u8(t).ok()),
            );
            assert_eq!(rig.n_alerts, 0);
            assert_eq!(
                rig.request(600).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );
            rig.sup.clear_latched_fault();
            assert!(!matches!(
                rig.request(600).await,
                CommandOutcome::Refused(_)
            ));
        });
    }

    // ---- Fob presses -------------------------------------------------------------------------

    const FOB_CMDS: [FobCommand; 4] = [
        FobCommand::Lock,
        FobCommand::Unlock,
        FobCommand::Trunk,
        FobCommand::Panic,
    ];

    #[test]
    fn fob_press_counts_gaps_and_no_leftover_state() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            assert_eq!((cfg.fob_press_ms, cfg.fob_gap_ms), (500, 500));
            assert_eq!(
                (
                    cfg.lock_presses,
                    cfg.unlock_presses,
                    cfg.trunk_presses,
                    cfg.panic_presses
                ),
                (1, 2, 2, 1)
            );
            let step = cfg.fob_press_ms + cfg.fob_gap_ms;
            for (cmd, out, n) in [
                (FobCommand::Lock, OutputMask::LOCK, 1u64),
                (FobCommand::Unlock, OutputMask::UNLOCK, 2),
                (FobCommand::Trunk, OutputMask::TRUNK, 2),
                (FobCommand::Panic, OutputMask::HORN, 1),
            ] {
                let mut rig = Rig::new();
                let t0 = rig.now;
                assert_eq!(rig.fob(cmd).await, CommandOutcome::Confirmed);
                // Confirmed with the first press already on the relays.
                assert_eq!(rig.mask(), out, "{cmd:?}");
                assert!(rig.sup.fob_busy());
                rig.run_for(5_000).await;
                // Exactly n presses of fob_press_ms, each followed by fob_gap_ms released.
                let mut expect = std::vec::Vec::new();
                for i in 0..n {
                    expect.push((t0 + i * step, out));
                    expect.push((t0 + i * step + cfg.fob_press_ms, OutputMask::NONE));
                }
                assert_eq!(rig.relays.history(), &expect[..], "{cmd:?}");
                assert!(!rig.sup.fob_busy(), "{cmd:?}");
                assert_eq!(rig.n_alerts, 0);
                assert_eq!(rig.state(), IgnitionState::Parked);
            }

            // Panic leaves no state: a second panic later is again exactly one press, and
            // nothing is pressed between the two.
            let mut rig = Rig::new();
            assert_eq!(rig.fob(FobCommand::Panic).await, CommandOutcome::Confirmed);
            rig.run_for(cfg.fob_press_ms).await;
            let idx = rig.relays.hist_len;
            rig.run_for(60_000).await;
            assert_eq!(rig.relays.hist_len, idx);
            let t1 = rig.now;
            assert_eq!(rig.fob(FobCommand::Panic).await, CommandOutcome::Confirmed);
            rig.run_for(5_000).await;
            assert_eq!(
                &rig.relays.history()[idx..],
                &[
                    (t1, OutputMask::HORN),
                    (t1 + cfg.fob_press_ms, OutputMask::NONE)
                ]
            );
        });
    }

    #[test]
    fn fob_every_ordered_pair_back_to_back_one_button_at_a_time() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            let step = cfg.fob_press_ms + cfg.fob_gap_ms;
            for a in FOB_CMDS {
                for b in FOB_CMDS {
                    let mut rig = Rig::new();
                    let t0 = rig.now;
                    assert_eq!(rig.fob(a).await, CommandOutcome::Confirmed, "{a:?} {b:?}");
                    assert_eq!(rig.fob(b).await, CommandOutcome::Confirmed, "{a:?} {b:?}");
                    // The rig checks every write and every tick.
                    rig.run_for(8_000).await;
                    let presses = rig.presses_since(0);
                    let na = usize::from(a.presses(&cfg));
                    let nb = usize::from(b.presses(&cfg));
                    assert_eq!(presses.len(), na + nb, "{a:?} {b:?}");
                    for (i, (t, out)) in presses.iter().enumerate() {
                        let want = if i < na { a.output() } else { b.output() };
                        assert_eq!(*out, want, "{a:?} {b:?} press {i}");
                        assert_eq!(*t, t0 + i as u64 * step, "{a:?} {b:?} press {i}");
                    }
                    // Every press lasted fob_press_ms in full.
                    let h = rig.relays.history();
                    for w in h.windows(2) {
                        if w[0].1.intersects(OutputMask::FOB) {
                            assert_eq!(w[1].0 - w[0].0, cfg.fob_press_ms, "{a:?} {b:?}");
                        }
                    }
                    assert!(!rig.sup.fob_busy());
                    assert_eq!(rig.relays.reset_count, 0);
                }
            }
        });
    }

    #[test]
    fn fob_command_in_every_session_state_never_overlaps_start() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            for (stage, mode) in STAGES
                .iter()
                .flat_map(|s| [StartMode::Pulse, StartMode::HoldUntilRunning].map(move |m| (*s, m)))
            {
                for cmd in [FobCommand::Lock, FobCommand::Unlock, FobCommand::Panic] {
                    let mut mode_cfg = cfg;
                    mode_cfg.start_mode = mode;
                    let mut rig = Rig::with_config(mode_cfg);
                    rig.drive_to_stage(stage).await;
                    let idx = rig.relays.hist_len;
                    assert_eq!(
                        rig.fob(cmd).await,
                        CommandOutcome::Confirmed,
                        "{stage} {cmd:?}"
                    );

                    // Carry the start on: a 0 rpm reply, and the engine catches 1 s after the
                    // START request. The rig checks every write and every tick.
                    if rig.eng.rpm.is_none() {
                        rig.eng.rpm = Some(0);
                    }
                    let mut catch_at = None;
                    for _ in 0..3_000 {
                        rig.tick().await;
                        if catch_at.is_none()
                            && matches!(rig.state(), IgnitionState::Cranking { .. })
                        {
                            catch_at = Some(rig.now + 1_000);
                        }
                        if catch_at.is_some_and(|t| rig.now >= t) {
                            rig.eng.rpm = Some(900);
                        }
                    }
                    assert!(
                        matches!(rig.state(), IgnitionState::RemoteRunning { .. }),
                        "{stage} {cmd:?}: {:?}",
                        rig.state()
                    );
                    assert_eq!(rig.relays.reset_count, 0, "{stage} {cmd:?}");
                    // The command was pressed in full.
                    let presses = rig.presses_since(idx);
                    assert_eq!(
                        presses.len(),
                        usize::from(cmd.presses(&cfg)),
                        "{stage} {cmd:?}"
                    );
                    assert!(presses.iter().all(|(_, o)| *o == cmd.output()));
                    assert!(!rig.sup.fob_busy());
                    // One START request in the whole session.
                    let starts = rig
                        .relays
                        .history()
                        .windows(2)
                        .filter(|w| {
                            w[1].1.contains(OutputMask::START)
                                && !w[0].1.contains(OutputMask::START)
                        })
                        .count();
                    assert_eq!(starts, 1, "{stage} {cmd:?}");
                }
            }
        });
    }

    #[test]
    fn fob_commands_at_unaligned_times_keep_press_and_gap_lengths() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            let mut rig = Rig::new();
            rig.tick().await;
            // Commands at times aligned to neither the 10 ms tick nor the press/gap lengths.
            let plan: [(u64, FobCommand); 4] = [
                (3, FobCommand::Lock),
                (257, FobCommand::Unlock),
                (1_337, FobCommand::Trunk),
                (4_871, FobCommand::Panic),
            ];
            let t0 = rig.now;
            let idx = rig.relays.hist_len;
            let mut next = 0;
            while rig.now < t0 + 12_000 {
                while next < plan.len() && rig.now >= t0 + plan[next].0 - plan[next].0 % TICK {
                    // Step to the exact odd time inside this tick, then send.
                    let at = t0 + plan[next].0;
                    if at > rig.now {
                        rig.advance(at - rig.now);
                    }
                    assert_eq!(rig.fob(plan[next].1).await, CommandOutcome::Confirmed);
                    next += 1;
                }
                // Odd tick lengths too.
                rig.advance(7);
                rig.poll().await;
            }
            assert_eq!(next, plan.len());
            let presses = rig.presses_since(idx);
            let want: std::vec::Vec<OutputMask> = plan
                .iter()
                .flat_map(|(_, c)| std::iter::repeat_n(c.output(), usize::from(c.presses(&cfg))))
                .collect();
            let got: std::vec::Vec<OutputMask> = presses.iter().map(|(_, o)| *o).collect();
            assert_eq!(got, want);
            // Each press lasts at least fob_press_ms and at most one poll longer; each gap
            // is at least fob_gap_ms. (The rig also checks both on every write and poll.)
            let h = &rig.relays.history()[idx..];
            for w in h.windows(2) {
                let len = w[1].0 - w[0].0;
                if w[0].1.intersects(OutputMask::FOB) {
                    assert!(
                        len >= cfg.fob_press_ms && len < cfg.fob_press_ms + 7,
                        "{len}"
                    );
                } else if w[1].1.intersects(OutputMask::FOB) && w[0].0 > t0 {
                    assert!(len >= cfg.fob_gap_ms, "{len}");
                }
            }
            assert!(!rig.sup.fob_busy());
        });
    }

    #[test]
    fn fob_queue_overflow_is_busy_and_queued_commands_run_in_full() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            let mut rig = Rig::new();
            // One being pressed and four waiting.
            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
            let queued = [
                FobCommand::Unlock,
                FobCommand::Panic,
                FobCommand::Lock,
                FobCommand::Unlock,
            ];
            for cmd in queued {
                assert_eq!(rig.fob(cmd).await, CommandOutcome::Confirmed, "{cmd:?}");
            }
            assert_eq!(FOB_QUEUE_LEN, 4);
            for cmd in FOB_CMDS {
                assert_eq!(
                    rig.fob(cmd).await,
                    CommandOutcome::Refused(RefusalReason::Busy),
                    "{cmd:?}"
                );
            }
            assert_eq!(rig.mask(), OutputMask::LOCK);
            rig.run_for(15_000).await;
            let got: std::vec::Vec<OutputMask> =
                rig.presses_since(0).iter().map(|(_, o)| *o).collect();
            let mut want = std::vec::Vec::new();
            for cmd in [FobCommand::Lock].iter().chain(queued.iter()) {
                for _ in 0..cmd.presses(&cfg) {
                    want.push(cmd.output());
                }
            }
            assert_eq!(got, want);
            assert!(!rig.sup.fob_busy());
            // Room again.
            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);

            // While START is on nothing is pressed: four wait, a fifth is Busy.
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            assert!(rig.mask().contains(OutputMask::START));
            for cmd in queued {
                assert_eq!(rig.fob(cmd).await, CommandOutcome::Confirmed, "{cmd:?}");
            }
            assert_eq!(
                rig.fob(FobCommand::Panic).await,
                CommandOutcome::Refused(RefusalReason::Busy)
            );
            assert!(!rig.mask().intersects(OutputMask::FOB));
        });
    }

    #[test]
    fn kill_mid_press_clears_the_press_and_the_queue_for_good() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            let run_mask = OutputMask::M | OutputMask::RUN | OutputMask::ACC;
            assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
            assert_eq!(rig.mask(), run_mask | OutputMask::UNLOCK);
            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
            assert_eq!(rig.fob(FobCommand::Panic).await, CommandOutcome::Confirmed);
            rig.run_for(200).await;
            assert_eq!(rig.mask(), run_mask | OutputMask::UNLOCK);

            // KILL (brake) mid-press: the press and the queue are gone.
            rig.inp.brake = true;
            rig.tick().await;
            let t_kill = rig.now;
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(!rig.sup.fob_busy());
            let idx = rig.relays.hist_len;
            rig.inp.brake = false;
            rig.run_until(cfg.handoff_window_ms + 100, |r| r.state().is_driving_key())
                .await;
            rig.run_for(10_000).await;
            assert!(rig.presses_since(idx).is_empty(), "nothing resumes");

            // A new command right after a KILL that cut a press waits out the release gap,
            // then is pressed in full.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            rig.fob(FobCommand::Unlock).await;
            rig.run_for(200).await;
            rig.inp.brake = true;
            rig.tick().await;
            let t_kill2 = rig.now;
            rig.inp.brake = false;
            let idx = rig.relays.hist_len;
            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
            assert_eq!(rig.mask(), OutputMask::NONE);
            rig.run_for(3_000).await;
            assert_eq!(
                rig.presses_since(idx),
                std::vec![(t_kill2 + cfg.fob_gap_ms, OutputMask::LOCK)]
            );
            assert!(t_kill2 >= t_kill);
        });
    }

    #[test]
    fn lock_unlock_and_panic_allowed_in_every_state() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            let cmds = [FobCommand::Lock, FobCommand::Unlock, FobCommand::Panic];

            // During a remote run: pressed on top of the running outputs, which stay as
            // they are.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            let run_mask = OutputMask::M | OutputMask::RUN | OutputMask::ACC;
            let idx = rig.relays.hist_len;
            for cmd in cmds {
                assert_eq!(rig.fob(cmd).await, CommandOutcome::Confirmed, "{cmd:?}");
            }
            assert_eq!(rig.mask(), run_mask | OutputMask::LOCK);
            rig.run_for(6_000).await;
            assert_eq!(rig.presses_since(idx).len(), 4);
            assert!(rig.relays.history()[idx..]
                .iter()
                .all(|(_, m)| m.contains(run_mask)));
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.relays.reset_count, 0);

            // Driving on the key and moving, with a stale speed, handing off, and in the
            // fault cooldown: accepted and pressed.
            for case in ["driving", "stale speed", "handing off", "cooldown"] {
                let mut rig = Rig::new();
                match case {
                    "driving" => {
                        rig.eng.rpm = Some(cfg.running_rpm_threshold + 1);
                        rig.eng.speed_kmh = Some(60);
                        rig.tick().await;
                        assert!(rig.state().is_driving_key());
                    }
                    "stale speed" => rig.eng.speed_kmh = None,
                    "handing off" => {
                        rig.drive_to_stage("RemoteRunning").await;
                        rig.sup.request_stop(rig.now, &mut rig.relays).await;
                        assert!(matches!(rig.state(), IgnitionState::HandingOff { .. }));
                    }
                    _ => {
                        rig.relays.fail_next = true;
                        rig.sup
                            .request_fob(rig.now, FobCommand::Lock, &mut rig.relays)
                            .await;
                        assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
                        rig.run_for(cfg.fob_gap_ms).await;
                    }
                }
                let idx = rig.relays.hist_len;
                for cmd in cmds {
                    assert_eq!(
                        rig.fob(cmd).await,
                        CommandOutcome::Confirmed,
                        "{case} {cmd:?}"
                    );
                }
                rig.run_for(cfg.handoff_window_ms).await;
                assert_eq!(rig.presses_since(idx).len(), 4, "{case}");
            }
        });
    }

    #[test]
    fn trunk_only_when_parked_with_engine_off() {
        block_on(async {
            let trunk = |rig: &mut Rig, eng: EngineView, gear: Option<bool>| {
                let now = rig.now;
                let eng = EngineView {
                    gear_is_park: gear,
                    ..eng
                };
                block_on(rig.sup.request_trunk_release(now, eng, &mut rig.relays))
            };
            let parked = EngineView {
                rpm: None,
                speed_kmh: Some(0),
                ..EngineView::default()
            };
            let refused = CommandOutcome::Refused(RefusalReason::NotParked);
            let listen = IgnitionConfig::default_config().listen_ms;

            // Parked, engine off, fresh speed 0: allowed with the gear unknown or in Park,
            // whether the bus is asleep or awake.
            for gear in [None, Some(true)] {
                for awake in [false, true] {
                    let mut rig = Rig::new();
                    let eng = EngineView {
                        last_hs_rx_ms: awake.then_some(rig.now),
                        ..parked
                    };
                    assert_eq!(trunk(&mut rig, eng, gear), CommandOutcome::Confirmed);
                    assert_eq!(rig.mask(), OutputMask::TRUNK);
                }
            }
            let mut rig = Rig::new();
            rig.eng.rpm = Some(0);
            assert_eq!(trunk(&mut rig, standing(), None), CommandOutcome::Confirmed);

            // Parked with the bus asleep and no speed reply: allowed. Asleep is no HS-CAN
            // frame ever, or none within listen_ms, although the receiver listened.
            // With the battery resting (below vbat_running_mv for 5 s).
            for last in [None, Some(0)] {
                let mut rig = Rig::new();
                rig.run_for(listen + 5_000).await;
                let asleep = EngineView {
                    speed_kmh: None,
                    last_hs_rx_ms: last,
                    last_listen_ms: Some(rig.now),
                    ..parked
                };
                assert_eq!(
                    trunk(&mut rig, asleep, None),
                    CommandOutcome::Confirmed,
                    "{last:?}"
                );
                assert_eq!(
                    trunk(&mut rig, asleep, Some(true)),
                    CommandOutcome::Confirmed
                );
            }

            // A quiet bus (or one never heard) with a charging battery is not evidence of
            // a parked car (it may be a dead receiver while driven): refused. So is a
            // quiet bus before any voltage was polled.
            for last in [None, Some(0)] {
                let mut rig = Rig::new();
                rig.advance(listen);
                let asleep = EngineView {
                    speed_kmh: None,
                    last_hs_rx_ms: last,
                    last_listen_ms: Some(rig.now),
                    ..parked
                };
                assert_eq!(trunk(&mut rig, asleep, None), refused, "no poll {last:?}");
                rig.inp.vbat_mv = rig.cfg().vbat_running_mv;
                rig.tick().await;
                assert_eq!(rig.state(), IgnitionState::Parked);
                assert_eq!(trunk(&mut rig, asleep, None), refused, "charging {last:?}");
                assert_eq!(
                    trunk(&mut rig, asleep, Some(true)),
                    refused,
                    "charging {last:?}"
                );
                // A fresh speed of 0 is still enough while charging.
                assert_eq!(trunk(&mut rig, parked, None), CommandOutcome::Confirmed);
                // Resting again: allowed.
                rig.inp.vbat_mv = rig.cfg().vbat_running_mv - 1;
                rig.run_for(6_000).await;
                assert_eq!(trunk(&mut rig, asleep, None), CommandOutcome::Confirmed);
            }

            // Parked but: gear out of Park, bus awake with a stale speed, bus awake with a
            // fresh non-zero speed, or the engine turning. Refused, nothing pressed.
            let mut rig = Rig::new();
            rig.advance(listen);
            assert_eq!(trunk(&mut rig, parked, Some(false)), refused);
            let asleep_in_gear = EngineView {
                speed_kmh: None,
                ..parked
            };
            assert_eq!(trunk(&mut rig, asleep_in_gear, Some(false)), refused);
            // A frame listen_ms - 1 ago is an awake bus.
            let stale = EngineView {
                speed_kmh: None,
                last_hs_rx_ms: Some(rig.now - listen + 1),
                ..parked
            };
            assert_eq!(trunk(&mut rig, stale, None), refused);
            assert_eq!(trunk(&mut rig, stale, Some(true)), refused);
            let moving = EngineView {
                speed_kmh: Some(1),
                last_hs_rx_ms: Some(rig.now),
                ..parked
            };
            assert_eq!(trunk(&mut rig, moving, Some(true)), refused);
            let turning = EngineView {
                rpm: Some(300),
                ..parked
            };
            assert_eq!(trunk(&mut rig, turning, Some(true)), refused);
            let turning_asleep = EngineView {
                rpm: Some(300),
                speed_kmh: None,
                ..parked
            };
            assert_eq!(trunk(&mut rig, turning_asleep, Some(true)), refused);
            assert!(rig.relays.history().is_empty());

            // Every session state (arming, cranking, running): refused, bus asleep or not.
            for stage in STAGES {
                let mut rig = Rig::new();
                rig.drive_to_stage(stage).await;
                let eng = EngineView {
                    speed_kmh: Some(0),
                    ..rig.eng
                };
                assert_eq!(trunk(&mut rig, eng, Some(true)), refused, "{stage}");
                assert_eq!(trunk(&mut rig, parked, Some(true)), refused, "{stage}");
                assert!(
                    !rig.relays.ever(|m| m.contains(OutputMask::TRUNK)),
                    "{stage}"
                );
            }

            // Handing off after a stop, with the engine reported stopped: refused.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            rig.sup.request_stop(rig.now, &mut rig.relays).await;
            assert!(matches!(rig.state(), IgnitionState::HandingOff { .. }));
            assert_eq!(trunk(&mut rig, standing(), Some(true)), refused);
            // Once parked after the watch window: allowed.
            rig.eng.rpm = Some(0);
            rig.run_for(rig.cfg().handoff_window_ms + TICK).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            assert_eq!(
                trunk(&mut rig, standing(), Some(true)),
                CommandOutcome::Confirmed
            );

            // Driving on the key, even at a reported 0 or a quiet bus: refused.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert!(rig.state().is_driving_key());
            assert_eq!(trunk(&mut rig, parked, Some(true)), refused);
            assert_eq!(trunk(&mut rig, asleep_in_gear, None), refused);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::TRUNK)));

            // The fault cooldown is engine off: allowed.
            let mut rig = Rig::new();
            rig.relays.fail_next = true;
            rig.sup
                .request_fob(rig.now, FobCommand::Lock, &mut rig.relays)
                .await;
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
            assert_eq!(trunk(&mut rig, parked, None), CommandOutcome::Confirmed);
        });
    }

    #[test]
    fn queued_trunk_is_checked_again_when_its_press_would_begin() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            // Unlock (two presses) then trunk, both accepted while parked.
            async fn queue_unlock_then_trunk(rig: &mut Rig) -> usize {
                rig.tick().await;
                let idx = rig.relays.hist_len;
                assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
                assert_eq!(rig.fob(FobCommand::Trunk).await, CommandOutcome::Confirmed);
                rig.tick().await;
                idx
            }

            // Nothing changes: the trunk is pressed in full after the unlock.
            let mut rig = Rig::new();
            let idx = queue_unlock_then_trunk(&mut rig).await;
            rig.run_for(6_000).await;
            let outs: std::vec::Vec<OutputMask> =
                rig.presses_since(idx).iter().map(|(_, o)| *o).collect();
            assert_eq!(
                outs,
                [
                    OutputMask::UNLOCK,
                    OutputMask::UNLOCK,
                    OutputMask::TRUNK,
                    OutputMask::TRUNK
                ]
            );

            // A key drive begins before the trunk's turn: dropped, never pressed.
            let mut rig = Rig::new();
            let idx = queue_unlock_then_trunk(&mut rig).await;
            rig.eng.rpm = Some(cfg.running_rpm_threshold + 1);
            rig.eng.last_hs_rx_ms = Some(rig.now);
            rig.tick().await;
            assert!(rig.state().is_driving_key());
            rig.run_for(6_000).await;
            let outs: std::vec::Vec<OutputMask> =
                rig.presses_since(idx).iter().map(|(_, o)| *o).collect();
            assert_eq!(outs, [OutputMask::UNLOCK, OutputMask::UNLOCK]);
            assert!(!rig.sup.fob_busy());

            // A start begins before the trunk's turn: dropped; the start goes on once the
            // unlock is done.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(0);
            let idx = queue_unlock_then_trunk(&mut rig).await;
            assert_eq!(rig.request(900).await, CommandOutcome::Confirmed);
            rig.run_for(5_000).await;
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::TRUNK)));
            let outs: std::vec::Vec<OutputMask> =
                rig.presses_since(idx).iter().map(|(_, o)| *o).collect();
            assert_eq!(outs, [OutputMask::UNLOCK, OutputMask::UNLOCK]);
            assert!(!matches!(rig.state(), IgnitionState::Parked));

            // The bus wakes with no speed reply before the trunk's turn: dropped.
            let mut rig = Rig::new();
            rig.eng.speed_kmh = None;
            rig.run_for(10_000).await;
            rig.eng.last_listen_ms = Some(rig.now);
            let idx = queue_unlock_then_trunk(&mut rig).await;
            rig.eng.last_hs_rx_ms = Some(rig.now);
            rig.run_for(6_000).await;
            let outs: std::vec::Vec<OutputMask> =
                rig.presses_since(idx).iter().map(|(_, o)| *o).collect();
            assert_eq!(outs, [OutputMask::UNLOCK, OutputMask::UNLOCK]);
        });
    }

    // ---- Key takeover and the expander ---------------------------------------------------

    #[test]
    fn key_takeover_leaves_no_saved_fault_and_a_later_start_is_accepted() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            // Ends the key drive (engine off on the key) and checks a new start runs.
            async fn later_start_runs(rig: &mut Rig) {
                rig.eng.rpm = Some(0);
                rig.run_until(rig.cfg().engine_off_confirm_ms + 100, |r| {
                    r.state() == IgnitionState::Parked
                })
                .await;
                assert_eq!(rig.sup.latched_fault(), None);
                rig.begin(900).await;
                rig.continue_to_running().await;
                assert_eq!(rig.sup.latched_fault(), None);
            }

            // Path 1: key turned to RUN during the run, brake untouched; the run timer
            // ends the run and the engine keeps running on the key.
            let mut rig = Rig::new();
            rig.begin(cfg.min_run_s).await;
            rig.continue_to_running().await;
            rig.run_until(
                u64::from(cfg.min_run_s) * 1_000 + cfg.handoff_window_ms,
                |r| r.state().is_driving_key(),
            )
            .await;
            assert_eq!(rig.alert_count(AlertEvent::RemoteStartExpired), 1);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::EngineStillRunning)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            later_start_runs(&mut rig).await;

            // Path 2: key turned through START during the run (START wire high with the
            // START output off, after it read low), engine still running: a takeover, not
            // StartStuck.
            {
                let stage = "RemoteRunning";
                let mut rig = Rig::new();
                rig.drive_to_cranking(900).await;
                rig.eng.rpm = Some(900);
                rig.run_until(10_000, |r| {
                    matches!(r.state(), IgnitionState::RemoteRunning { .. })
                })
                .await;
                rig.run_for(cfg.start_release_ms).await;
                assert!(rig.state().is_remote_run(), "{stage}");
                rig.clear_alerts();
                rig.start_override = Some(true);
                rig.tick().await;
                assert!(
                    is_handing_off(rig.state(), KillReason::Takeover),
                    "{stage}: {:?}",
                    rig.state()
                );
                assert_eq!(rig.mask(), OutputMask::NONE);
                rig.run_for(300).await;
                rig.start_override = None;
                rig.run_until(cfg.handoff_window_ms + 100, |r| r.state().is_driving_key())
                    .await;
                assert_eq!(rig.n_alerts, 0, "{stage}");
                assert_eq!(rig.sup.latched_fault(), None, "{stage}");
                later_start_runs(&mut rig).await;
            }
        });
    }

    #[test]
    fn welded_start_after_the_engine_catches_latches_start_stuck() {
        block_on(async {
            for mode in [StartMode::Pulse, StartMode::HoldUntilRunning] {
                let mut cfg = IgnitionConfig::default_config();
                cfg.start_mode = mode;
                let mut rig = Rig::with_config(cfg);
                rig.drive_to_cranking(900).await;
                assert!(rig.mask().contains(OutputMask::START), "{mode:?}");
                rig.clear_alerts();
                // The engine catches while START is on; the START contact stays closed.
                rig.start_override = Some(true);
                rig.eng.rpm = Some(900);
                let t_kill = rig.run_until(2_000, |r| r.mask() == OutputMask::NONE).await;
                // START dropped on the catch, then the wire still high past start_release_ms.
                let h = rig.relays.history();
                let t_drop = h
                    .windows(2)
                    .find(|w| {
                        w[0].1.contains(OutputMask::START) && !w[1].1.contains(OutputMask::START)
                    })
                    .map(|w| w[1].0)
                    .unwrap();
                assert!(h
                    .iter()
                    .any(|(t, m)| *t == t_drop && m.contains(OutputMask::RUN)));
                assert!(t_kill - t_drop >= cfg.start_release_ms, "{mode:?}");
                assert!(t_kill - t_drop <= cfg.start_release_ms + TICK, "{mode:?}");
                assert!(is_handing_off(rig.state(), KillReason::Fault), "{mode:?}");
                assert_eq!(
                    rig.sup.latched_fault(),
                    Some(FaultCode::StartStuck),
                    "{mode:?}"
                );
                // The alert sent is the StartStuck fault and nothing else.
                assert_eq!(rig.n_alerts, 1, "{mode:?}");
                assert_eq!(
                    rig.alerts[0],
                    Some(AlertEvent::Fault(FaultCode::StartStuck))
                );
                assert_eq!(rig.relays.reset_count, 1);

                // Later starts are refused, however long after.
                rig.start_override = None;
                rig.eng.rpm = Some(0);
                rig.run_for(cfg.handoff_window_ms + cfg.fault_cooldown_ms + 1_000)
                    .await;
                assert_eq!(
                    rig.request(900).await,
                    CommandOutcome::Refused(RefusalReason::FaultLatched),
                    "{mode:?}"
                );
            }
        });
    }

    #[test]
    fn no_start_outcome_depends_on_an_expander_input() {
        block_on(async {
            // The only expander-derived input is `expander_ok` (the probe answered); no pin
            // of the expander is read. A full session (start, run, timer, stop) runs the
            // same whether or not the probe answers anywhere outside the master check.
            async fn session(fail_outside_master_check: bool) -> (Rig, usize) {
                let mut rig = Rig::new();
                rig.eng.rpm = Some(0);
                rig.begin(60).await;
                for _ in 0..12_000 {
                    rig.expander_fail = fail_outside_master_check
                        && !matches!(rig.state(), IgnitionState::MasterCheck { .. });
                    if matches!(rig.state(), IgnitionState::Cranking { .. })
                        && !rig.mask().contains(OutputMask::START)
                    {
                        rig.eng.rpm = Some(900);
                    }
                    if matches!(rig.state(), IgnitionState::HandingOff { .. }) {
                        rig.eng.rpm = Some(0);
                    }
                    rig.tick().await;
                }
                let n = rig.n_alerts;
                (rig, n)
            }
            let (a, na) = session(false).await;
            let (b, nb) = session(true).await;
            assert_eq!(a.state(), IgnitionState::Parked);
            assert_eq!(a.relays.history(), b.relays.history());
            assert_eq!(a.alerts[..na], b.alerts[..nb]);
            assert_eq!(a.sup.latched_fault(), None);
            assert_eq!(b.sup.latched_fault(), None);
            assert_eq!(a.alert_count(AlertEvent::RemoteStartExpired), 1);
            assert!(a.relays.ever(|m| m.contains(OutputMask::START)));
        });
    }

    #[test]
    fn trunk_release_writes_relays_before_confirming() {
        block_on(async {
            // Confirmed means TRUNK is already on the relays, with no tick in between.
            let mut rig = Rig::new();
            assert_eq!(
                rig.sup
                    .request_trunk_release(rig.now, rig.eng, &mut rig.relays)
                    .await,
                CommandOutcome::Confirmed
            );
            assert_eq!(rig.mask(), OutputMask::TRUNK);

            // A failed expander write is reported, not confirmed.
            let mut rig = Rig::new();
            rig.relays.fail_next = true;
            assert_eq!(
                rig.sup
                    .request_trunk_release(rig.now, rig.eng, &mut rig.relays)
                    .await,
                CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault)
            );
        });
    }

    #[test]
    fn expander_bus_fault_resets_and_cools_down() {
        block_on(async {
            let mut rig = Rig::new();
            rig.relays.fail_next = true;
            assert_eq!(
                rig.sup
                    .request_fob(rig.now, FobCommand::Lock, &mut rig.relays)
                    .await,
                CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault)
            );
            assert_eq!(rig.relays.reset_count, 1);
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::CooldownActive)
            );

            // Through poll() the fault is reported as an alert.
            let mut rig = Rig::new();
            rig.begin(900).await;
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::AwakeCheck { .. })
            })
            .await;
            rig.relays.fail_next = true;
            rig.run_until(10_000, |r| {
                r.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)) == 1
            })
            .await;
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            rig.run_until(rig.cfg().handoff_window_ms + TICK, |r| {
                matches!(r.state(), IgnitionState::FaultCooldown { .. })
            })
            .await;
        });
    }

    // ---- Key drive and brake plausibility ------------------------------------------------

    #[test]
    fn key_drive_detection_and_end() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            assert_eq!(rig.state(), IgnitionState::Parked);

            rig.eng.rpm = Some(cfg.running_rpm_threshold);
            rig.tick().await;
            assert_eq!(rig.state(), IgnitionState::Parked, "threshold is exclusive");
            rig.eng.rpm = Some(cfg.running_rpm_threshold + 1);
            rig.tick().await;
            assert_eq!(
                rig.state(),
                IgnitionState::DrivingKey { off_since_ms: None }
            );
            assert_eq!(rig.sup.vehicle_state(rig.now), VehicleState::DrivingHidden);
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::AlreadyDriving)
            );
            assert_eq!(
                rig.sup.extend_run(300),
                CommandOutcome::Refused(RefusalReason::AlreadyDriving)
            );

            // No running engine for engine_off_confirm_ms: Parked.
            rig.eng.rpm = Some(0);
            rig.tick().await;
            let t_off = rig.now;
            assert_eq!(
                rig.state(),
                IgnitionState::DrivingKey {
                    off_since_ms: Some(t_off)
                }
            );
            rig.run_for(cfg.engine_off_confirm_ms - TICK).await;
            assert!(rig.state().is_driving_key());
            rig.tick().await;
            assert_eq!(rig.now - t_off, cfg.engine_off_confirm_ms);
            assert_eq!(rig.state(), IgnitionState::Parked);

            // A reading that comes back resets the confirm timer.
            rig.eng.rpm = Some(900);
            rig.tick().await;
            rig.eng.rpm = Some(0);
            rig.run_for(cfg.engine_off_confirm_ms - 2 * TICK).await;
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert_eq!(
                rig.state(),
                IgnitionState::DrivingKey { off_since_ms: None }
            );
            rig.eng.rpm = None;
            rig.run_for(cfg.engine_off_confirm_ms + TICK).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            // Nothing was ever energised by driving on the key.
            assert!(rig.relays.history().is_empty());
        });
    }

    #[test]
    fn brake_plausibility_latches_only_without_a_brake_press() {
        block_on(async {
            #[derive(Clone, Copy, PartialEq)]
            enum Brake {
                None,
                Midway,
                AtStop,
                AfterStop(u64),
            }
            // One key-drive segment: up to `peak`, back to rest, then the brake as given,
            // then rest past brake_after_stop_ms.
            async fn segment(rig: &mut Rig, brake: Brake, peak: u16) {
                let after = rig.cfg().brake_after_stop_ms;
                rig.eng.speed_kmh = Some(peak / 2);
                rig.tick().await;
                rig.eng.speed_kmh = Some(peak);
                rig.inp.brake = brake == Brake::Midway;
                rig.tick().await;
                rig.inp.brake = false;
                rig.eng.speed_kmh = Some(peak / 2);
                rig.tick().await;
                rig.eng.speed_kmh = Some(0);
                rig.inp.brake = brake == Brake::AtStop;
                rig.tick().await;
                rig.inp.brake = false;
                if let Brake::AfterStop(ms) = brake {
                    rig.run_for(ms - TICK).await;
                    rig.inp.brake = true;
                    rig.tick().await;
                    rig.inp.brake = false;
                }
                rig.run_for(after + 100).await;
            }
            async fn key_drive() -> Rig {
                let mut rig = Rig::new();
                rig.eng.rpm = Some(900);
                rig.tick().await;
                assert!(rig.state().is_driving_key());
                rig
            }
            let after = IgnitionConfig::default_config().brake_after_stop_ms;
            assert_eq!(after, 5_000);

            // Two segments in a row that reached 20 km/h with no brake seen at all:
            // BrakeSenseFault, latched after the second.
            let mut rig = key_drive().await;
            segment(&mut rig, Brake::None, 40).await;
            assert_eq!(rig.sup.latched_fault(), None, "one unbraked segment");
            assert_eq!(rig.n_alerts, 0);
            segment(&mut rig, Brake::None, 40).await;
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::BrakeSenseFault)),
                1
            );
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::FaultLatched)
            );

            // The brake seen at the stop, earlier in the segment, or within
            // brake_after_stop_ms after the stop (coasting to a stop, then braking): no fault,
            // however many such segments.
            for brake in [
                Brake::AtStop,
                Brake::Midway,
                Brake::AfterStop(TICK),
                Brake::AfterStop(after),
            ] {
                let mut rig = key_drive().await;
                for _ in 0..3 {
                    segment(&mut rig, brake, 40).await;
                }
                assert_eq!(rig.sup.latched_fault(), None);
                assert_eq!(rig.n_alerts, 0);
            }

            // The second stop too is judged only after that time: a late press clears the first.
            let mut rig = key_drive().await;
            segment(&mut rig, Brake::None, 40).await;
            segment(&mut rig, Brake::AfterStop(after), 40).await;
            assert_eq!(rig.sup.latched_fault(), None);

            // A segment that never reached the minimum speed proves nothing either way.
            let mut rig = key_drive().await;
            segment(&mut rig, Brake::None, 16).await;
            segment(&mut rig, Brake::None, 16).await;
            assert_eq!(rig.sup.latched_fault(), None);
            // Exactly the minimum counts.
            segment(&mut rig, Brake::None, 20).await;
            segment(&mut rig, Brake::None, 20).await;
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
        });
    }

    #[test]
    fn start_needs_a_fresh_speed_of_zero_before_start_goes_on() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            // RPM 0 with the speed unknown: never cranks; ends like a missing RPM reply
            // (CanBusFault alert, fault KILL, cooldown), nothing latched.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(0);
            rig.eng.speed_kmh = None;
            rig.begin(900).await;
            rig.run_until(30_000, |r| {
                matches!(r.state(), IgnitionState::WakeWait { .. })
            })
            .await;
            let t_wake = rig.now;
            let t_kill = rig
                .run_until(cfg.pcm_wake_ms + 100, |r| {
                    is_handing_off(r.state(), KillReason::Fault)
                })
                .await;
            assert_eq!(t_kill - t_wake, cfg.pcm_wake_ms);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::CanBusFault)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            rig.run_until(cfg.handoff_window_ms + 100, |r| {
                matches!(r.state(), IgnitionState::FaultCooldown { .. })
            })
            .await;
            rig.run_for(cfg.fault_cooldown_ms + 100).await;
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
            assert_eq!(rig.sup.latched_fault(), None);

            // Speed arriving as a fresh 0 during the wake: cranks.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(0);
            rig.eng.speed_kmh = None;
            rig.begin(900).await;
            rig.run_until(30_000, |r| {
                matches!(r.state(), IgnitionState::WakeWait { .. })
            })
            .await;
            rig.run_for(2_000).await;
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
            rig.eng.speed_kmh = Some(0);
            rig.run_until(cfg.run_before_start_ms + 100, |r| {
                matches!(r.state(), IgnitionState::Cranking { .. })
            })
            .await;
            assert!(rig.mask().contains(OutputMask::START));

            // A fresh non-zero speed during the wake: takeover KILL as before, no START.
            let mut rig = Rig::new();
            rig.eng.rpm = Some(0);
            rig.begin(900).await;
            rig.run_until(30_000, |r| {
                matches!(r.state(), IgnitionState::WakeWait { .. })
            })
            .await;
            rig.eng.speed_kmh = Some(3);
            rig.tick().await;
            assert!(is_handing_off(rig.state(), KillReason::Takeover));
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
            assert_eq!(rig.sup.latched_fault(), None);
        });
    }

    // ---- Mid-run stall, no-CAN cap, fuel, run timer --------------------------------------

    #[test]
    fn mid_run_stall_after_confirm_time() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();

            rig.eng.rpm = Some(cfg.stall_rpm_threshold);
            rig.run_for(2 * cfg.stall_confirm_ms).await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));

            rig.eng.rpm = Some(cfg.stall_rpm_threshold - 1);
            rig.tick().await;
            rig.run_for(cfg.stall_confirm_ms - TICK).await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.n_alerts, 0);
            assert_eq!(
                rig.tick().await,
                Some(AlertEvent::Fault(FaultCode::MidRunStall))
            );
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            rig.run_for(cfg.handoff_window_ms + TICK).await;
            assert_eq!(rig.state(), IgnitionState::Parked);

            // A dip that recovers does not accumulate.
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            for _ in 0..3 {
                rig.eng.rpm = Some(200);
                rig.run_for(cfg.stall_confirm_ms - 2 * TICK).await;
                rig.eng.rpm = Some(900);
                rig.run_for(2 * TICK).await;
            }
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.relays.reset_count, 0);
        });
    }

    #[test]
    fn no_can_session_is_capped_from_engine_start() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            assert_eq!(cfg.no_can_session_cap_ms, 600_000);
            // A long requested run, so the cap (not the run timer) ends it.
            rig.begin(cfg.max_run_s).await;
            rig.continue_to_cranking().await;
            rig.eng.rpm = Some(900);
            let t_post = rig
                .run_until(200, |r| {
                    matches!(r.state(), IgnitionState::PostCrank { .. })
                })
                .await;
            // From now on the PCM gives no RPM reply; the alternator still charges.
            rig.eng.rpm = None;
            rig.inp.vbat_mv = 14_200;
            rig.run_until(cfg.bypass_release_ms + 100, |r| {
                matches!(r.state(), IgnitionState::RemoteRunning { .. })
            })
            .await;
            assert_eq!(
                rig.mask(),
                OutputMask::M | OutputMask::RUN | OutputMask::ACC
            );

            rig.advance(t_post + cfg.no_can_session_cap_ms - TICK - rig.now);
            assert_eq!(rig.poll().await, None);
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.relays.reset_count, 0);
            assert_eq!(rig.tick().await, Some(AlertEvent::RemoteStartExpired));
            assert_eq!(rig.now, t_post + cfg.no_can_session_cap_ms);
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
        });
    }

    #[test]
    fn low_fuel_interlock_and_live_cutoff() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            let (inp, eng) = (rig.inp, rig.eng);

            // Below 10.0% (20) -> refused with LowFuelLockout.
            assert_eq!(
                rig.sup.request_start_with_fuel(
                    rig.now,
                    inp,
                    eng,
                    false,
                    Some(cfg.low_fuel_threshold_x2 - 1),
                    900,
                ),
                CommandOutcome::Refused(RefusalReason::LowFuelLockout)
            );
            assert_eq!(rig.mask(), OutputMask::NONE);

            // At 10.0% (20) -> confirmed.
            assert_eq!(
                rig.sup.request_start_with_fuel(
                    rig.now,
                    inp,
                    eng,
                    false,
                    Some(cfg.low_fuel_threshold_x2),
                    900,
                ),
                CommandOutcome::Confirmed
            );
            rig.continue_to_running().await;

            // Live fuel at the threshold -> no cutoff.
            assert_eq!(
                rig.sup
                    .check_live_fuel_cutoff(
                        rig.now,
                        Some(cfg.low_fuel_threshold_x2),
                        &mut rig.relays
                    )
                    .await,
                None
            );
            // Below it -> KILL and LowFuelCutoff.
            assert_eq!(
                rig.sup
                    .check_live_fuel_cutoff(
                        rig.now,
                        Some(cfg.low_fuel_threshold_x2 - 2),
                        &mut rig.relays
                    )
                    .await,
                Some(AlertEvent::Fault(FaultCode::LowFuelCutoff))
            );
            assert_eq!(
                rig.sup.idle_stop_outcome(),
                Some(rstart_proto::IdleOutcome::Fault)
            );
            assert_eq!(rig.relays.reset_count, 1);
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            rig.eng.rpm = Some(0);
            rig.run_for(cfg.handoff_window_ms + TICK).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
        });
    }

    #[test]
    fn fuel_unknown_refuses_start_after_battery_before_brake() {
        block_on(async {
            let mut rig = Rig::new();
            let (inp, eng) = (rig.inp, rig.eng);
            // No reading ever -> FuelUnknown.
            assert_eq!(
                rig.sup
                    .request_start_with_fuel(rig.now, inp, eng, false, None, 900),
                CommandOutcome::Refused(RefusalReason::FuelUnknown)
            );
            assert_eq!(rig.state(), IgnitionState::Parked);
            // The battery lockout is checked first.
            assert_eq!(
                rig.sup
                    .request_start_with_fuel(rig.now, inp, eng, true, None, 900),
                CommandOutcome::Refused(RefusalReason::LowBatteryLockout)
            );
            // The brake is checked after.
            let mut braking = inp;
            braking.brake = true;
            assert_eq!(
                rig.sup
                    .request_start_with_fuel(rig.now, braking, eng, false, None, 900),
                CommandOutcome::Refused(RefusalReason::FuelUnknown)
            );
            // Any known reading, however old, passes the fuel check.
            assert_eq!(
                rig.sup
                    .request_start_with_fuel(rig.now, inp, eng, false, Some(100), 900),
                CommandOutcome::Confirmed
            );
        });
    }

    #[test]
    fn unknown_speed_is_not_standing_still() {
        // Unknown speed with an awake bus, or a quiet bus with a
        // charging battery, is not stationary.
        block_on(async {
            let mut rig = Rig::new();
            rig.run_for(10_000).await;
            let now = rig.now;
            let unknown = EngineView {
                last_hs_rx_ms: Some(now),
                last_listen_ms: Some(now),
                ..EngineView::default()
            };
            assert!(!rig.sup.vehicle_stationary(now, &unknown));
            let quiet = EngineView {
                last_hs_rx_ms: None,
                ..unknown
            };
            assert!(rig.sup.vehicle_stationary(now, &quiet));
            rig.inp.vbat_mv = rig.cfg().vbat_running_mv;
            rig.tick().await;
            assert!(!rig.sup.vehicle_stationary(rig.now, &quiet));
        });
    }

    // ---- Remote-run duration, extend, trunk gating -------------------------------------

    #[test]
    fn run_duration_bounds() {
        block_on(async {
            let cfg = IgnitionConfig::default_config();
            assert_eq!((cfg.min_run_s, cfg.max_run_s), (60, 1_800));
            for bad in [0u16, 59, 1_801, u16::MAX] {
                let mut rig = Rig::new();
                assert_eq!(
                    rig.request(bad).await,
                    CommandOutcome::Refused(RefusalReason::InvalidArgument)
                );
                assert_eq!(rig.mask(), OutputMask::NONE);
                assert_eq!(rig.state(), IgnitionState::Parked);
            }
            for good in [60u16, 900, 1_800] {
                let mut rig = Rig::new();
                assert_eq!(rig.request(good).await, CommandOutcome::Confirmed);
            }
        });
    }

    #[test]
    fn extend_run_clamps_to_total_cap_and_refuses_at_cap() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();

            // Not running -> refused.
            assert_eq!(
                rig.sup.extend_run(300),
                CommandOutcome::Refused(RefusalReason::NotRunning)
            );

            // The run timer started when the engine was confirmed running.
            rig.begin(900).await;
            rig.continue_to_cranking().await;
            rig.eng.rpm = Some(900);
            let t_post = rig
                .run_until(200, |r| {
                    matches!(r.state(), IgnitionState::PostCrank { .. })
                })
                .await;
            // Extendable as soon as the engine is confirmed running (PostCrank).
            assert_eq!(rig.sup.extend_run(60), CommandOutcome::Confirmed);
            rig.run_until(cfg.bypass_release_ms + 100, |r| {
                matches!(r.state(), IgnitionState::RemoteRunning { .. })
            })
            .await;
            let settle_s = (cfg.bypass_release_ms / 1_000) as u16;

            let remaining = |sup: &IgnitionSupervisor, now: u64| match sup.vehicle_state(now) {
                VehicleState::RemoteRunning { remaining_s } => remaining_s,
                other => panic!("unexpected {other:?}"),
            };
            assert_eq!(remaining(&rig.sup, rig.now), 960 - settle_s);

            // Invalid arguments.
            assert_eq!(
                rig.sup.extend_run(59),
                CommandOutcome::Refused(RefusalReason::InvalidArgument)
            );
            assert_eq!(
                rig.sup.extend_run(1_801),
                CommandOutcome::Refused(RefusalReason::InvalidArgument)
            );

            // +300 s fits: remaining grows by exactly 300.
            assert_eq!(rig.sup.extend_run(300), CommandOutcome::Confirmed);
            assert_eq!(remaining(&rig.sup, rig.now), 1_260 - settle_s);

            // +1800 s would exceed 1800 s total from engine start: clamped.
            assert_eq!(rig.sup.extend_run(1_800), CommandOutcome::Confirmed);
            assert_eq!(remaining(&rig.sup, rig.now), 1_800 - settle_s);

            // Already at the cap -> RunLimitReached.
            assert_eq!(
                rig.sup.extend_run(60),
                CommandOutcome::Refused(RefusalReason::RunLimitReached)
            );

            // The cap is enforced: the run ends 1800 s after the engine started.
            let t_end = t_post + u64::from(cfg.max_run_s) * 1_000;
            rig.advance(t_end - TICK - rig.now);
            assert_eq!(rig.poll().await, None);
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));
            assert_eq!(rig.tick().await, Some(AlertEvent::RemoteStartExpired));
            assert_eq!(rig.now, t_end);
            // After expiry extend is refused (not running).
            assert_eq!(
                rig.sup.extend_run(60),
                CommandOutcome::Refused(RefusalReason::NotRunning)
            );
        });
    }

    // ---- The START wire while START is off -----------------------------------------------

    /// Expects the tick after the wire rose to be a takeover KILL that saves no fault.
    async fn expect_key_takeover(rig: &mut Rig, stage: &str) {
        rig.start_override = Some(true);
        rig.tick().await;
        assert!(
            is_handing_off(rig.state(), KillReason::Takeover),
            "{stage}: {:?}",
            rig.state()
        );
        assert_eq!(rig.mask(), OutputMask::NONE, "{stage}");
        assert_eq!(rig.sup.latched_fault(), None, "{stage}");
    }

    #[test]
    fn key_crank_before_our_start_is_a_takeover_and_saves_no_fault() {
        block_on(async {
            for stage in ["MasterCheck", "Bypass", "WakeWait"] {
                let mut rig = Rig::new();
                rig.drive_to_stage(stage).await;
                rig.run_for(rig.cfg().start_release_ms).await;
                expect_key_takeover(&mut rig, stage).await;
            }
        });
    }

    #[test]
    fn key_crank_after_our_start_has_dropped_is_a_takeover_and_saves_no_fault() {
        block_on(async {
            // The engine is slow to catch: the owner helps with the key.
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            rig.run_for(rig.cfg().start_pulse_ms + rig.cfg().start_release_ms + TICK)
                .await;
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));
            expect_key_takeover(&mut rig, "Cranking").await;

            // The same right after it caught.
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            rig.eng.rpm = Some(900);
            rig.run_for(rig.cfg().start_release_ms + 2 * TICK).await;
            assert!(matches!(rig.state(), IgnitionState::PostCrank { .. }));
            expect_key_takeover(&mut rig, "PostCrank").await;
        });
    }

    #[test]
    fn start_wire_high_from_the_moment_m_closes_is_latched() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("MasterCheck").await;
            // The wire follows M after a few milliseconds, so the first reading is still low.
            rig.tick().await;
            rig.start_override = Some(true);
            rig.run_for(rig.cfg().start_release_ms).await;
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartStuck));
        });
    }

    #[test]
    fn key_crank_during_the_pre_start_check_abandons_the_start_and_saves_no_fault() {
        block_on(async {
            let mut rig = Rig::new();
            rig.begin(900).await;
            rig.start_override = Some(true);
            rig.run_for(CRANK_CAP_LIMIT_MS).await;
            assert_eq!(rig.sup.latched_fault(), None);
            assert_eq!(rig.relays.self_test_calls, 0, "the self-test waits");

            rig.start_override = None;
            rig.tick().await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);

            // Nothing of it is left for the next start.
            rig.begin(900).await;
            rig.continue_to_running().await;
        });
    }

    #[test]
    fn key_crank_during_the_car_awake_listen_abandons_the_start_and_saves_no_fault() {
        block_on(async {
            // From the first tick (a key turned during the self-test) to the last.
            for into_listen_ms in [0, 2_000, Rig::new().cfg().listen_ms - TICK] {
                let mut rig = Rig::new();
                rig.drive_to_stage("AwakeCheck").await;
                rig.run_for(into_listen_ms).await;
                // The bus is still silent, and the key is held past the end of the listen.
                rig.start_override = Some(true);
                rig.run_for(rig.cfg().listen_ms + 1_000).await;
                assert_eq!(rig.sup.latched_fault(), None, "{into_listen_ms}");
                assert_eq!(rig.state(), IgnitionState::Parked, "{into_listen_ms}");
                assert_eq!(
                    rig.alert_count(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
                    1
                );
                assert!(rig.relays.history().is_empty(), "nothing was energised");
            }
        });
    }

    #[test]
    fn start_wire_stuck_high_before_a_start_is_latched() {
        block_on(async {
            let mut rig = Rig::new();
            rig.start_override = Some(true);
            rig.begin(900).await;
            rig.run_for(20_000).await;
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartStuck));
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
            assert_eq!(rig.relays.self_test_calls, 0);
            assert!(rig.relays.history().is_empty(), "nothing was energised");
        });
    }

    // ---- START sense verdicts after a stalled loop ----------------------------------------

    #[test]
    fn cancelled_fob_commands_are_not_pressed_again() {
        block_on(async {
            // During the first press, and in the gap after it.
            for cancel_after_ms in [200, 800] {
                let mut rig = Rig::new();
                assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
                assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
                rig.run_for(cancel_after_ms).await;
                let now = rig.now;
                rig.sup.cancel_fob(now, &mut rig.relays).await;
                assert_eq!(rig.mask(), OutputMask::NONE);
                assert!(!rig.sup.fob_busy());
                rig.run_for(5_000).await;
                assert_eq!(rig.presses_since(0).len(), 1, "{cancel_after_ms}");
                assert_eq!(rig.state(), IgnitionState::Parked);
            }
        });
    }

    #[test]
    fn cancelling_a_fob_press_leaves_the_engine_running() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            let running = rig.mask();
            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
            let now = rig.now;
            rig.sup.cancel_fob(now, &mut rig.relays).await;
            assert_eq!(rig.mask(), running);
            // The next press waits out the gap, as after any release.
            assert_eq!(next_press_after(&mut rig, now).await, rig.cfg().fob_gap_ms);
        });
    }

    #[test]
    fn a_cancelled_fob_press_is_followed_by_the_gap() {
        block_on(async {
            // During the first press, and in the gap after it: the rest counts from the release.
            for (cancel_after_ms, wait_ms) in [(200, 500), (800, 200)] {
                let mut rig = Rig::new();
                assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
                rig.run_for(cancel_after_ms).await;
                let now = rig.now;
                rig.sup.cancel_fob(now, &mut rig.relays).await;
                assert_eq!(rig.sup.fob_wait_ms(now), wait_ms);
                assert_eq!(rig.sup.fob_wait_ms(now + wait_ms), 0);
            }
        });
    }

    // ---- The rest after a fob output or START -------------------------------------------

    #[test]
    fn fob_outputs_rest_after_start_and_after_each_other() {
        assert_eq!(fob_wait_ms(5_000, None, None, 500), 0);
        assert_eq!(fob_wait_ms(5_000, None, Some(4_800), 500), 300);
        assert_eq!(fob_wait_ms(5_000, Some(4_970), None, 500), 70);
        // The longer of the two.
        assert_eq!(fob_wait_ms(5_000, Some(4_970), Some(4_800), 500), 300);
        assert_eq!(fob_wait_ms(5_000, Some(4_990), Some(4_505), 500), 90);
        assert_eq!(fob_wait_ms(5_000, Some(4_900), Some(4_500), 500), 0);
    }

    /// One poll `gap_ms` after the last, with `sense` as the 2-of-3 filtered START reading.
    async fn poll_after(rig: &mut Rig, gap_ms: u64, sense: bool) {
        rig.start_override = Some(sense);
        rig.advance(gap_ms);
        rig.poll().await;
    }

    #[test]
    fn stalled_loop_after_start_on_is_not_a_start_sense_fault() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            // Two readings before the relay has closed, then a stall past the 150 ms limit:
            // the filter outvotes the first fresh high reading with the two old ones.
            poll_after(&mut rig, 5, false).await;
            poll_after(&mut rig, 5, false).await;
            poll_after(&mut rig, 200, false).await;
            poll_after(&mut rig, 5, true).await;
            assert_eq!(rig.sup.latched_fault(), None);
            assert!(matches!(
                rig.state(),
                IgnitionState::Cranking { sense_ok: true, .. }
            ));

            // A wire that stays low is still a fault, on the third reading after the stall.
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            poll_after(&mut rig, 200, false).await;
            poll_after(&mut rig, 5, false).await;
            assert_eq!(rig.sup.latched_fault(), None);
            poll_after(&mut rig, 5, false).await;
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartSenseFault));
            assert_eq!(rig.mask(), OutputMask::NONE);
        });
    }

    #[test]
    fn stalled_loop_after_start_off_is_not_a_stuck_start() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            rig.run_until(1_000, |r| !r.mask().contains(OutputMask::START))
                .await;
            // Two readings before the relay has opened, then a stall past the 100 ms grace.
            poll_after(&mut rig, 5, true).await;
            poll_after(&mut rig, 5, true).await;
            poll_after(&mut rig, 200, true).await;
            poll_after(&mut rig, 5, false).await;
            rig.start_override = None;
            rig.run_for(500).await;
            assert_eq!(rig.sup.latched_fault(), None);
            assert!(matches!(rig.state(), IgnitionState::Cranking { .. }));
        });
    }

    #[test]
    fn stalled_loop_after_m_closes_still_finds_a_welded_start() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("MasterCheck").await;
            // The stall hides the rise: the old low readings must not pass for a fallen wire.
            poll_after(&mut rig, 5, false).await;
            poll_after(&mut rig, 200, false).await;
            for _ in 0..3 {
                poll_after(&mut rig, 5, true).await;
            }
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::StartStuck));
        });
    }

    // ---- A failed expander write ----------------------------------------------------------

    /// Sends a Lock whose write fails.
    async fn failed_lock(rig: &mut Rig) {
        rig.relays.fail_next = true;
        assert_eq!(
            rig.fob(FobCommand::Lock).await,
            CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault)
        );
        assert_eq!(rig.mask(), OutputMask::NONE);
        assert!(!rig.sup.fob_busy());
    }

    #[test]
    fn failed_fob_write_does_not_end_a_key_drive() {
        block_on(async {
            let mut rig = Rig::new();
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert!(rig.state().is_driving_key());
            failed_lock(&mut rig).await;
            // At once: a cooldown entered here would end by itself on the next tick.
            assert!(rig.state().is_driving_key(), "{:?}", rig.state());
        });
    }

    #[test]
    fn failed_fob_write_after_a_kill_keeps_the_watch_for_a_running_engine() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            let now = rig.now;
            rig.sup.request_stop(now, &mut rig.relays).await;
            failed_lock(&mut rig).await;
            rig.run_until(rig.cfg().handoff_window_ms + TICK, |r| {
                r.state().is_driving_key()
            })
            .await;
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::EngineStillRunning)),
                1
            );
        });
    }

    #[test]
    fn failed_write_in_a_remote_run_is_not_taken_for_a_key_drive() {
        block_on(async {
            for engine_keeps_running in [false, true] {
                let mut rig = Rig::new();
                rig.drive_to_stage("RemoteRunning").await;
                rig.clear_alerts();
                failed_lock(&mut rig).await;
                // The engine coasts down for a moment after its supply is cut.
                rig.run_for(500).await;
                assert!(is_handing_off(rig.state(), KillReason::Fault));
                if !engine_keeps_running {
                    rig.eng.rpm = Some(0);
                }
                rig.run_for(rig.cfg().handoff_window_ms).await;
                assert_eq!(rig.state().is_driving_key(), engine_keeps_running);
                assert_eq!(
                    matches!(rig.state(), IgnitionState::FaultCooldown { .. }),
                    !engine_keeps_running
                );
            }
        });
    }

    #[test]
    fn failed_fob_write_raises_an_alert() {
        block_on(async {
            for stage in ["Parked", "RemoteRunning"] {
                let mut rig = Rig::new();
                if stage != "Parked" {
                    rig.drive_to_stage(stage).await;
                }
                failed_lock(&mut rig).await;
                rig.run_for(100).await;
                assert_eq!(
                    rig.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)),
                    1,
                    "{stage}"
                );
            }
        });
    }

    /// Sends a Lock at once and returns how long after `since_ms` its button went down.
    async fn next_press_after(rig: &mut Rig, since_ms: u64) -> u64 {
        let idx = rig.relays.history().len();
        assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
        rig.run_for(1_000).await;
        rig.presses_since(idx)[0].0 - since_ms
    }

    #[test]
    fn failed_write_counts_as_a_press_that_has_just_ended() {
        block_on(async {
            // The write may have reached the chip before its read-back failed.
            let mut rig = Rig::new();
            failed_lock(&mut rig).await;
            let failed_ms = rig.now;
            assert_eq!(
                next_press_after(&mut rig, failed_ms).await,
                rig.cfg().fob_gap_ms
            );
        });
    }

    #[test]
    fn failed_start_write_holds_off_the_fob() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("WakeWait").await;
            rig.run_for(rig.cfg().run_before_start_ms).await;
            rig.eng.rpm = Some(0);
            rig.relays.fail_next = true;
            rig.tick().await;
            assert!(is_handing_off(rig.state(), KillReason::Fault));
            let failed_ms = rig.now;
            assert_eq!(
                next_press_after(&mut rig, failed_ms).await,
                FOB_START_HOLDOFF_MS
            );
        });
    }

    /// The probe after this tick finds the expander reset.
    async fn expander_reset(rig: &mut Rig) {
        let now = rig.now;
        rig.sup.expander_was_reset(now, &mut rig.relays).await;
    }

    #[test]
    fn expander_reset_during_a_parked_press_drops_the_command_and_raises_an_alert() {
        block_on(async {
            let mut rig = Rig::new();
            assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
            rig.run_for(100).await;
            expander_reset(&mut rig).await;
            assert_eq!(rig.mask(), OutputMask::NONE);
            assert!(!rig.sup.fob_busy());
            rig.run_for(3_000).await;
            assert_eq!(rig.presses_since(0).len(), 1, "nothing is pressed again");
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)),
                1
            );
        });
    }

    #[test]
    fn expander_reset_in_a_session_ends_it_and_nothing_comes_back_on() {
        block_on(async {
            for stage in [
                "MasterCheck",
                "Bypass",
                "WakeWait",
                "Cranking",
                "PostCrank",
                "RemoteRunning",
            ] {
                let mut rig = Rig::new();
                rig.drive_to_stage(stage).await;
                expander_reset(&mut rig).await;
                let after = rig.relays.history().len();
                // The engine dies with its supply.
                rig.eng.rpm = Some(0);
                rig.run_for(10_000).await;
                assert_eq!(rig.relays.history().len(), after, "{stage}");
                assert_eq!(rig.mask(), OutputMask::NONE, "{stage}");
                assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
                assert_eq!(rig.sup.latched_fault(), None, "{stage}");
                assert_eq!(
                    rig.alert_count(AlertEvent::Fault(FaultCode::ExpanderBusFault)),
                    1,
                    "{stage}"
                );
            }
        });
    }

    #[test]
    fn expander_reset_with_every_output_off_changes_nothing() {
        block_on(async {
            // In the gap between two presses.
            let mut rig = Rig::new();
            assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
            rig.run_for(rig.cfg().fob_press_ms + 100).await;
            expander_reset(&mut rig).await;
            rig.run_for(2_000).await;
            assert_eq!(rig.presses_since(0).len(), 2);
            assert_eq!(rig.state(), IgnitionState::Parked);
        });
    }

    #[test]
    fn one_failed_probe_ends_neither_a_press_nor_a_run() {
        block_on(async {
            for stage in ["Parked", "RemoteRunning"] {
                let mut rig = Rig::new();
                if stage != "Parked" {
                    rig.drive_to_stage(stage).await;
                }
                assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
                let state = rig.state();
                rig.run_for(100).await;
                rig.inp.expander_ok = false;
                rig.tick().await;
                rig.inp.expander_ok = true;
                rig.run_for(2_000).await;
                assert_eq!(rig.presses_since(0).len(), 2, "{stage}");
                assert_eq!(rig.state(), state);
            }
        });
    }

    #[test]
    fn key_start_during_the_fault_cooldown_is_a_key_drive() {
        block_on(async {
            // A crank that fails, then the owner starts the car on the key.
            let mut rig = Rig::new();
            rig.drive_to_stage("Cranking").await;
            rig.run_until(20_000, |r| {
                matches!(r.state(), IgnitionState::FaultCooldown { .. })
            })
            .await;
            rig.run_for(1_000).await;
            assert!(matches!(rig.state(), IgnitionState::FaultCooldown { .. }));
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert!(rig.state().is_driving_key(), "{:?}", rig.state());
        });
    }

    // ---- Whether the engine is off --------------------------------------------------------

    async fn driving_on_the_key() -> Rig {
        let mut rig = Rig::new();
        rig.eng.rpm = Some(2_000);
        rig.eng.speed_kmh = Some(80);
        rig.inp.vbat_mv = 14_200;
        rig.tick().await;
        assert!(rig.state().is_driving_key());
        rig
    }

    #[test]
    fn engine_bus_lost_on_the_road_does_not_end_the_key_drive() {
        block_on(async {
            let mut rig = driving_on_the_key().await;
            rig.eng = DEAD_BUS;
            rig.run_for(60_000).await;
            assert!(rig.state().is_driving_key(), "{:?}", rig.state());
            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Refused(RefusalReason::AlreadyDriving)
            );
            // Parked: the battery stops charging.
            rig.inp.vbat_mv = 12_600;
            rig.run_for(VBAT_REST_CONFIRM_MS + rig.cfg().engine_off_confirm_ms + TICK)
                .await;
            assert_eq!(rig.state(), IgnitionState::Parked);
        });
    }

    #[test]
    fn lost_rpm_replies_do_not_end_the_key_drive_of_a_moving_car() {
        block_on(async {
            // A weak alternator: the voltage alone would say that the engine is off.
            let mut rig = driving_on_the_key().await;
            rig.inp.vbat_mv = 12_900;
            rig.eng.rpm = None;
            rig.run_for(10_000).await;
            assert!(rig.state().is_driving_key());
        });
    }

    #[test]
    fn key_off_ends_the_key_drive_while_the_battery_still_reads_high() {
        block_on(async {
            let mut rig = driving_on_the_key().await;
            rig.eng = EngineView {
                key_off: true,
                ..DEAD_BUS
            };
            rig.run_for(rig.cfg().engine_off_confirm_ms + TICK).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
        });
    }

    #[test]
    fn takeover_with_no_rpm_reply_is_a_key_drive_unless_the_engine_is_seen_off() {
        block_on(async {
            for key_off in [false, true] {
                let mut rig = Rig::new();
                rig.drive_to_stage("RemoteRunning").await;
                rig.inp.vbat_mv = 14_200;
                rig.eng = DEAD_BUS;
                rig.run_for(1_000).await;
                rig.inp.brake = true;
                // The cluster still talks for about 9 s after the key is off.
                rig.run_for(9_000).await;
                assert!(is_handing_off(rig.state(), KillReason::Takeover));
                rig.eng.key_off = key_off;
                rig.run_for(15_000).await;
                let aborted = AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort);
                assert_eq!(rig.alert_count(aborted), usize::from(key_off));
                assert_eq!(rig.state().is_driving_key(), !key_off, "{:?}", rig.state());
            }
        });
    }

    #[test]
    fn brake_before_the_engine_ran_is_no_key_drive_with_a_battery_charger_on() {
        block_on(async {
            for stage in [
                "SelfTest",
                "AwakeCheck",
                "MasterCheck",
                "Bypass",
                "WakeWait",
            ] {
                // The car sleeps: no frame, and the charger holds the voltage up.
                let mut rig = Rig::new();
                rig.eng = DEAD_BUS;
                rig.inp.vbat_mv = 13_600;
                rig.drive_to_stage(stage).await;
                rig.inp.brake = true;
                rig.run_for(rig.cfg().handoff_window_ms + 2 * TICK).await;
                assert_eq!(rig.state(), IgnitionState::Parked, "{stage}");
                let aborted = AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort);
                assert_eq!(rig.alert_count(aborted), 1, "{stage}");
            }
        });
    }

    // ---- The gear out of Park -------------------------------------------------------------

    #[test]
    fn a_gear_out_of_park_ends_every_session_state_like_a_key_takeover() {
        block_on(async {
            for stage in STAGES {
                // Park changes nothing, and neither does an unknown or stale gear (`None`),
                // which the other tests of the start sequence use.
                let mut rig = Rig::new();
                rig.eng.gear_is_park = Some(true);
                rig.drive_to_stage(stage).await;
                assert!(rig.state().is_session(), "{stage}: {:?}", rig.state());
                let written = rig.relays.history().len();
                rig.eng.gear_is_park = Some(false);
                rig.tick().await;
                assert!(
                    is_handing_off(rig.state(), KillReason::Takeover),
                    "{stage}: {:?}",
                    rig.state()
                );
                // The KILL is the only thing written.
                assert_eq!(
                    rig.relays.history()[written..],
                    [(rig.now, OutputMask::NONE)]
                );
                assert_eq!(rig.sup.latched_fault(), None, "{stage}");
            }
        });
    }

    #[test]
    fn start_is_not_switched_on_with_the_gear_out_of_park() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("WakeWait").await;
            // Every other condition for START holds from this tick on.
            rig.advance(rig.cfg().run_before_start_ms);
            rig.eng.rpm = Some(0);
            rig.eng.gear_is_park = Some(false);
            rig.run_for(20_000).await;
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::START)));
        });
    }

    #[test]
    fn a_car_driven_off_after_the_gear_kill_is_not_reported_as_stopped() {
        block_on(async {
            // The driver has the key on. The PCM answers with the RPM, or answers nothing; the
            // alternator then gives too little to tell that the engine runs.
            for rpm in [Some(900), None] {
                let mut rig = Rig::new();
                rig.drive_to_stage("RemoteRunning").await;
                rig.clear_alerts();
                rig.inp.vbat_mv = 12_900;
                rig.eng = EngineView {
                    rpm,
                    gear_is_park: Some(false),
                    ..DEAD_BUS
                };
                rig.run_for(TAKEOVER_WATCH_MAX_MS + 2 * TICK).await;
                assert!(rig.state().is_driving_key(), "{rpm:?}: {:?}", rig.state());
                let aborted = AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort);
                assert_eq!(rig.alert_count(aborted), 0, "{rpm:?}");
            }
        });
    }

    #[test]
    fn a_gear_kill_that_stops_the_engine_ends_parked_with_one_alert() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("RemoteRunning").await;
            rig.clear_alerts();
            rig.eng.gear_is_park = Some(false);
            rig.tick().await;
            rig.eng.rpm = Some(0);
            rig.run_for(rig.cfg().handoff_window_ms).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            let aborted = AlertEvent::Fault(FaultCode::UnauthorizedBrakeAbort);
            assert_eq!(rig.alert_count(aborted), 1);
        });
    }

    // ---- Whether the car stands still -----------------------------------------------------

    /// Whether a trunk command would be accepted now on a silent bus last listened to
    /// `listen_age_ms` ago (`None` = never).
    fn trunk_allowed_on_silent_bus(rig: &Rig, listen_age_ms: Option<u64>) -> bool {
        let engine = EngineView {
            last_listen_ms: listen_age_ms.map(|age| rig.now - age),
            ..DEAD_BUS
        };
        rig.sup.trunk_allowed(rig.now, &engine)
    }

    #[test]
    fn silent_bus_counts_as_quiet_only_if_the_receiver_listened() {
        block_on(async {
            let mut rig = Rig::new();
            rig.run_for(60_000).await;
            assert!(trunk_allowed_on_silent_bus(&rig, Some(0)));
            assert!(trunk_allowed_on_silent_bus(&rig, Some(LISTEN_MAX_AGE_MS)));
            assert!(!trunk_allowed_on_silent_bus(
                &rig,
                Some(LISTEN_MAX_AGE_MS + 1)
            ));
            assert!(!trunk_allowed_on_silent_bus(&rig, None));
        });
    }

    #[test]
    fn short_voltage_dip_is_not_a_resting_battery() {
        block_on(async {
            // The receiver is dead and the engine runs: only the voltage tells.
            let mut rig = Rig::new();
            rig.inp.vbat_mv = 14_000;
            rig.run_for(10_000).await;
            rig.inp.vbat_mv = 13_100;
            rig.tick().await;
            assert!(!trunk_allowed_on_silent_bus(&rig, Some(0)));
            rig.run_for(VBAT_REST_CONFIRM_MS - TICK).await;
            assert!(!trunk_allowed_on_silent_bus(&rig, Some(0)));
            rig.tick().await;
            assert!(trunk_allowed_on_silent_bus(&rig, Some(0)));
        });
    }

    #[test]
    fn broken_battery_sense_wire_is_not_a_resting_battery() {
        block_on(async {
            for (vbat_mv, allowed) in [(0, false), (8_999, false), (9_000, true), (31_000, false)] {
                let mut rig = Rig::new();
                rig.inp.vbat_mv = vbat_mv;
                rig.run_for(60_000).await;
                assert_eq!(
                    trunk_allowed_on_silent_bus(&rig, Some(0)),
                    allowed,
                    "{vbat_mv} mV"
                );
            }
        });
    }

    // ---- A remote run without RPM replies --------------------------------------------------

    #[test]
    fn gap_in_the_rpm_replies_after_minute_ten_does_not_end_the_run() {
        block_on(async {
            let mut rig = Rig::new();
            rig.begin(rig.cfg().max_run_s).await;
            rig.continue_to_running().await;
            rig.inp.vbat_mv = 14_200;
            rig.advance(rig.cfg().no_can_session_cap_ms);
            rig.tick().await;

            // Two lost replies, then the PCM answers again.
            rig.eng.rpm = None;
            rig.run_for(1_000).await;
            rig.eng.rpm = Some(900);
            rig.tick().await;
            assert!(matches!(rig.state(), IgnitionState::RemoteRunning { .. }));

            // Replies that stay away still end it.
            rig.eng.rpm = None;
            rig.run_for(rig.cfg().vbat_stall_confirm_ms).await;
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            assert_eq!(rig.alert_count(AlertEvent::RemoteStartExpired), 1);
        });
    }

    #[test]
    fn impossibly_high_battery_reading_does_not_hide_a_stall() {
        block_on(async {
            let mut rig = Rig::new();
            rig.begin(900).await;
            rig.continue_to_running().await;
            rig.inp.vbat_mv = 31_000;
            rig.eng.rpm = None;
            rig.run_for(rig.cfg().vbat_stall_confirm_ms + 2 * TICK)
                .await;
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::MidRunStall)),
                1
            );
        });
    }

    // ---- Brake sense plausibility ---------------------------------------------------------

    /// A stop from 40 km/h on the key without the brake, and the wait that judges it.
    async fn unbraked_stop(rig: &mut Rig) {
        rig.eng.rpm = Some(900);
        rig.eng.speed_kmh = Some(40);
        rig.run_for(2 * TICK).await;
        rig.eng.speed_kmh = Some(0);
        rig.run_for(rig.cfg().brake_after_stop_ms + 2 * TICK).await;
        assert!(rig.state().is_driving_key());
    }

    async fn brake_press(rig: &mut Rig, ms: u64) {
        rig.inp.brake = true;
        rig.run_for(ms).await;
        rig.inp.brake = false;
        rig.tick().await;
    }

    async fn end_key_drive(rig: &mut Rig) {
        rig.eng = standing();
        rig.run_for(rig.cfg().engine_off_confirm_ms + TICK).await;
        assert_eq!(rig.state(), IgnitionState::Parked);
    }

    #[test]
    fn wheels_spinning_in_the_snow_are_no_brake_fault_once_the_brake_was_pressed() {
        block_on(async {
            let mut rig = Rig::new();
            rig.eng.rpm = Some(900);
            rig.tick().await;
            // The brake pressed to leave Park, then the car is rocked free.
            brake_press(&mut rig, TICK).await;
            for _ in 0..4 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), None);
        });
    }

    #[test]
    fn any_brake_press_in_a_key_drive_clears_the_unbraked_stops() {
        block_on(async {
            for speed_at_press in [Some(0), None, Some(30)] {
                let mut rig = Rig::new();
                unbraked_stop(&mut rig).await;
                rig.run_for(60_000).await;
                rig.eng.speed_kmh = speed_at_press;
                brake_press(&mut rig, TICK).await;
                // The engine is switched off, and the next drive has one unbraked stop.
                end_key_drive(&mut rig).await;
                unbraked_stop(&mut rig).await;
                assert_eq!(rig.sup.latched_fault(), None, "{speed_at_press:?}");
                // A second one with no press at all is a broken wire.
                unbraked_stop(&mut rig).await;
                assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
            }
        });
    }

    #[test]
    fn brake_press_that_takes_over_a_remote_run_proves_the_brake_wire() {
        block_on(async {
            // Released during the watch after the KILL, or once the key drive has begun.
            for press_ms in [1_000, 2_900, 3_500] {
                let mut rig = Rig::new();
                rig.drive_to_stage("RemoteRunning").await;
                brake_press(&mut rig, press_ms).await;
                rig.run_for(rig.cfg().handoff_window_ms).await;
                for _ in 0..2 {
                    unbraked_stop(&mut rig).await;
                }
                assert_eq!(rig.sup.latched_fault(), None, "{press_ms}");
            }
        });
    }

    #[test]
    fn brake_press_before_a_key_drive_is_noticed_counts_for_that_drive_only() {
        block_on(async {
            let mut rig = Rig::new();
            rig.tick().await;
            brake_press(&mut rig, 500).await;
            rig.run_for(5_000).await;
            for _ in 0..2 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), None);

            // The wire breaks: the next drive finds it.
            end_key_drive(&mut rig).await;
            for _ in 0..2 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
        });
    }

    #[test]
    fn brake_that_reads_pressed_from_boot_proves_nothing() {
        block_on(async {
            let mut rig = Rig::new();
            brake_press(&mut rig, 20).await;
            for _ in 0..2 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
        });
    }

    #[test]
    fn stops_are_judged_only_once_the_brake_has_been_seen_released() {
        block_on(async {
            let mut rig = Rig::new();
            rig.inp.brake = true;
            for _ in 0..2 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), None);

            rig.inp.brake = false;
            for _ in 0..2 {
                unbraked_stop(&mut rig).await;
            }
            assert_eq!(rig.sup.latched_fault(), Some(FaultCode::BrakeSenseFault));
        });
    }

    // ---- The brake before the self-test has run -------------------------------------------

    #[test]
    fn brake_tap_while_the_self_test_waits_ends_the_start() {
        block_on(async {
            let mut rig = Rig::new();
            rig.sup.self_test_allowed = false;
            rig.begin(900).await;
            rig.run_for(1_000).await;
            assert_eq!(rig.state(), IgnitionState::SelfTest { done: false });
            assert_eq!(rig.relays.self_test_calls, 0);

            rig.inp.brake = true;
            rig.tick().await;
            rig.inp.brake = false;
            rig.sup.self_test_allowed = true;
            rig.run_for(10_000).await;
            assert_eq!(rig.state(), IgnitionState::Parked);
            assert_eq!(rig.relays.self_test_calls, 0);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::M)));
        });
    }

    #[test]
    fn self_test_runs_as_soon_as_it_is_allowed() {
        block_on(async {
            let mut rig = Rig::new();
            rig.sup.self_test_allowed = false;
            rig.begin(900).await;
            rig.run_for(1_000).await;
            rig.sup.self_test_allowed = true;
            rig.tick().await;
            assert_eq!(rig.relays.self_test_calls, 1);
            assert_eq!(rig.state(), IgnitionState::SelfTest { done: true });
        });
    }

    // ---- When flash may be written --------------------------------------------------------

    #[test]
    fn outputs_are_idle_in_the_fault_cooldown_unless_a_fob_press_runs() {
        block_on(async {
            let mut rig = Rig::new();
            assert!(!rig.sup.outputs_busy());
            rig.drive_to_stage("Cranking").await;
            assert!(rig.sup.outputs_busy());
            // The START wire never rises: the fault is latched, and must reach flash.
            rig.start_override = Some(false);
            rig.run_until(1_000, |r| r.sup.latched_fault().is_some())
                .await;
            assert!(rig.sup.outputs_busy(), "the watch after the KILL");
            rig.run_until(10_000, |r| {
                matches!(r.state(), IgnitionState::FaultCooldown { .. })
            })
            .await;
            assert!(!rig.sup.outputs_busy());

            assert_eq!(rig.fob(FobCommand::Lock).await, CommandOutcome::Confirmed);
            assert!(rig.sup.outputs_busy());
            rig.run_for(2_000).await;
            assert!(!rig.sup.outputs_busy());
        });
    }

    // ---- Between the listen and the crank -------------------------------------------------

    #[test]
    fn hs_frame_during_the_bypass_wait_abandons_the_start_without_fault() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("Bypass").await;
            rig.run_for(500).await;
            rig.eng.last_hs_rx_ms = Some(rig.now);
            rig.tick().await;
            assert!(is_handing_off(rig.state(), KillReason::Stop));
            assert_eq!(
                rig.alert_count(AlertEvent::Fault(FaultCode::StartAbandonedCarAwake)),
                1
            );
            assert_eq!(rig.sup.latched_fault(), None);
            assert!(!rig.relays.ever(|m| m.contains(OutputMask::RUN)));
        });
    }

    #[test]
    fn queued_fob_commands_do_not_hold_back_the_crank() {
        block_on(async {
            let mut rig = Rig::new();
            rig.drive_to_stage("WakeWait").await;
            // One Unlock (2 s with its gaps) under way and a full queue behind it when the
            // engine computer answers.
            for _ in 0..=FOB_QUEUE_LEN {
                assert_eq!(rig.fob(FobCommand::Unlock).await, CommandOutcome::Confirmed);
            }
            rig.eng.rpm = Some(0);
            rig.run_until(2_000 + TICK, |r| r.mask().contains(OutputMask::START))
                .await;

            // Every accepted command is still pressed in full, once START allows it.
            rig.eng.rpm = Some(900);
            rig.run_for(20_000).await;
            assert_eq!(rig.presses_since(0).len(), 2 * (FOB_QUEUE_LEN + 1));
            assert!(!rig.sup.fob_busy());
        });
    }
}
