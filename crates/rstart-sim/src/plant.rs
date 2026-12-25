//! Deterministic vehicle electrical and mechanical plant model.
//!
//! All physical parameters (battery voltage, cranking sag, RPM thresholds, thermal curves,
//! fuel tank capacity, PCM wake and crank behaviour, and CAN arbitration profile) are
//! configured via [`PlantConfig`].
//!
//! The wiring model (docs/build.md, "Leads"):
//! relay `M` is a master, so the car's `RUN`, `ACC` and `START` wires are only fed while `M`
//! and the matching branch relay are both on. There is no key-sense input; the module only
//! observes the car through `START_SENSE`, the brake input and the battery voltage, plus
//! Mode 01 replies from the PCM while it is powered. The four fob outputs press the buttons of
//! a spare key fob; the plant records every press and models what the car does with them.

use rstart_core::clock::uptime_ms;
use rstart_core::{
    CanBusId, CanFrame, CanProfileConfig, GearSignalConfig, NtcConfig, OutputMask, RawInputs,
    SelfTestFailure,
};
use rstart_proto::LockState;

use crate::trace;

/// How long the car waits for the second press of a two-press fob command (ms).
pub const FOB_COMBO_WINDOW_MS: u64 = 3_000;
/// Voltage at `BRAKE_SENSE` and `START_SENSE` with 12 V on the car's wire (mV).
const SENSE_PIN_HIGH_MV: u16 = 570;

/// A button of the spare fob the module presses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FobButton {
    /// Lock all doors (`LOCK` output).
    Lock,
    /// Unlock: the driver door first, every door on a second press (`UNLOCK` output).
    Unlock,
    /// Trunk release: two presses open it (`TRUNK` output).
    Trunk,
    /// Panic: toggles the alarm (`HORN` output).
    Panic,
}

impl FobButton {
    /// All four buttons with the output that presses each.
    pub const ALL: [(FobButton, OutputMask); 4] = [
        (FobButton::Lock, OutputMask::LOCK),
        (FobButton::Unlock, OutputMask::UNLOCK),
        (FobButton::Trunk, OutputMask::TRUNK),
        (FobButton::Panic, OutputMask::HORN),
    ];
}

/// One press of a fob button as the plant saw it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FobPressRecord {
    /// The button pressed.
    pub button: FobButton,
    /// Plant time (ms) when the output turned on.
    pub start_ms: u64,
    /// Plant time (ms) when the output turned off; `None` while the button is still held.
    pub end_ms: Option<u64>,
}

impl FobPressRecord {
    /// How long the button was held (ms), or `None` while it is still held.
    pub fn len_ms(&self) -> Option<u64> {
        self.end_ms.map(|e| e.saturating_sub(self.start_ms))
    }
}

/// Configuration parameters for [`SimulatedVehiclePlant`].
///
/// Encapsulates all initial conditions, electrical/mechanical constants, thermal rates,
/// fuel consumption parameters, and the [`CanProfileConfig`] used to encode simulated CAN frames.
#[derive(Clone, Debug)]
pub struct PlantConfig {
    /// Initial ambient temperature in °C (e.g. `20` normal, `-30` cold-weather test).
    pub ambient_temp_c: i16,
    /// Initial settled open-circuit battery voltage in mV.
    pub open_circuit_vbat_mv: u16,
    /// Initial raw fuel level byte (`0..=255`).
    pub initial_fuel_raw_u8: u8,
    /// Initial odometer reading in meters.
    pub initial_odometer_m: u64,
    /// Continuous cranking duration (ms) required for the engine to catch.
    pub crank_catch_ms: u64,
    /// Starter cranking RPM before the engine catches.
    pub crank_rpm: u16,
    /// Initial RPM immediately after the engine catches during cranking.
    pub catch_rpm: u16,
    /// Sustained idle RPM while stationary with ignition active.
    pub idle_rpm: u16,
    /// Minimum RPM considered running (alternator charging, coolant heating).
    pub running_rpm_threshold: u16,
    /// Regulated alternator charging voltage in mV when the engine is running.
    pub alternator_vbat_mv: u16,
    /// Ambient temperature threshold (°C) at or below which `cold_crank_sag_mv` applies.
    pub cold_crank_temp_c: i16,
    /// Battery voltage sag (mV) during cranking at or below `cold_crank_temp_c`.
    pub cold_crank_sag_mv: u16,
    /// Battery voltage sag (mV) during cranking above `cold_crank_temp_c`.
    pub warm_crank_sag_mv: u16,
    /// Engine thermostat target coolant temperature in °C.
    pub thermostat_target_c: f32,
    /// Coolant warm-up rate in °C per second while engine is running.
    pub coolant_warmup_c_per_s: f32,
    /// Coolant cool-down rate in °C per second toward ambient when engine is off.
    pub coolant_cooldown_c_per_s: f32,
    /// Fuel tank capacity in milliliters (e.g. `51_100.0` for `51.1 L`).
    pub tank_capacity_ml: f64,
    /// Fuel consumption rate while driving in milliliters per meter (e.g. `0.078` = `7.8 L/100 km`).
    pub fuel_consumption_ml_per_m: f64,
    /// Engine air mass flow at idle in hundredths of g/s (simulated MAF PID `0x10`).
    pub idle_maf_x100: u32,
    /// Time after the PCM is powered before it answers Mode 01 requests (ms).
    pub pcm_wake_ms: u64,
    /// `true` when the PCM keeps cranking by itself once the START request has been high for
    /// `pcm_latch_ms` (as on the real car); `false` when it only cranks while the wire is high.
    pub pcm_cranks_by_itself: bool,
    /// START request length after which the PCM carries on cranking by itself (ms).
    pub pcm_latch_ms: u64,
    /// The PCM's own crank limit (ms).
    pub pcm_crank_cap_ms: u64,
    /// How long the HS and MS buses keep sending frames after the last wake event (key-off,
    /// fob press, door) (ms).
    pub bus_awake_after_keyoff_ms: u64,
    /// CAN arbitration IDs, signal scaling, and UDS/OBD identifiers for frame encoding.
    pub can_profile: CanProfileConfig,
}

