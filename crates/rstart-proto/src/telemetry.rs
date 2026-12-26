//! Vehicle telemetry snapshot, batching, state, location, and validity flag types.

use crate::errors::ProtoError;

/// Maximum number of telemetry snapshots carried in a single [`TelemetryBatch`].
pub const MAX_TELEMETRY_BATCH: usize = 8;

/// Sentinel value indicating `TelemetrySnapshot::fuel_pct_x2` is unknown.
pub const UNKNOWN_FUEL_PCT_X2: u8 = 0xFF;

/// Sentinel value indicating `TelemetrySnapshot::range_km` is unknown.
pub const UNKNOWN_RANGE_KM: u16 = 0xFFFF;

/// Sentinel value indicating `TelemetrySnapshot::odometer_km` is unknown.
pub const UNKNOWN_ODOMETER_KM: u32 = 0xFFFF_FFFF;

/// Sentinel value indicating `TelemetrySnapshot::coolant_c` is unknown.
pub const UNKNOWN_COOLANT_C: i16 = i16::MIN;

/// Sentinel value indicating `TelemetrySnapshot::cabin_c_x10` is unknown.
pub const UNKNOWN_CABIN_C_X10: i16 = i16::MIN;

/// Door lock state reported by the vehicle.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum LockState {
    /// Lock state could not be determined.
    #[default]
    Unknown = 0,
    /// Doors are locked.
    Locked = 1,
    /// Doors are unlocked.
    Unlocked = 2,
}

impl LockState {
    /// Returns the canonical wire tag (`u8`) for this lock state.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a lock state from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::Locked),
            2 => Ok(Self::Unlocked),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// High-level state of the vehicle controller state machine.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum VehicleState {
    /// Vehicle is parked with engine off and ready for commands.
    #[default]
    Parked,
    /// Controller is actively cranking the starter motor.
    Cranking {
        /// 1-based cranking attempt number.
        attempt: u8,
    },
    /// Engine is running under remote-start control.
    RemoteRunning {
        /// Remaining remote-start run time in seconds.
        remaining_s: u16,
    },
    /// Vehicle is being driven normally; live telemetry details are hidden for privacy.
    DrivingHidden,
    /// Controller is in a temporary lockout following a fault.
    FaultCooldown {
        /// Remaining cooldown duration in seconds.
        remaining_s: u16,
    },
    /// Remote start is locked out due to low starter battery voltage.
    LowBatteryLockout,
    /// Controller is in deep-sleep hibernation mode.
    Hibernating,
}

impl VehicleState {
    /// The byte that names the state in a snapshot and in a keepalive.
    pub const fn code(self) -> u8 {
        match self {
            Self::Parked => 0,
            Self::Cranking { .. } => 1,
            Self::RemoteRunning { .. } => 2,
            Self::DrivingHidden => 3,
            Self::FaultCooldown { .. } => 4,
            Self::LowBatteryLockout => 5,
            Self::Hibernating => 6,
        }
    }
}

/// Privacy-preserving location report.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum LocationReport {
    /// Vehicle is moving; coordinates are suppressed for privacy.
    MovingHidden,
    /// Recent GNSS fix captured while parked.
    ParkedFix {
        /// Latitude in degrees multiplied by `1e7`.
        lat_e7: i32,
        /// Longitude in degrees multiplied by `1e7`.
        lon_e7: i32,
        /// Horizontal accuracy estimate in meters.
        acc_m: u16,
        /// Age of the fix in minutes.
        age_min: u32,
    },
    /// Last known GNSS fix retained from before entering a covered/garage area.
    StaleGarageFix {
        /// Latitude in degrees multiplied by `1e7`.
        lat_e7: i32,
        /// Longitude in degrees multiplied by `1e7`.
        lon_e7: i32,
        /// Horizontal accuracy estimate in meters.
        acc_m: u16,
        /// Age of the fix in minutes.
        age_min: u32,
    },
    /// No valid location fix is available.
    #[default]
    Unknown,
}

/// Bitmask constants for [`TelemetrySnapshot::doors_ajar_mask`].
pub struct DoorMask;

impl DoorMask {
    /// Front driver door is ajar.
    pub const DRIVER: u8 = 1 << 0;
    /// Front passenger door is ajar.
    pub const PASSENGER: u8 = 1 << 1;
    /// Rear left door is ajar.
    pub const REAR_LEFT: u8 = 1 << 2;
    /// Rear right door is ajar.
    pub const REAR_RIGHT: u8 = 1 << 3;
    /// Trunk or rear hatch is ajar.
    pub const TRUNK_AJAR: u8 = 1 << 4;
}

/// Bitflag constants for [`TelemetrySnapshot::flags`].
pub struct ValidityFlags;

impl ValidityFlags {
    /// Fuel level reading is fresh and valid.
    pub const FUEL_VALID: u8 = 1 << 0;
    /// Door ajar bitmask is valid.
    pub const DOORS_VALID: u8 = 1 << 1;
    /// One or more telemetry snapshots were dropped before this report.
    pub const HISTORY_GAP: u8 = 1 << 2;
    /// Starter battery voltage is below the warning threshold.
    pub const LOW_BATT_WARN: u8 = 1 << 3;
    /// Remote start is currently locked out.
    pub const START_LOCKOUT: u8 = 1 << 4;
    // Bit 5 (formerly `PANIC_ACTIVE`) is reserved and must not be reused: the module cannot
    // know whether the alarm is sounding.
    // Bit 6 (formerly `REAR_DEFROST_ON`) is reserved and must not be reused.
    /// Driving range value is estimated rather than directly reported by the cluster.
    pub const RANGE_ESTIMATED: u8 = 1 << 7;
}

