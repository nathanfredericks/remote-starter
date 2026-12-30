//! Vehicle, CAN profile, ignition timing, power/GPS, and network/OTA configuration types.
//!
//! All vehicle-specific parameters (CAN frame IDs, scaling factors, fuel tank capacity,
//! relay timings, bypass hold behavior, and battery thresholds) are encapsulated in plain
//! `Copy` configuration structs with `const fn default_config()` and `Default` implementations.

/// How the START request is made.
///
/// Unproven: whether the starter keeps cranking after a 500 ms request; the first crank test
/// settles it (docs/checks.md).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StartMode {
    /// One short request (`start_pulse_ms`); the PCM carries on cranking by itself.
    Pulse,
    /// Hold the request until the engine runs or `crank_cap_ms` passes.
    HoldUntilRunning,
}

/// Hard upper limit on `crank_cap_ms`: the PCM itself cranks for at most 10 s.
pub const CRANK_CAP_LIMIT_MS: u64 = 10_000;

/// Whether a battery reading (mV) can be true, a charger included. Any other means that the
/// sense wire or its divider is broken.
pub fn vbat_plausible(vbat_mv: u16) -> bool {
    (9_000..=16_500).contains(&vbat_mv)
}

/// Configuration for [`crate::ignition::IgnitionSupervisor`] and
/// [`crate::ble_window::BleWindowController`].
///
/// Fields marked **Unproven** are placeholders until measured (docs/checks.md, "Values still
/// unproven"). They are configuration, not code structure.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct IgnitionConfig {
    /// Minimum accepted remote-run duration (and minimum extension) in seconds.
    pub min_run_s: u16,
    /// Maximum total remote-run time, counted from the moment the engine is confirmed
    /// running, in seconds. Also the maximum accepted `Start` duration and extension.
    pub max_run_s: u16,

    /// START request rule. Unproven: the first crank test (docs/checks.md).
    pub start_mode: StartMode,
    /// Length of the START request in [`StartMode::Pulse`] (ms).
    pub start_pulse_ms: u64,
    /// Crank cap: time from START-on after which an attempt without a running engine is
    /// abandoned by KILL (ms). Clamped to [`CRANK_CAP_LIMIT_MS`]. Unproven: 1.5 times the
    /// longest cold crank (docs/checks.md).
    pub crank_cap_ms: u64,
    /// Lockout after a failed start or a fault (ms). A start command makes one crank
    /// attempt; a failed attempt ends the session with this cooldown.
    pub fault_cooldown_ms: u64,

    /// Passive HS-CAN listen time for the car-awake check and the master-relay listen (ms).
    pub listen_ms: u64,
    /// Time after `M` turns on before the master check counts `M` as settled (ms).
    pub m_settle_ms: u64,
    /// Time from the bypass trigger to `RUN` (ms).
    pub bypass_lead_ms: u64,
    /// Time the bypass trigger is held after the engine is confirmed running (ms).
    pub bypass_release_ms: u64,
    /// Longest wait after `RUN` for the first PID `0x0C` reply (ms). On the 2009 sedan this
    /// was designed for, the PCM's first frames come under 6.2 s after the key goes to RUN
    /// (measured with hand reaction time included), so 10 s leaves margin. It is only a limit:
    /// a faster reply goes on at once.
    pub pcm_wake_ms: u64,
    /// Shortest time `RUN` is on before a START request (ms).
    pub run_before_start_ms: u64,
    /// Start of the window in which `START_SENSE` must read high after START-on (ms).
    pub start_sense_min_ms: u64,
    /// End of that window (ms). No high reading by then is a "START sense fault".
    pub start_sense_max_ms: u64,
    /// Time allowed for `START_SENSE` to fall after the START output turns off (ms).
    pub start_release_ms: u64,
    /// Delay before `ACC` is added after the engine is confirmed running (ms).
    pub postcrank_acc_ms: u64,

    /// Time after a KILL in which the engine is watched: still running means the driver
    /// has taken over on the key (or, after a stop, "engine still running") (ms).
    pub handoff_window_ms: u64,
    /// Continuous time the engine must be seen off before a key drive is over (ms).
    pub engine_off_confirm_ms: u64,
    /// Session cap, counted from the engine start, when HS-CAN gives no RPM reply (ms).
    pub no_can_session_cap_ms: u64,
    /// Continuous low-RPM duration before mid-run stall abort (ms).
    pub stall_confirm_ms: u64,
    /// Minimum RPM indicating the engine is running.
    pub running_rpm_threshold: u16,
    /// RPM below which the engine is considered stalling during `RemoteRunning`.
    pub stall_rpm_threshold: u16,
    /// While `M` is on in the master check, how long expander probes may keep failing
    /// before the start is abandoned by KILL (ms). Nothing is latched.
    pub expander_fail_abort_ms: u64,
    /// Battery voltage at or above which the engine is taken to be running when there is
    /// no RPM reply (mV): the second engine-running sign.
    /// Unproven: battery voltage with the engine off and running (docs/checks.md).
    pub vbat_running_mv: u16,
    /// Time the battery voltage must stay at or above `vbat_running_mv` (ms).
    pub vbat_running_confirm_ms: u64,
    /// With no RPM reply during a remote run, time the battery voltage must stay below
    /// `vbat_running_mv` before the engine counts as stalled, and the shortest time without
    /// a reply that `no_can_session_cap_ms` acts on (ms).
    pub vbat_stall_confirm_ms: u64,
    /// Lowest speed (km/h) a key drive segment must reach before a stop with no brake press
    /// counts against the brake sense path.
    pub brake_plausibility_min_kmh: u16,
    /// After a segment stops, a brake press within this time (ms) still counts for it
    /// (coasting to a stop, then braking).
    pub brake_after_stop_ms: u64,

    /// Default low-fuel start interlock and live cutoff threshold (`0.5%` units; `20` = `10.0%`).
    pub low_fuel_threshold_x2: u8,
    /// Length of one fob button press (ms).
    pub fob_press_ms: u64,
    /// Release time after every fob press before any fob output may turn on again (ms).
    pub fob_gap_ms: u64,
    /// Presses of the fob's LOCK button per lock command.
    pub lock_presses: u8,
    /// Presses of the fob's UNLOCK button per unlock command (the second press unlocks
    /// every door).
    pub unlock_presses: u8,
    /// Presses of the fob's TRUNK button per trunk command. The owner's manual says twice within
    /// three seconds, but on the 2009 sedan this was designed for one press opens it.
    pub trunk_presses: u8,
    /// Presses of the fob's PANIC button per panic command.
    pub panic_presses: u8,
    /// Duration of the armed BLE OTA window (ms).
    pub ble_ota_window_ms: u64,
}