impl PlantConfig {
    /// Returns the default vehicle plant configuration.
    pub fn default_config() -> Self {
        let mut can_profile = CanProfileConfig::default_config();
        // Test gear signal: byte 0 low nibble, `0` = Park (the real frame is found on the car).
        can_profile.gear = Some(GearSignalConfig {
            can_id: 0x230,
            byte_idx: 0,
            mask: 0x0F,
            park_value: 0x00,
        });
        Self {
            ambient_temp_c: 20,
            open_circuit_vbat_mv: 12_600,
            initial_fuel_raw_u8: 180,
            initial_odometer_m: 142_500_000,
            crank_catch_ms: 700,
            crank_rpm: 220,
            catch_rpm: 950,
            idle_rpm: 850,
            running_rpm_threshold: 400,
            alternator_vbat_mv: 14_200,
            cold_crank_temp_c: -20,
            cold_crank_sag_mv: 2_400,
            warm_crank_sag_mv: 1_200,
            thermostat_target_c: 88.0,
            coolant_warmup_c_per_s: 0.35,
            coolant_cooldown_c_per_s: 0.02,
            tank_capacity_ml: f64::from(can_profile.tank_capacity_l_x10) * 100.0,
            fuel_consumption_ml_per_m: f64::from(can_profile.default_l_per_100km_x10) / 1000.0,
            idle_maf_x100: 280,
            pcm_wake_ms: 800,
            pcm_cranks_by_itself: true,
            pcm_latch_ms: 250,
            pcm_crank_cap_ms: 10_000,
            bus_awake_after_keyoff_ms: 20_000,
            can_profile,
        }
    }
}

impl Default for PlantConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Electrical & mechanical state of a simulated vehicle plant.
#[derive(Clone, Debug)]
pub struct SimulatedVehiclePlant {
    config: PlantConfig,

    // Driver inputs
    /// `true` when the driver has the key in RUN (ignition on, independent of the module).
    pub key_run: bool,
    /// `true` while the driver cranks on the key (the car's START wire is high).
    pub key_cranking: bool,
    /// `true` when the key is valid for the immobilizer (a key in RUN can start the engine).
    pub key_valid: bool,
    /// `true` when the brake pedal is depressed.
    pub brake_pressed: bool,
    /// Active door-ajar bitmask.
    pub doors_ajar_mask: u8,
    /// Current central locking state (change it with [`Self::fob_set_lock`] to wake the bus).
    pub lock_state: LockState,

    // Relay outputs currently applied by the controller
    /// Current relay output bitmask commanded by the controller.
    pub outputs: OutputMask,

    // Fault injection
    /// The `RUN` relay contact is welded: the RUN wire is fed whenever `M` is on.
    pub welded_run: bool,
    /// The `START` relay contact is welded: the START wire is fed whenever `M` is on.
    pub welded_start: bool,
    /// `START_SENSE` reads low even with the START wire high (open sense path).
    pub start_sense_dead: bool,
    /// The MCP23017 does not answer (I2C NACK or bus error): `probe` returns an error and
    /// the snapshot carries `expander_ok = false`, as the firmware fills it.
    pub expander_read_fail: bool,
    /// The PCM sends no unsolicited HS-CAN frames while the ignition is fed (M-23c is
    /// UNKNOWN on the real car); it only answers requests. MS-CAN frames are unchanged.
    pub hs_silent_unless_asked: bool,
    /// Diagnostic requests the module has put on HS-CAN (answered or not).
    pub hs_requests_seen: u32,
    /// The ignition is held on from somewhere other than the module or the key, so the engine
    /// keeps running after KILL.
    pub ignition_backfed: bool,
    /// The PCM never answers Mode 01 requests (CAN fault).
    pub pcm_no_reply: bool,
    /// The PCM answers every request except road speed (PID `0x0D`).
    pub pcm_no_speed_reply: bool,
    /// Result of the session-start fail-safe self-test.
    pub self_test_result: Result<(), SelfTestFailure>,
    /// Ambient temperature in °C (e.g. `20` normal, `-30` cold-weather test).
    pub ambient_temp_c: i16,
    /// Settled open-circuit battery voltage (mV).
    pub open_circuit_vbat_mv: u16,
    /// Additional cranking voltage sag (mV) for fault/cold tests.
    pub extra_crank_sag_mv: u16,
    /// Number of crank attempts that fail to catch before the engine fires (0 = catches on
    /// attempt 1).
    pub fail_crank_attempts: u8,
    /// Crank attempts begun so far.
    pub crank_attempts_seen: u8,
    /// Force engine stall when `true`.
    pub force_stall: bool,

    // Mechanical & electrical derived state
    /// Current engine speed in RPM.
    pub rpm: u16,
    /// Current vehicle road speed in km/h.
    pub speed_kmh: u16,
    /// Current terminal battery voltage in mV.
    pub vbat_mv: u16,
    /// Current raw fuel tank sender byte (`0..=255`).
    pub fuel_raw_u8: u8,
    /// Current engine coolant temperature in °C.
    pub coolant_c: f32,
    /// Cumulative odometer distance in meters.
    pub odometer_m: u64,
    fuel_burned_ml: f64,
    /// Odometer remainder in units of km/h * ms (`3600` of them make one metre).
    odo_residual: u64,
    /// `true` while the gear selector is in Park (`false` = any driving gear).
    pub gear_park: bool,
    /// Ground-truth fuel burned in millilitres, integrated from the simulated MAF flow.
    pub true_fuel_used_ml: f64,
    /// Cabin temperature in °C (NTC sensor model, temperature only).
    pub cabin_temp_c: f32,
    /// When `true` the cabin sensor gives no reading (open or shorted; reads as unknown).
    pub cabin_sensor_fail: bool,
    /// Continuous starter cranking duration in the current attempt (ms).
    pub cranking_ms: u64,
    /// `true` once the immobilizer (key or bypass) has authorized the current start.
    pub immobilizer_authorized_this_start: bool,
    /// `true` while the starter is turning.
    pub starter_solenoid_energized: bool,
    /// `true` if the bypass trigger was asserted when cranking began.
    pub bypass_was_active_at_crank: bool,
    /// `true` if the bypass trigger was de-asserted while the engine was running.
    pub bypass_dropped_after_start: bool,