/// Bitflag constants for [`TelemetrySnapshot::flags2`].
pub struct ValidityFlags2;

impl ValidityFlags2 {
    /// Cabin temperature reading is valid.
    pub const CABIN_VALID: u8 = 1 << 0;
    /// `lock_state` was observed on MS-CAN during the current CAN power session (it is still
    /// being monitored, so it is current). Clear = last-known value only; the CAN bus has been
    /// powered down since and the owner may have locked or unlocked the car.
    pub const LOCK_LIVE: u8 = 1 << 1;
    /// A hardware fault is latched: every start is refused until it is cleared at the
    /// bench after the repair.
    pub const FAULT_LATCHED: u8 = 1 << 2;
    /// `lock_state` is what the module last pressed on its fob. The car has not said so, and the
    /// owner's own fob, the door switch and the key can have changed it. The module drops it when
    /// it notices the car wake by itself.
    pub const LOCK_FROM_PRESS: u8 = 1 << 3;
}

/// Point-in-time vehicle telemetry snapshot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TelemetrySnapshot {
    /// Starter battery voltage in millivolts.
    pub vbat_mv: u16,
    /// Fuel level in 0.5% increments (`0..=200`, or [`UNKNOWN_FUEL_PCT_X2`] if unknown).
    pub fuel_pct_x2: u8,
    /// Age of the last valid fuel reading in minutes.
    pub fuel_age_min: u16,
    /// Bitmask of open doors/trunk using [`DoorMask`] constants.
    pub doors_ajar_mask: u8,
    /// Reported door lock state.
    pub lock_state: LockState,
    /// Current controller state machine state.
    pub vehicle_state: VehicleState,
    /// Privacy-preserving location report.
    pub location: LocationReport,
    /// Bitmask of status and validity flags using [`ValidityFlags`] constants.
    pub flags: u8,
    /// Estimated driving range in km ([`UNKNOWN_RANGE_KM`] = unknown).
    pub range_km: u16,
    /// Odometer reading in km ([`UNKNOWN_ODOMETER_KM`] = unknown).
    pub odometer_km: u32,
    /// Engine coolant temperature in degrees Celsius ([`UNKNOWN_COOLANT_C`] = unknown).
    pub coolant_c: i16,
    /// Cabin temperature in tenths of a degree Celsius ([`UNKNOWN_CABIN_C_X10`] = unknown).
    pub cabin_c_x10: i16,
    /// Second flags byte using [`ValidityFlags2`] constants.
    pub flags2: u8,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            vbat_mv: 0,
            fuel_pct_x2: 0,
            fuel_age_min: 0,
            doors_ajar_mask: 0,
            lock_state: LockState::Unknown,
            vehicle_state: VehicleState::Parked,
            location: LocationReport::Unknown,
            flags: 0,
            range_km: UNKNOWN_RANGE_KM,
            odometer_km: UNKNOWN_ODOMETER_KM,
            coolant_c: UNKNOWN_COOLANT_C,
            cabin_c_x10: UNKNOWN_CABIN_C_X10,
            flags2: 0,
        }
    }
}

/// Fixed-capacity batch of up to [`MAX_TELEMETRY_BATCH`] telemetry snapshots.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TelemetryBatch {
    /// Monotonic batch sequence number acknowledged via `Packet::BatchAck`.
    pub batch_seq: u32,
    /// Number of valid entries in `snapshots` (`0..=MAX_TELEMETRY_BATCH`).
    pub count: u8,
    /// Fixed-size array of telemetry snapshots; only `snapshots[..count]` are valid.
    pub snapshots: [TelemetrySnapshot; MAX_TELEMETRY_BATCH],
}

impl TelemetryBatch {
    /// Creates an empty batch with the given sequence number.
    pub const fn new(batch_seq: u32) -> Self {
        Self {
            batch_seq,
            count: 0,
            snapshots: [TelemetrySnapshot {
                vbat_mv: 0,
                fuel_pct_x2: 0,
                fuel_age_min: 0,
                doors_ajar_mask: 0,
                lock_state: LockState::Unknown,
                vehicle_state: VehicleState::Parked,
                location: LocationReport::Unknown,
                flags: 0,
                range_km: UNKNOWN_RANGE_KM,
                odometer_km: UNKNOWN_ODOMETER_KM,
                coolant_c: UNKNOWN_COOLANT_C,
                cabin_c_x10: UNKNOWN_CABIN_C_X10,
                flags2: 0,
            }; MAX_TELEMETRY_BATCH],
        }
    }

    /// Appends a snapshot if space remains; returns `true` on success.
    pub fn push(&mut self, snapshot: TelemetrySnapshot) -> bool {
        let idx = usize::from(self.count);
        if idx >= MAX_TELEMETRY_BATCH {
            return false;
        }
        self.snapshots[idx] = snapshot;
        self.count += 1;
        true
    }

    /// Returns the populated snapshots slice (`&self.snapshots[..self.count]`).
    pub fn as_slice(&self) -> &[TelemetrySnapshot] {
        let n = usize::from(self.count).min(MAX_TELEMETRY_BATCH);
        &self.snapshots[..n]
    }
}