impl IgnitionConfig {
    /// Returns the default ignition and door-control configuration.
    pub const fn default_config() -> Self {
        Self {
            min_run_s: 60,
            max_run_s: 1_800,
            start_mode: StartMode::Pulse,
            start_pulse_ms: 500,
            crank_cap_ms: 5_000,
            fault_cooldown_ms: 60_000,
            listen_ms: 3_000,
            m_settle_ms: 100,
            bypass_lead_ms: 2_000,
            bypass_release_ms: 3_000,
            pcm_wake_ms: 10_000,
            run_before_start_ms: 500,
            start_sense_min_ms: 50,
            start_sense_max_ms: 150,
            start_release_ms: 100,
            postcrank_acc_ms: 2_000,
            handoff_window_ms: 3_000,
            engine_off_confirm_ms: 3_000,
            no_can_session_cap_ms: 600_000,
            stall_confirm_ms: 1_000,
            running_rpm_threshold: 400,
            stall_rpm_threshold: 300,
            expander_fail_abort_ms: 500,
            vbat_running_mv: 13_200,
            vbat_running_confirm_ms: 2_000,
            vbat_stall_confirm_ms: 10_000,
            brake_plausibility_min_kmh: 20,
            brake_after_stop_ms: 5_000,
            low_fuel_threshold_x2: 20,
            fob_press_ms: 500,
            fob_gap_ms: 500,
            lock_presses: 1,
            unlock_presses: 2,
            trunk_presses: 1,
            panic_presses: 1,
            ble_ota_window_ms: 300_000,
        }
    }

    /// The crank cap with the hard 10 s limit applied.
    pub const fn crank_cap(&self) -> u64 {
        if self.crank_cap_ms > CRANK_CAP_LIMIT_MS {
            CRANK_CAP_LIMIT_MS
        } else {
            self.crank_cap_ms
        }
    }
}