    // Time and bus state
    /// The time (ms), for the car and for the module. [`Self::step`] advances it.
    pub time_ms: u64,
    /// Time stepped since the last tick of the module (ms).
    pub unfed_ms: u64,
    awake_until_ms: u64,
    powered_since_ms: Option<u64>,
    start_high_since_ms: Option<u64>,
    crank_latched: bool,

    // Fob buttons (LOCK, UNLOCK, TRUNK and HORN, which presses the fob's panic button)
    /// Every fob press the module has made, oldest first, with its start time and length.
    pub fob_presses: Vec<FobPressRecord>,
    /// The first rule the module broke on the fob outputs (two buttons on in one step, or a
    /// button on together with START). Set once; the module's output driver fails the run at
    /// once, and scenarios may read it.
    pub violation: Option<String>,
    /// `true` while the car's alarm is sounding (each panic press toggles it).
    pub alarm_sounding: bool,
    /// Number of panic presses the car acted on.
    pub alarm_toggles: u32,
    /// `true` once the driver door alone has been unlocked (first unlock press).
    pub driver_door_unlocked: bool,
    /// Number of times every door was unlocked by a second unlock press within the window.
    pub all_doors_unlock_count: u32,
    /// Number of times the car locked on a lock press.
    pub lock_count: u32,
    /// Number of times the trunk opened (two trunk presses within the window).
    pub trunk_popped_count: u32,
    /// Plant times (ms) at which the START output turned on, oldest first.
    pub start_rises_ms: Vec<u64>,
    /// Plant times (ms) at which the START output turned off, oldest first.
    pub start_drops_ms: Vec<u64>,
    last_unlock_press_ms: Option<u64>,
    last_trunk_press_ms: Option<u64>,
    /// Number of times the module has set the outputs.
    pub relay_write_count: u64,
    /// Number of KILLs (hardware resets) the module has issued.
    pub kill_count: u32,
    /// Number of fail-safe self-tests the module has run.
    pub self_tests_run: u32,
}

impl Default for SimulatedVehiclePlant {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatedVehiclePlant {
    /// Creates a new [`SimulatedVehiclePlant`] with default [`PlantConfig`].
    pub fn new() -> Self {
        Self::with_config(PlantConfig::default_config())
    }

    /// Creates a new [`SimulatedVehiclePlant`] with an explicit [`PlantConfig`].
    pub fn with_config(config: PlantConfig) -> Self {
        Self {
            key_run: false,
            key_cranking: false,
            key_valid: true,
            brake_pressed: false,
            doors_ajar_mask: 0,
            lock_state: LockState::Locked,
            outputs: OutputMask::NONE,
            welded_run: false,
            welded_start: false,
            start_sense_dead: false,
            expander_read_fail: false,
            hs_silent_unless_asked: false,
            hs_requests_seen: 0,
            ignition_backfed: false,
            pcm_no_reply: false,
            pcm_no_speed_reply: false,
            self_test_result: Ok(()),
            ambient_temp_c: config.ambient_temp_c,
            open_circuit_vbat_mv: config.open_circuit_vbat_mv,
            extra_crank_sag_mv: 0,
            fail_crank_attempts: 0,
            crank_attempts_seen: 0,
            force_stall: false,
            rpm: 0,
            speed_kmh: 0,
            vbat_mv: config.open_circuit_vbat_mv,
            fuel_raw_u8: config.initial_fuel_raw_u8,
            coolant_c: config.ambient_temp_c as f32,
            odometer_m: config.initial_odometer_m,
            fuel_burned_ml: 0.0,
            odo_residual: 0,
            gear_park: true,
            true_fuel_used_ml: 0.0,
            cabin_temp_c: config.ambient_temp_c as f32,
            cabin_sensor_fail: false,
            cranking_ms: 0,
            immobilizer_authorized_this_start: false,
            starter_solenoid_energized: false,
            bypass_was_active_at_crank: false,
            bypass_dropped_after_start: false,
            time_ms: 0,
            unfed_ms: 0,
            awake_until_ms: 0,
            powered_since_ms: None,
            start_high_since_ms: None,
            crank_latched: false,
            fob_presses: Vec::new(),
            violation: None,
            alarm_sounding: false,
            alarm_toggles: 0,
            driver_door_unlocked: false,
            all_doors_unlock_count: 0,
            lock_count: 0,
            trunk_popped_count: 0,
            start_rises_ms: Vec::new(),
            start_drops_ms: Vec::new(),
            last_unlock_press_ms: None,
            last_trunk_press_ms: None,
            relay_write_count: 0,
            kill_count: 0,
            self_tests_run: 0,
            config,
        }
    }

    /// Returns the active [`PlantConfig`].
    pub fn config(&self) -> &PlantConfig {
        &self.config
    }

    // ----- wiring ---------------------------------------------------------------------

    /// `true` while relay `M` is on (the `M 87` bus is fed).
    pub fn m_on(&self) -> bool {
        self.outputs.contains(OutputMask::M)
    }

    /// `true` while the car's RUN wire is fed by the module: `M` and `RUN` (or a welded RUN
    /// contact) are both on.
    pub fn run_fed_by_module(&self) -> bool {
        self.m_on() && (self.outputs.contains(OutputMask::RUN) || self.welded_run)
    }

    /// `true` while the car's START wire is high: fed by the module (`M` and `START`, or a
    /// welded START contact) or by the driver cranking on the key.
    pub fn start_wire_high(&self) -> bool {
        (self.m_on() && (self.outputs.contains(OutputMask::START) || self.welded_start))
            || self.key_cranking
    }

    /// `true` while the ignition is on from any source (module, key or a back-feed).
    pub fn pcm_powered(&self) -> bool {
        self.run_fed_by_module() || self.key_run || self.ignition_backfed
    }

    /// `true` once the PCM has been powered long enough to answer requests.
    pub fn pcm_awake(&self) -> bool {
        !self.pcm_no_reply
            && self
                .powered_since_ms
                .is_some_and(|t| self.time_ms.saturating_sub(t) >= self.config.pcm_wake_ms)
    }

    /// `true` while the HS and MS buses are sending frames (ignition on, or inside the awake
    /// window after the last wake event).
    pub fn bus_awake(&self) -> bool {
        self.pcm_powered() || self.time_ms < self.awake_until_ms
    }

    /// Wakes the buses for `ms` (a fob press, a door opening, the owner walking up).
    pub fn wake_bus_for(&mut self, ms: u64) {
        self.awake_until_ms = self.awake_until_ms.max(self.time_ms.saturating_add(ms));
    }

    /// Changes the central locking state as the fob would, which wakes the buses.
    pub fn fob_set_lock(&mut self, state: LockState) {
        self.lock_state = state;
        self.wake_bus_for(self.config.bus_awake_after_keyoff_ms);
    }

    /// Opens or closes doors as a person would, which wakes the buses.
    pub fn set_doors(&mut self, mask: u8) {
        self.doors_ajar_mask = mask;
        self.wake_bus_for(self.config.bus_awake_after_keyoff_ms);
    }

    /// `START_SENSE` as the module reads it.
    pub fn start_sense(&self) -> bool {
        self.start_wire_high() && !self.start_sense_dead
    }

    /// The module hard-resets the expander (KILL): every output drops.
    pub fn kill(&mut self) {
        self.kill_count += 1;
        self.apply_outputs(OutputMask::NONE);
    }

    /// Runs the fail-safe self-test: every output is off afterwards.
    pub fn run_self_test(&mut self) -> Result<(), SelfTestFailure> {
        self.self_tests_run += 1;
        self.apply_outputs(OutputMask::NONE);
        self.self_test_result
    }

    /// The first rule `mask` breaks on the fob outputs, if any.
    pub fn fob_violation(mask: OutputMask) -> Option<String> {
        let fob = mask & OutputMask::FOB;
        if fob.bits().count_ones() > 1 {
            return Some(format!(
                "two fob outputs on in one step ({:#06x})",
                mask.bits()
            ));
        }
        if fob != OutputMask::NONE && mask.contains(OutputMask::START) {
            return Some(format!(
                "a fob output on together with START ({:#06x})",
                mask.bits()
            ));
        }
        None
    }

    /// Applies new relay outputs from the controller.
    ///
    /// Records fob presses (rising and falling edges), applies what the car does with them,
    /// and notes the first violation of the fob rules in [`Self::violation`].
    pub fn apply_outputs(&mut self, mask: OutputMask) {
        let now_ms = self.time_ms;
        if self.violation.is_none() {
            self.violation =
                Self::fob_violation(mask).map(|v| format!("t={} ms: {v}", uptime_ms(now_ms)));
        }

        if self.outputs.contains(OutputMask::START) && !mask.contains(OutputMask::START) {
            self.start_drops_ms.push(now_ms);
        }
        if !self.outputs.contains(OutputMask::START) && mask.contains(OutputMask::START) {
            self.start_rises_ms.push(now_ms);
        }
        for (button, out) in FobButton::ALL {
            let was = self.outputs.contains(out);
            let is = mask.contains(out);
            if !was && is {
                self.fob_presses.push(FobPressRecord {
                    button,
                    start_ms: now_ms,
                    end_ms: None,
                });
                self.car_sees_press(button, now_ms);
            } else if was && !is {
                if let Some(rec) = self
                    .fob_presses
                    .iter_mut()
                    .rev()
                    .find(|r| r.button == button && r.end_ms.is_none())
                {
                    rec.end_ms = Some(now_ms);
                }
            }
        }

        // Track the bypass trigger dropping once the engine runs.
        if self.rpm > self.config.running_rpm_threshold
            && self.outputs.contains(OutputMask::BYPASS)
            && !mask.contains(OutputMask::BYPASS)
        {
            self.bypass_dropped_after_start = true;
        }

        self.outputs = mask;
        trace::outputs(now_ms, mask);
    }

    /// What the car does when a fob button goes down at `now_ms`. These are plant behaviours
    /// for scenario assertions; the firmware knows nothing of them.
    fn car_sees_press(&mut self, button: FobButton, now_ms: u64) {
        // Any fob press wakes the body modules.
        self.wake_bus_for(self.config.bus_awake_after_keyoff_ms);
        let within = |last: Option<u64>| {
            last.is_some_and(|t| now_ms.saturating_sub(t) <= FOB_COMBO_WINDOW_MS)
        };
        match button {
            FobButton::Lock => {
                self.lock_state = LockState::Locked;
                self.driver_door_unlocked = false;
                self.last_unlock_press_ms = None;
                self.lock_count += 1;
            }
            FobButton::Unlock => {
                if within(self.last_unlock_press_ms) {
                    self.lock_state = LockState::Unlocked;
                    self.driver_door_unlocked = true;
                    self.all_doors_unlock_count += 1;
                    self.last_unlock_press_ms = None;
                } else {
                    // The first press: the driver door only. The central locking state the
                    // CAN frame reports changes only when every door is unlocked.
                    self.driver_door_unlocked = true;
                    self.last_unlock_press_ms = Some(now_ms);
                }
            }
            FobButton::Trunk => {
                if within(self.last_trunk_press_ms) {
                    self.trunk_popped_count += 1;
                    self.last_trunk_press_ms = None;
                } else {
                    self.last_trunk_press_ms = Some(now_ms);
                }
            }
            FobButton::Panic => {
                self.alarm_sounding = !self.alarm_sounding;
                self.alarm_toggles += 1;
            }
        }
    }