impl Default for IgnitionConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Location of the gear-selector (PRND) signal in a CAN frame.
///
/// Measured on a 2009 Focus SE: HS-CAN `0x230` byte 0 is `DD` in Park, `A1` in
/// Reverse, `EE` in Neutral, `15` in Drive and `12` in Low.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GearSignalConfig {
    /// CAN arbitration ID of the frame carrying the gear position.
    pub can_id: u16,
    /// Payload byte index holding the gear position.
    pub byte_idx: u8,
    /// Bitmask applied to the payload byte before comparing with `park_value`.
    pub mask: u8,
    /// Masked value that means the selector is in Park.
    pub park_value: u8,
}

/// Configuration for [`crate::can::VehicleCanState`] defining vehicle CAN IDs,
/// signal scaling, UDS/OBD identifiers, fuel tank capacity, and polling intervals.
///
/// The frame IDs, byte positions and tank size are measured on a 2009 Focus SE; the rest is marked
/// Unproven. The HS and MS bit rates and the MCP2515 crystal are board settings in the firmware
/// crate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CanProfileConfig {
    /// HS-CAN frame the PCM broadcasts only while the key is on (or `RUN` is powered). On the
    /// 2009 sedan this was designed for, it stops within about 2 s of key off, while the
    /// cluster keeps sending `0x430` and `0x041` (seen in CAN recordings).
    pub hs_id_key_on: u16,
    /// HS-CAN frame in which the PCM broadcasts the engine speed: quarter rpm, big-endian, in
    /// bytes `0..2`. On the 2009 sedan this was designed for it comes about every 16 ms with the
    /// key on, and reads 0 with the engine off.
    pub hs_id_rpm: Option<u16>,
    /// HS-CAN passive odometer frame ID (24-bit big-endian km in bytes `0..3`).
    pub hs_id_odometer: Option<u16>,
    /// HS-CAN IPC UDS response ID.
    pub hs_id_ipc_resp: Option<u16>,
    /// HS-CAN IPC (instrument cluster) UDS request ID, for the odometer request.
    pub hs_id_ipc_req: Option<u16>,
    /// HS-CAN OBD/UDS request ID for the PCM (Mode 01 PIDs `0x0C` RPM and `0x0D` speed go
    /// here too).
    pub hs_id_uds_req: Option<u16>,
    /// HS-CAN UDS PCM response ID.
    pub hs_id_uds_resp: Option<u16>,
    /// MS-CAN passive fuel level frame ID.
    pub ms_id_fuel: Option<u16>,
    /// MS-CAN passive door ajar status frame ID.
    pub ms_id_doors: Option<u16>,
    /// MS-CAN passive central locking status frame ID.
    pub ms_id_locks: Option<u16>,

    /// OBD-II Mode `0x01` PID for engine speed (`0x0C`, `(256A+B)/4` rpm).
    pub obd_rpm_pid: u8,
    /// OBD-II Mode `0x01` PID for road speed (`0x0D`, `A` km/h).
    pub obd_speed_pid: u8,
    /// Interval between engine requests; RPM and speed alternate (ms).
    pub engine_poll_interval_ms: u64,
    /// Age beyond which an RPM or speed reply is no longer used (ms).
    pub engine_fresh_ms: u64,
    /// Battery voltage at or above which the alternator may be charging (mV). A battery
    /// charger gives the same voltage, so it allows engine requests only together with a
    /// fresh [`Self::hs_id_key_on`] frame.
    /// Unproven: battery voltage with the engine off and running (docs/checks.md).
    pub vbat_charging_mv: u16,

    /// UDS `0x22` DID for fuel tank level input (default `0xF42F`).
    pub uds_fuel_did: u16,
    /// UDS `0x22` DID for the IPC odometer: 24-bit big-endian in bytes 4..7 of the reply.
    pub uds_odometer_did: u16,
    /// `true` when the IPC odometer reply counts 0.1 km, `false` when it counts whole km.
    pub uds_odometer_tenths: bool,
    /// OBD-II Mode `0x01` PID for fuel tank level fallback (default `0x2F`).
    pub obd_fuel_pid: u8,
    /// OBD-II Mode `0x01` PID for engine coolant temperature (default `0x05`).
    pub obd_coolant_pid: u8,
    /// OBD-II Mode `0x01` PID for mass air flow (default `0x10`, `(256A+B)/100` g/s).
    pub obd_maf_pid: u8,

    /// Payload byte index for door-ajar bitmask in `ms_id_doors`.
    pub doors_byte_idx: usize,
    /// Bit in `frame.data[doors_byte_idx]` that is set while each door is open, in the
    /// order of the `DoorMask` bits: driver, front passenger, rear left, rear right, trunk.
    pub door_bits: [u8; 5],
    /// Payload byte index for central locking status in `ms_id_locks`.
    pub locks_byte_idx: usize,
    /// Bitmask applied to `frame.data[locks_byte_idx]` for lock state extraction.
    pub locks_bitmask: u8,
    /// Masked value representing `LockState::Locked`.
    pub locks_locked_val: u8,
    /// Masked value representing `LockState::Unlocked`.
    pub locks_unlocked_val: u8,

    /// Gear selector signal location, once found on the car (`None` = unknown).
    pub gear: Option<GearSignalConfig>,

    /// Litres at a full-scale fuel reading (255 counts), in tenths (e.g., `533` = `53.3 L`).
    pub tank_capacity_l_x10: u32,
    /// Default rolling fuel economy in tenths of L/100 km (e.g., `78` = `7.8 L/100 km`).
    pub default_l_per_100km_x10: u16,
    /// Minimum plausible fuel economy sample in tenths of L/100 km for EMA clamping.
    pub econ_min_x10: u32,
    /// Maximum plausible fuel economy sample in tenths of L/100 km for EMA clamping.
    pub econ_max_x10: u32,
    /// Minimum distance (km), integrated from OBD speed replies, before a fuel drop gives a
    /// rolling fuel economy EMA sample.
    pub fuel_econ_min_delta_km: u32,
    /// UDS fuel polling interval when engine is running (ms).
    pub fuel_poll_interval_ms: u64,
    /// IPC odometer polling interval while the engine is running (ms).
    pub odometer_poll_interval_ms: u64,
    /// OBD-II coolant temperature polling interval during remote run (ms).
    pub coolant_poll_interval_ms: u64,
    /// OBD-II MAF polling interval while the engine is running (ms).
    pub maf_poll_interval_ms: u64,
    /// Stoichiometric air-fuel ratio times 100 used for MAF fuel integration (E10 = `1410`).
    pub afr_x100: u16,
    /// Fuel density in grams per litre used for MAF fuel integration.
    pub fuel_density_g_per_l: u16,
    /// Rise in averaged fuel level (`0.5%` units) that counts as a refuel (`20` = 10 points).
    pub refuel_threshold_pct_x2: u8,
    /// Maximum time to wait for the parked GNSS fix before finalizing a trip record (ms). Longer
    /// than any one attempt to connect to the relay (about 200 s with every modem timeout used
    /// up): no GNSS window can open during one.
    pub trip_end_fix_timeout_ms: u64,
    /// Default coolant temperature warm-up alert threshold (°C).
    pub warmup_threshold_c: i16,
    /// Minimum RPM required before any fuel, coolant or MAF request is sent.
    pub can_tx_min_rpm: u16,
    /// Quiet window after a drive or a session: while parked, CAN power is switched off once
    /// neither bus has carried a frame for this long (ms). On the 2009 sedan this was designed for, HS-CAN stops about
    /// 9 s after key-off and MS-CAN about 7 s after the last lock event, so 60 s is ample.
    pub can_quiet_poweroff_ms: u64,
    /// The quiet window when a parked listen found the bus awake (ms). The longest gap between two
    /// frames of an awake bus was 111 ms on the 2009 sedan this was designed for.
    pub can_quiet_after_listen_ms: u64,
    /// While parked with CAN power off, CAN is powered for a short listen this often (ms),
    /// so a lock or door change made while the car was asleep is seen: the car's own bus
    /// stays awake for a while after such a change. `0` switches the listen off.
    /// On the 2009 sedan this was designed for, the body bus stays awake about 7.3 s after a
    /// lock or unlock with the key out, so the interval must stay well under that. Unproven:
    /// the parked listen check must show that powering the CAN boards does not wake a sleeping
    /// bus (docs/checks.md).
    pub can_parked_sample_interval_ms: u64,
    /// Length of each parked listen (ms). A frame inside it keeps CAN on until the quiet
    /// window has passed. The CAN boards hear nothing for about the first 17 ms, and the rest is
    /// longer than any gap between two frames of an awake bus.
    pub can_parked_sample_ms: u64,
    /// Longest time CAN stays on in one go while parked, however much the buses talk (ms). It
    /// hardly saves current: the next parked listen hears a bus that still talks, and CAN stays on
    /// for as long again.
    pub can_parked_on_max_ms: u64,
    /// How long after a fob press or a session of the module the engine bus may talk because of
    /// it (ms). On the 2009 sedan this was designed for, a lock, unlock or door movement wakes the
    /// sleeping bus within seconds, for 12 to 15 s.
    pub own_wake_window_ms: u64,
    /// Speed threshold (km/h) that marks the current trip as having driven.
    pub drove_speed_threshold_kmh: u16,
}