    /// Fob presses of `button` so far.
    pub fn presses_of(&self, button: FobButton) -> usize {
        self.fob_presses
            .iter()
            .filter(|r| r.button == button)
            .count()
    }

    /// Advances plant physics (PCM power, cranking, engine RPM, battery voltage, coolant
    /// temperature, odometer, and fuel burn) by `dt_ms` milliseconds.
    pub fn step(&mut self, dt_ms: u64) {
        self.time_ms = self.time_ms.saturating_add(dt_ms);
        self.unfed_ms += dt_ms;

        let powered = self.pcm_powered();
        if powered {
            self.powered_since_ms.get_or_insert(self.time_ms);
            self.awake_until_ms = self.awake_until_ms.max(
                self.time_ms
                    .saturating_add(self.config.bus_awake_after_keyoff_ms),
            );
        } else {
            self.powered_since_ms = None;
        }

        let engine_running = self.rpm > self.config.running_rpm_threshold;
        let wire = self.start_wire_high();
        let bypass_ok =
            self.m_on() && self.outputs.contains(OutputMask::BYPASS) && self.run_fed_by_module();
        let immobilizer_ok = (self.key_run && self.key_valid) || bypass_ok;

        // Starter: the START wire must be high with the ignition on. With a PCM that carries
        // on by itself, a request held for `pcm_latch_ms` keeps the starter turning until the
        // engine catches or the PCM's own crank limit.
        let mut cranking = false;
        if engine_running || !powered {
            self.crank_latched = false;
            if !wire {
                self.start_high_since_ms = None;
            }
        } else {
            if wire {
                let since = *self.start_high_since_ms.get_or_insert(self.time_ms);
                if self.config.pcm_cranks_by_itself
                    && self.time_ms.saturating_sub(since) >= self.config.pcm_latch_ms
                {
                    self.crank_latched = true;
                }
            } else {
                self.start_high_since_ms = None;
            }
            if self.cranking_ms >= self.config.pcm_crank_cap_ms {
                self.crank_latched = false;
            }
            cranking =
                (wire && self.cranking_ms < self.config.pcm_crank_cap_ms) || self.crank_latched;
        }
        self.starter_solenoid_energized = cranking;

        if cranking {
            if self.cranking_ms == 0 {
                self.crank_attempts_seen = self.crank_attempts_seen.saturating_add(1);
                if self.outputs.contains(OutputMask::BYPASS) {
                    self.bypass_was_active_at_crank = true;
                }
            }
            self.cranking_ms = self.cranking_ms.saturating_add(dt_ms);
            if immobilizer_ok {
                self.immobilizer_authorized_this_start = true;
            }
            let should_catch = self.immobilizer_authorized_this_start
                && !self.force_stall
                && self.crank_attempts_seen > self.fail_crank_attempts
                && self.cranking_ms >= self.config.crank_catch_ms;
            if should_catch {
                self.rpm = self.config.catch_rpm;
                self.crank_latched = false;
            } else {
                self.rpm = self.config.crank_rpm;
            }
        } else {
            self.cranking_ms = 0;
            if self.force_stall || !powered {
                self.rpm = 0;
                self.immobilizer_authorized_this_start = false;
            } else if self.rpm >= self.config.running_rpm_threshold {
                // Sustain idle or driving RPM.
                self.rpm = if self.speed_kmh > 0 {
                    1500 + self.speed_kmh * 20
                } else {
                    self.config.idle_rpm
                };
            } else {
                self.rpm = 0;
            }
        }

        // Battery voltage model
        if self.rpm > self.config.running_rpm_threshold {
            self.vbat_mv = self.config.alternator_vbat_mv;
        } else if self.starter_solenoid_energized {
            let crank_sag = if self.ambient_temp_c <= self.config.cold_crank_temp_c {
                self.config.cold_crank_sag_mv
            } else {
                self.config.warm_crank_sag_mv
            };
            self.vbat_mv = self
                .open_circuit_vbat_mv
                .saturating_sub(crank_sag)
                .saturating_sub(self.extra_crank_sag_mv);
        } else {
            self.vbat_mv = self.open_circuit_vbat_mv;
        }

        // Coolant heating/cooling curve: rises toward thermostat target while running, cools toward ambient when off.
        let dt_s = dt_ms as f32 / 1_000.0;
        if self.rpm > self.config.running_rpm_threshold {
            self.coolant_c = (self.coolant_c + self.config.coolant_warmup_c_per_s * dt_s)
                .min(self.config.thermostat_target_c);
        } else {
            let ambient = self.ambient_temp_c as f32;
            if self.coolant_c > ambient {
                self.coolant_c =
                    (self.coolant_c - self.config.coolant_cooldown_c_per_s * dt_s).max(ambient);
            } else {
                self.coolant_c =
                    (self.coolant_c + self.config.coolant_cooldown_c_per_s * dt_s).min(ambient);
            }
        }

        // A moving car cannot be in Park.
        if self.speed_kmh > 0 {
            self.gear_park = false;
        }

        // Cabin model: heater pulls toward 22 °C while running, else drifts to ambient.
        {
            let running = self.rpm > self.config.running_rpm_threshold;
            let (t_target, t_rate) = if running {
                (22.0f32, 0.05f32)
            } else {
                (self.ambient_temp_c as f32, 0.005)
            };
            let step_t = t_rate * dt_s;
            self.cabin_temp_c += (t_target - self.cabin_temp_c).clamp(-step_t, step_t);
        }

        // Ground-truth fuel burn derived from the simulated MAF flow.
        if self.rpm > self.config.running_rpm_threshold {
            let maf_g_s = f64::from(self.maf_x100()) / 100.0;
            let profile = &self.config.can_profile;
            self.true_fuel_used_ml += maf_g_s * (dt_ms as f64 / 1_000.0)
                / (f64::from(profile.afr_x100) / 100.0)
                / f64::from(profile.fuel_density_g_per_l)
                * 1_000.0;
        }

        // Odometer accumulation & fuel consumption while driving.
        if self.speed_kmh > 0 {
            let total = self.odo_residual + u64::from(self.speed_kmh) * dt_ms;
            let dist_m = total / 3_600;
            self.odo_residual = total % 3_600;
            self.odometer_m = self.odometer_m.saturating_add(dist_m);
            self.fuel_burned_ml += (dist_m as f64) * self.config.fuel_consumption_ml_per_m;
            let ml_per_step = self.config.tank_capacity_ml / 255.0;
            if ml_per_step > 0.0 && self.fuel_burned_ml >= ml_per_step {
                let steps = (self.fuel_burned_ml / ml_per_step) as u8;
                self.fuel_burned_ml -= f64::from(steps) * ml_per_step;
                self.fuel_raw_u8 = self.fuel_raw_u8.saturating_sub(steps);
            }
        }
    }

    /// Returns the current integer odometer reading in km.
    pub fn odometer_km(&self) -> u32 {
        (self.odometer_m / 1_000) as u32
    }

    /// Adds `pct` percent of tank capacity to the fuel sender (refuel action).
    pub fn refuel(&mut self, pct: u8) {
        let add = (u32::from(pct) * 255 + 50) / 100;
        self.fuel_raw_u8 = (u32::from(self.fuel_raw_u8) + add).min(255) as u8;
    }

    /// Returns the simulated mass air flow in hundredths of g/s: `0` with the engine off,
    /// otherwise the idle flow plus the flow implied by `fuel_consumption_ml_per_m` at the
    /// current road speed (`ml/s * density * AFR`).
    pub fn maf_x100(&self) -> u32 {
        if self.rpm <= self.config.running_rpm_threshold {
            return 0;
        }
        let profile = &self.config.can_profile;
        let m_per_s = f64::from(self.speed_kmh) / 3.6;
        let fuel_ml_s = m_per_s * self.config.fuel_consumption_ml_per_m;
        let fuel_g_s = fuel_ml_s * f64::from(profile.fuel_density_g_per_l) / 1_000.0;
        let air_g_s = fuel_g_s * f64::from(profile.afr_x100) / 100.0;
        self.config.idle_maf_x100 + (air_g_s * 100.0).round() as u32
    }

    /// The voltage of the cabin sensor while it has power, by the beta model of its thermistor.
    /// None is left of it when the sensor has failed.
    pub fn cabin_sensor_mv(&self) -> u16 {
        if self.cabin_sensor_fail {
            return 0;
        }
        let ntc = NtcConfig::default_config();
        let kelvin = |c: f64| c + 273.15;
        let t0 = kelvin(f64::from(ntc.ntc_t_c_x10) / 10.0);
        let t = kelvin(f64::from(self.cabin_temp_c));
        let ntc_ohm =
            f64::from(ntc.ntc_r_ohm) * (f64::from(ntc.ntc_b) * (1.0 / t - 1.0 / t0)).exp();
        let bottom_ohm = f64::from(ntc.bottom_r_ohm);
        (f64::from(ntc.supply_mv) * bottom_ohm / (ntc_ohm + bottom_ohm)).round() as u16
    }

    /// The voltages at the module's sense inputs. The battery's comes without a divider.
    pub fn read_raw(&self) -> RawInputs {
        let pin_mv = |wire_high| if wire_high { SENSE_PIN_HIGH_MV } else { 0 };
        RawInputs {
            start_mv: pin_mv(self.start_sense()),
            brake_mv: pin_mv(self.brake_pressed),
            vbat_mv: self.vbat_mv,
        }
    }

    /// Generates the passive HS-CAN (key-on, odometer, gear) and MS-CAN (doors, locks) frames using
    /// the arbitration IDs configured in `self.config.can_profile`. Empty while the buses
    /// are asleep. RPM and speed are not passive: they are PCM replies (see
    /// [`Self::respond_to_request`]).
    pub fn can_frames(&self) -> Vec<(CanBusId, CanFrame)> {
        if !self.bus_awake() {
            return Vec::new();
        }
        let profile = &self.config.can_profile;

        // HS-CAN passive odometer frame (24-bit big-endian km in bytes 0..3), only for a
        // profile that has one. The real car has none; its cluster answers a request.
        let odo = self.odometer_km();
        let hs_odo = profile.hs_id_odometer.map(|id| CanFrame {
            id,
            dlc: 8,
            data: [
                ((odo >> 16) & 0xFF) as u8,
                ((odo >> 8) & 0xFF) as u8,
                (odo & 0xFF) as u8,
                0,
                0,
                0,
                0,
                0,
            ],
        });

        // MS-CAN door ajar status frame
        let mut doors_data = [0u8; 8];
        if profile.doors_byte_idx < doors_data.len() {
            for (i, bit) in profile.door_bits.iter().enumerate() {
                if self.doors_ajar_mask & (1 << i) != 0 {
                    doors_data[profile.doors_byte_idx] |= bit;
                }
            }
        }
        let ms_doors = CanFrame {
            id: profile.ms_id_doors.unwrap_or(0x3B1),
            dlc: 8,
            data: doors_data,
        };

        // MS-CAN central locking status frame
        let mut locks_data = [0u8; 8];
        if profile.locks_byte_idx < locks_data.len() {
            locks_data[profile.locks_byte_idx] = match self.lock_state {
                LockState::Locked => profile.locks_locked_val,
                LockState::Unlocked => profile.locks_unlocked_val,
                LockState::Unknown => self.lock_state.to_u8(),
            };
        }
        let ms_locks = CanFrame {
            id: profile.ms_id_locks.unwrap_or(0x385),
            dlc: 8,
            data: locks_data,
        };

        let mut frames = vec![(CanBusId::Ms, ms_doors)];
        if let Some(f) = hs_odo {
            frames.push((CanBusId::Hs, f));
        }
        // The PCM's key-on frame: sent only while the PCM is powered (key on, or `RUN`).
        if self.pcm_powered() {
            frames.push((
                CanBusId::Hs,
                CanFrame {
                    id: profile.hs_id_key_on,
                    dlc: 8,
                    data: [0; 8],
                },
            ));
        }
        if self.hs_silent_unless_asked {
            frames.retain(|(bus, _)| *bus != CanBusId::Hs);
        }
        // The real frame always reads locked or unlocked, so an unknown state sends none.
        if self.lock_state != LockState::Unknown {
            frames.push((CanBusId::Ms, ms_locks));
        }

        // HS-CAN gear selector frame (only when a gear signal is configured).
        if let Some(g) = profile.gear.filter(|_| !self.hs_silent_unless_asked) {
            let mut data = [0u8; 8];
            if usize::from(g.byte_idx) < data.len() {
                // Park = `park_value`; any other gear = a non-matching value within the mask.
                data[usize::from(g.byte_idx)] = if self.gear_park {
                    g.park_value
                } else {
                    (g.park_value ^ g.mask) & g.mask
                };
            }
            frames.push((
                CanBusId::Hs,
                CanFrame {
                    id: g.can_id,
                    dlc: 8,
                    data,
                },
            ));
        }
        frames
    }