impl CanProfileConfig {
    /// The same car without any request on HS-CAN, for a transceiver that cannot send. Only what
    /// the car broadcasts is known then: speed, fuel, coolant and odometer are not, so a remote
    /// start never reaches `START`.
    pub const fn listen_only(mut self) -> Self {
        self.hs_id_uds_req = None;
        self.hs_id_ipc_req = None;
        self
    }

    /// Returns the default CAN profile configuration.
    pub const fn default_config() -> Self {
        Self {
            hs_id_key_on: 0x201,
            hs_id_rpm: Some(0x201),
            // No passive odometer frame on the 2009 sedan this was designed for: 0x2C0 is absent.
            hs_id_odometer: None,
            hs_id_ipc_resp: Some(0x728),
            // On the 2009 sedan this was designed for, the odometer is at cluster 720/728,
            // `22 61 80`, in 0.1 km, and matches the instrument cluster.
            hs_id_ipc_req: Some(0x720),
            hs_id_uds_req: Some(0x7E0),
            hs_id_uds_resp: Some(0x7E8),
            // No fuel frame is known on MS-CAN of the 2009 sedan this was designed for; fuel
            // comes from the PCM (`22 F4 2F`, `01 2F`).
            ms_id_fuel: None,
            ms_id_doors: Some(0x3B1),
            ms_id_locks: Some(0x385),
            obd_rpm_pid: 0x0C,
            obd_speed_pid: 0x0D,
            engine_poll_interval_ms: 100,
            engine_fresh_ms: 1_000,
            vbat_charging_mv: 13_200,
            uds_fuel_did: 0xF42F,
            uds_odometer_did: 0x6180,
            uds_odometer_tenths: true,
            obd_fuel_pid: 0x2F,
            obd_coolant_pid: 0x05,
            obd_maf_pid: 0x10,
            doors_byte_idx: 0,
            door_bits: [0x80, 0x40, 0x20, 0x10, 0x08],
            // 0x385 byte 1 reads 13 or 18 when locked, 23 or 38 when unlocked: bit 5 is the state.
            locks_byte_idx: 1,
            locks_bitmask: 0x20,
            locks_locked_val: 0x00,
            locks_unlocked_val: 0x20,
            gear: Some(GearSignalConfig {
                can_id: 0x230,
                byte_idx: 0,
                mask: 0xFF,
                park_value: 0xDD,
            }),
            // On the 2009 sedan this was designed for, 24.885 L raised `22 F4 2F` from 0x81
            // to 0xF8 (119 counts), so 255 counts = 53.3 L. Larger than the 51.1 L nominal tank: the sender reads
            // about 97 % at the first pump click.
            tank_capacity_l_x10: 533,
            default_l_per_100km_x10: 78,
            econ_min_x10: 30,
            econ_max_x10: 250,
            fuel_econ_min_delta_km: 10,
            fuel_poll_interval_ms: 60_000,
            odometer_poll_interval_ms: 5_000,
            coolant_poll_interval_ms: 15_000,
            maf_poll_interval_ms: 1_000,
            afr_x100: 1_410,
            fuel_density_g_per_l: 745,
            refuel_threshold_pct_x2: 20,
            trip_end_fix_timeout_ms: 300_000,
            warmup_threshold_c: 55,
            can_tx_min_rpm: 400,
            can_quiet_poweroff_ms: 60_000,
            can_quiet_after_listen_ms: 5_000,
            can_parked_sample_interval_ms: 5_000,
            can_parked_sample_ms: 170,
            can_parked_on_max_ms: 300_000,
            own_wake_window_ms: 20_000,
            drove_speed_threshold_kmh: 5,
        }
    }
}