    fn pcm_reply(&self, data: [u8; 8]) -> (CanBusId, CanFrame) {
        (
            CanBusId::Hs,
            CanFrame {
                id: self.config.can_profile.hs_id_uds_resp.unwrap_or(0x7E8),
                dlc: 8,
                data,
            },
        )
    }

    /// The simulated PCM's answer to a diagnostic request frame sent on HS-CAN, or `None`.
    ///
    /// The PCM answers only while it is powered long enough ([`Self::pcm_awake`]) and is
    /// silent otherwise. Handles Mode 01 PID `0x0C` (RPM, `[0x04, 0x41, 0x0C, A, B]`, rpm =
    /// `(256A+B)/4`), PID `0x0D` (speed, `[0x03, 0x41, 0x0D, A]`), the fuel, coolant and MAF
    /// PIDs, and the UDS `0x22` fuel DID.
    pub fn respond_to_request(&self, id: u16, data: [u8; 8]) -> Option<(CanBusId, CanFrame)> {
        let profile = &self.config.can_profile;
        if profile.hs_id_ipc_req == Some(id) {
            return self.ipc_odometer_response(data);
        }
        if profile.hs_id_uds_req != Some(id) || !self.pcm_awake() {
            return None;
        }
        let did = profile.uds_fuel_did.to_be_bytes();
        if data[1] == 0x22 && data[2] == did[0] && data[3] == did[1] {
            return Some(self.uds_fuel_response());
        }
        if data[1] != 0x01 {
            return None;
        }
        let pid = data[2];
        if pid == profile.obd_rpm_pid {
            let [a, b] = (self.rpm.saturating_mul(4)).to_be_bytes();
            Some(self.pcm_reply([0x04, 0x41, pid, a, b, 0, 0, 0]))
        } else if pid == profile.obd_speed_pid {
            if self.pcm_no_speed_reply {
                return None;
            }
            Some(self.pcm_reply([0x03, 0x41, pid, self.speed_kmh.min(255) as u8, 0, 0, 0, 0]))
        } else if pid == profile.obd_fuel_pid {
            Some(self.pcm_reply([0x03, 0x41, pid, self.fuel_raw_u8, 0, 0, 0, 0]))
        } else if pid == profile.obd_coolant_pid {
            Some(self.uds_coolant_response())
        } else if pid == profile.obd_maf_pid {
            Some(self.uds_maf_response())
        } else {
            None
        }
    }

    /// The instrument cluster's reply to a UDS `0x22` odometer request: 24-bit big-endian,
    /// in 0.1 km or km per `uds_odometer_tenths`. Silent while the bus sleeps.
    fn ipc_odometer_response(&self, data: [u8; 8]) -> Option<(CanBusId, CanFrame)> {
        let profile = &self.config.can_profile;
        let did = profile.uds_odometer_did.to_be_bytes();
        if !self.bus_awake() || data[1] != 0x22 || data[2..4] != did {
            return None;
        }
        let odo = if profile.uds_odometer_tenths {
            (self.odometer_m / 100) as u32
        } else {
            self.odometer_km()
        };
        let [_, a, b, c] = odo.to_be_bytes();
        Some((
            CanBusId::Hs,
            CanFrame {
                id: profile.hs_id_ipc_resp.unwrap_or(0x728),
                dlc: 8,
                data: [0x06, 0x62, did[0], did[1], a, b, c, 0],
            },
        ))
    }

    /// Generates a UDS response frame for the configured fuel level DID.
    pub fn uds_fuel_response(&self) -> (CanBusId, CanFrame) {
        let did = self.config.can_profile.uds_fuel_did.to_be_bytes();
        self.pcm_reply([0x04, 0x62, did[0], did[1], self.fuel_raw_u8, 0, 0, 0])
    }

    /// Generates an OBD-II Mode `01` PID `0x10` (MAF) response: `(256A+B)/100` g/s.
    pub fn uds_maf_response(&self) -> (CanBusId, CanFrame) {
        let raw = self.maf_x100().min(u32::from(u16::MAX)) as u16;
        let [a, b] = raw.to_be_bytes();
        self.pcm_reply([
            0x04,
            0x41,
            self.config.can_profile.obd_maf_pid,
            a,
            b,
            0,
            0,
            0,
        ])
    }

    /// Generates an OBD-II Mode `01` coolant temperature response frame for the configured PID.
    pub fn uds_coolant_response(&self) -> (CanBusId, CanFrame) {
        let encoded = (self.coolant_c.round() as i16 + 40).clamp(0, 255) as u8;
        self.pcm_reply([
            0x03,
            0x41,
            self.config.can_profile.obd_coolant_pid,
            encoded,
            0,
            0,
            0,
            0,
        ])
    }
}

#[cfg(test)]
mod tests {
    use rstart_core::clock::BOOT_BASE_MS;