impl Default for CanProfileConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Cabin NTC divider and thermistor constants for [`crate::ntc`].
///
/// The NTC sits on top, to the switched 3V3; `bottom_r_ohm` goes to ground; the ADC reads
/// the midpoint. The thermistor follows the beta model through (`ntc_r_ohm`,
/// `ntc_t_c_x10`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NtcConfig {
    /// Switched sensor supply (mV).
    pub supply_mv: u16,
    /// Fixed bottom resistor of the divider (ohm).
    pub bottom_r_ohm: u32,
    /// Thermistor resistance at `ntc_t_c_x10` (ohm).
    pub ntc_r_ohm: u32,
    /// Temperature at which the thermistor measures `ntc_r_ohm` (tenths of a degree C).
    pub ntc_t_c_x10: i16,
    /// Thermistor beta constant (K). Unproven: compare with a thermometer at two temperatures
    /// (docs/checks.md).
    pub ntc_b: u16,
    /// A reading at or below this (mV) is an open thermistor (the bottom resistor pulls
    /// the midpoint to ground).
    pub open_max_mv: u16,
    /// A reading within this of `supply_mv` (mV) is a shorted thermistor.
    pub short_margin_mv: u16,
    /// Lowest temperature reported (tenths of a degree C); below it, no reading.
    pub min_c_x10: i16,
    /// Highest temperature reported (tenths of a degree C); above it, no reading.
    pub max_c_x10: i16,
}