    use super::*;

    #[test]
    fn branch_relays_do_nothing_without_the_master() {
        let mut plant = SimulatedVehiclePlant::new();
        // Raw plant write (the HAL would refuse this mask): RUN without M feeds nothing.
        plant.apply_outputs(OutputMask::RUN | OutputMask::START);
        plant.step(1_000);
        assert!(!plant.pcm_powered());
        assert!(!plant.start_wire_high());
        assert_eq!(plant.rpm, 0);
    }

    #[test]
    fn welded_start_only_feeds_the_car_while_the_master_is_on() {
        let mut plant = SimulatedVehiclePlant::new();
        plant.welded_start = true;
        plant.step(1_000);
        assert!(
            !plant.start_sense(),
            "M off: the welded contact is isolated"
        );
        plant.apply_outputs(OutputMask::M);
        assert!(
            plant.start_sense(),
            "M on: START wire is high with START off"
        );
        assert_eq!(plant.rpm, 0, "no RUN, so the PCM is off and nothing cranks");
    }

    #[test]
    fn pcm_is_silent_until_powered_and_awake() {
        let mut plant = SimulatedVehiclePlant::new();
        let req = [0x02, 0x01, 0x0C, 0, 0, 0, 0, 0];
        assert!(plant.respond_to_request(0x7E0, req).is_none());
        plant.apply_outputs(OutputMask::M | OutputMask::RUN);
        plant.step(100);
        assert!(
            plant.respond_to_request(0x7E0, req).is_none(),
            "still waking"
        );
        plant.step(800);
        let (_, f) = plant.respond_to_request(0x7E0, req).expect("PCM answers");
        assert_eq!(&f.data[..5], &[0x04, 0x41, 0x0C, 0, 0]);
        plant.apply_outputs(OutputMask::NONE);
        plant.step(10);
        assert!(plant.respond_to_request(0x7E0, req).is_none());
    }

    fn press(plant: &mut SimulatedVehiclePlant, out: OutputMask, from_ms: u64) {
        plant.time_ms = from_ms;
        plant.apply_outputs(out);
        plant.time_ms += 500;
        plant.apply_outputs(OutputMask::NONE);
    }

    #[test]
    fn fob_presses_are_recorded_with_start_and_length() {
        let mut plant = SimulatedVehiclePlant::new();
        press(&mut plant, OutputMask::LOCK, 1_000);
        press(&mut plant, OutputMask::HORN, 2_000);
        assert_eq!(plant.fob_presses.len(), 2);
        assert_eq!(plant.fob_presses[0].button, FobButton::Lock);
        assert_eq!(plant.fob_presses[0].start_ms, 1_000);
        assert_eq!(plant.fob_presses[0].len_ms(), Some(500));
        assert_eq!(plant.fob_presses[1].button, FobButton::Panic);
        assert!(plant.violation.is_none());
        plant.time_ms = 3_000;
        plant.apply_outputs(OutputMask::TRUNK);
        assert_eq!(plant.fob_presses[2].len_ms(), None, "still held");
        plant.time_ms += 200;
        plant.kill();
        assert_eq!(
            plant.fob_presses[2].len_ms(),
            Some(200),
            "KILL ends the press"
        );
    }

    #[test]
    fn car_behaviour_unlock_trunk_lock_and_alarm() {
        let mut plant = SimulatedVehiclePlant::new();
        press(&mut plant, OutputMask::UNLOCK, 0);
        assert!(plant.driver_door_unlocked);
        assert_eq!(
            plant.lock_state,
            LockState::Locked,
            "one press: driver door only"
        );
        press(&mut plant, OutputMask::UNLOCK, 1_000);
        assert_eq!(
            plant.lock_state,
            LockState::Unlocked,
            "second press within 3 s"
        );
        press(&mut plant, OutputMask::LOCK, 2_000);
        assert_eq!(plant.lock_state, LockState::Locked);
        // Two unlock presses 4 s apart are two first presses.
        press(&mut plant, OutputMask::UNLOCK, 10_000);
        press(&mut plant, OutputMask::UNLOCK, 14_000);
        assert_eq!(plant.lock_state, LockState::Locked);
        // Trunk: one press does nothing, two within 3 s open it.
        press(&mut plant, OutputMask::TRUNK, 20_000);
        assert_eq!(plant.trunk_popped_count, 0);
        press(&mut plant, OutputMask::TRUNK, 21_000);
        assert_eq!(plant.trunk_popped_count, 1);
        // Panic toggles the alarm.
        press(&mut plant, OutputMask::HORN, 30_000);
        assert!(plant.alarm_sounding);
        press(&mut plant, OutputMask::HORN, 31_000);
        assert!(!plant.alarm_sounding);
    }

    #[test]
    fn two_fob_outputs_or_a_fob_with_start_is_a_violation() {
        let mut plant = SimulatedVehiclePlant::new();
        plant.time_ms = BOOT_BASE_MS + 100;
        plant.apply_outputs(OutputMask::LOCK | OutputMask::UNLOCK);
        assert!(plant
            .violation
            .as_deref()
            .is_some_and(|v| v.starts_with("t=100 ms: two fob outputs")));
        let mut plant = SimulatedVehiclePlant::new();
        plant.apply_outputs(OutputMask::M | OutputMask::RUN | OutputMask::START | OutputMask::HORN);
        assert!(plant
            .violation
            .as_deref()
            .is_some_and(|v| v.contains("START")));
    }

    #[test]
    fn bus_sleeps_after_the_awake_window() {
        let mut plant = SimulatedVehiclePlant::new();
        assert!(plant.can_frames().is_empty());
        plant.key_run = true;
        plant.step(100);
        assert!(!plant.can_frames().is_empty());
        plant.key_run = false;
        plant.step(19_000);
        assert!(plant.bus_awake());
        plant.step(2_000);
        assert!(!plant.bus_awake());
    }
}