impl NtcConfig {
    /// Returns the default divider and thermistor constants.
    pub const fn default_config() -> Self {
        Self {
            supply_mv: 3_300,
            bottom_r_ohm: 10_000,
            ntc_r_ohm: 10_000,
            ntc_t_c_x10: 250,
            ntc_b: 3_950,
            open_max_mv: 20,
            short_margin_mv: 20,
            min_c_x10: -400,
            max_c_x10: 850,
        }
    }
}

impl Default for NtcConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Configuration for [`crate::power_gps::BatteryGuardian`] and
/// [`crate::power_gps::ParkedGpsManager`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PowerGpsConfig {
    /// Continuous engine-off duration required before evaluating settled VBAT (ms).
    pub vbat_settle_ms: u64,
    /// The battery level is the highest reading in a window this long with the engine off (ms).
    /// Longer than a crank, shorter than the cooldown after a failed one.
    pub vbat_low_confirm_ms: u64,
    /// The owner is reminded to charge the battery at the end of every period of rest this long
    /// (ms), when its level is below the threshold for a cold or a mild period.
    pub vbat_remind_every_ms: u64,
    /// The threshold after a cold period, or with an unknown cabin temperature (mV).
    pub vbat_remind_cold_mv: u16,
    /// The threshold after a mild period (mV).
    pub vbat_remind_mild_mv: u16,
    /// A period is cold when the cabin has been this cold or colder in it (tenths of a degree C).
    pub vbat_cold_c_x10: i16,
    /// Critical battery lockout threshold (mV).
    pub vbat_critical_lockout_mv: u16,
    /// Self-hibernation threshold (mV): below it the owner gets a last notice. The relay and the
    /// app know the notice by it (`LAST_NOTICE_BELOW_MV` in the relay's `notification_copy.rs`).
    pub vbat_hibernate_mv: u16,
    /// The rest after which a level below `vbat_hibernate_mv` counts (ms).
    pub vbat_hibernate_settle_ms: u64,
    /// From the last notice to the hibernation (ms).
    pub vbat_last_notice_ms: u64,
    /// Settled voltage required to clear `start_locked_out` without starting via key, and to end
    /// the hibernation without charging (mV).
    pub vbat_lockout_clear_mv: u16,
    /// Voltage at or above which the battery is being charged (mV); such a reading is
    /// never a settled one. Unproven: as `CanProfileConfig::vbat_charging_mv` (docs/checks.md).
    pub vbat_charging_mv: u16,
    /// RPM above which the engine is considered running.
    pub running_rpm_threshold: u16,
    /// Normal parked keepalive interval (ms).
    pub normal_keepalive_ms: u64,
    /// Shortest keepalive interval above the data cap (ms).
    pub over_cap_keepalive_ms: u64,
    /// Settle delay after transitioning from driving to parked before GNSS acquisition (ms).
    pub gps_park_settle_ms: u64,
    /// Minimum displacement (meters) required to overwrite a prior parked fix.
    pub gps_deadband_m: u32,
    /// Vehicle speed (km/h) above which location reports are hidden (`MovingHidden`).
    pub driving_hide_speed_kmh: u16,
}

impl PowerGpsConfig {
    /// Returns the default power, battery and GNSS configuration.
    pub const fn default_config() -> Self {
        Self {
            vbat_settle_ms: 1_800_000,
            vbat_low_confirm_ms: 30_000,
            vbat_remind_every_ms: 24 * 60 * 60_000,
            vbat_remind_cold_mv: 12_400,
            vbat_remind_mild_mv: 12_250,
            vbat_cold_c_x10: -50,
            vbat_critical_lockout_mv: 11_850,
            vbat_hibernate_mv: 12_200,
            vbat_hibernate_settle_ms: 4 * 60 * 60_000,
            vbat_last_notice_ms: 60 * 60_000,
            vbat_lockout_clear_mv: 12_400,
            vbat_charging_mv: 13_200,
            running_rpm_threshold: 400,
            normal_keepalive_ms: 180_000,
            over_cap_keepalive_ms: 600_000,
            gps_park_settle_ms: 15_000,
            gps_deadband_m: 50,
            driving_hide_speed_kmh: 5,
        }
    }
}

impl Default for PowerGpsConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Configuration for [`crate::net::CommandAuthenticator`],
/// [`crate::net::DataBudgetGovernor`], [`crate::net::ReconnectBackoff`], and
/// [`crate::ota::OtaManager`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NetOtaConfig {
    /// Monotonic lifetime of a single-use command challenge nonce (ms).
    pub challenge_expiry_ms: u64,
    /// Rolling cellular data budget window duration (ms).
    pub budget_window_ms: u64,
    /// Hard cellular data cap per window (bytes).
    pub budget_cap_bytes: u64,
    /// Optional telemetry throttle threshold per window (bytes).
    pub budget_throttle_bytes: u64,
    /// IP + UDP header overhead added per datagram (bytes).
    pub ip_udp_overhead_bytes: u64,
    /// Reconnect waits (ms): after the 1st, 2nd and 3rd failure in a row, then the long rest.
    /// From the 4th failure on, the 2nd wait (modem left on, still searching) and the long
    /// rest (modem off) take turns; see [`crate::net::ReconnectBackoff`].
    pub reconnect_schedule_ms: [u64; 4],
    /// Minimum battery voltage required to begin an OTA update (mV).
    pub ota_min_vbat_mv: u16,
    /// Post-boot confirmation window before automatic rollback (ms).
    pub ota_confirm_window_ms: u64,
    /// Boots a new image gets to be confirmed in; at the next one it is rolled back.
    pub ota_max_unconfirmed_boots: u8,
    /// Time without a chunk reply before the cellular request is sent again (ms).
    pub ota_chunk_retry_ms: u64,
    /// Re-sends of one chunk request before the cellular download is given up.
    pub ota_chunk_max_retries: u8,
}

impl NetOtaConfig {
    /// Returns the default network, data budget, reconnect, and OTA configuration.
    pub const fn default_config() -> Self {
        Self {
            challenge_expiry_ms: 10_000,
            budget_window_ms: 30 * 24 * 60 * 60 * 1_000,
            budget_cap_bytes: 50_000_000,
            budget_throttle_bytes: 40_000_000,
            ip_udp_overhead_bytes: 28,
            reconnect_schedule_ms: [30_000, 120_000, 600_000, 1_800_000],
            ota_min_vbat_mv: 12_200,
            ota_confirm_window_ms: 120_000,
            ota_max_unconfirmed_boots: 3,
            ota_chunk_retry_ms: 10_000,
            ota_chunk_max_retries: 6,
        }
    }
}

impl Default for NetOtaConfig {
    fn default() -> Self {
        Self::default_config()
    }
}
