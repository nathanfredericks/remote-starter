//! GNSS fix reference, park-source, fuel-method and trip record types.

use crate::errors::ProtoError;

/// Compact GNSS fix reference carried inside alerts and trip records.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GpsFix {
    /// Latitude in degrees multiplied by `1e7`.
    pub lat_e7: i32,
    /// Longitude in degrees multiplied by `1e7`.
    pub lon_e7: i32,
    /// Horizontal accuracy estimate in meters.
    pub accuracy_m: u16,
    /// Age of the fix in seconds when the record was produced.
    pub age_s: u16,
}

/// What caused the controller to declare the vehicle parked.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ParkSource {
    /// Driving-to-parked transition at key-off (fallback trigger).
    KeyOff = 0,
    /// Gear selector reported Park while stationary (primary trigger).
    GearPark = 1,
}

impl ParkSource {
    /// Returns the canonical wire tag (`u8`).
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a park source from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::KeyOff),
            1 => Ok(Self::GearPark),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// How the fuel used by a trip was determined.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum FuelMethod {
    /// Fuel used could not be determined.
    #[default]
    Unknown = 0,
    /// Integrated from OBD-II MAF readings.
    Maf = 1,
    /// Derived from the fuel-level change across the trip.
    LevelDelta = 2,
    /// Derived from distance times the learned L/100 km.
    Estimate = 3,
}

impl FuelMethod {
    /// Returns the canonical wire tag (`u8`).
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a fuel method from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::Unknown),
            1 => Ok(Self::Maf),
            2 => Ok(Self::LevelDelta),
            3 => Ok(Self::Estimate),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// Sentinel for `fuel_*_pct_x2` and `fuel_pct_x2` fields meaning unknown.
pub const UNKNOWN_FUEL_X2: u8 = 0xFF;

/// Source and completeness of a trip distance.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DistanceQuality {
    /// Older record without quality information.
    #[default]
    Legacy = 0,
    /// Measured from odometer readings.
    Odometer = 1,
    /// Estimated from vehicle speed.
    Estimated = 2,
    /// Only part of the drive was measured.
    Incomplete = 3,
    /// No usable distance measurement.
    Unavailable = 4,
}

impl DistanceQuality {
    /// Returns the shared wire and flash value.
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes the shared wire and flash value.
    pub const fn from_u8(value: u8) -> Result<Self, ProtoError> {
        match value {
            0 => Ok(Self::Legacy),
            1 => Ok(Self::Odometer),
            2 => Ok(Self::Estimated),
            3 => Ok(Self::Incomplete),
            4 => Ok(Self::Unavailable),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// One completed drive, uploaded via `Packet::TripPush` and acknowledged by `Packet::TripAck`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TripRecord {
    /// Monotonic per-device trip identifier (acknowledged by `Packet::TripAck`).
    pub trip_id: u32,
    /// Trip start as Unix seconds (`0` = unknown).
    pub start_unix: u32,
    /// Trip end as Unix seconds (`0` = unknown; the relay then uses receipt time).
    pub end_unix: u32,
    /// Drive duration in seconds.
    pub duration_s: u32,
    /// Last parked fix before the drive, if any.
    pub start_fix: Option<GpsFix>,
    /// Parked fix after the drive, if any.
    pub end_fix: Option<GpsFix>,
    /// Odometer at start in km (`0` = unknown).
    pub odo_start_km: u32,
    /// Odometer at end in km (`0` = unknown).
    pub odo_end_km: u32,
    /// Driven distance in meters: odometer delta when both ends decoded, else integrated vehicle speed.
    pub distance_m: u32,
    /// Source and completeness of `distance_m`.
    pub distance_quality: DistanceQuality,
    /// Fuel used in millilitres.
    pub fuel_used_ml: u32,
    /// How `fuel_used_ml` was determined.
    pub fuel_method: FuelMethod,
    /// Fuel level at start in 0.5% units (`0xFF` = unknown).
    pub fuel_start_pct_x2: u8,
    /// Fuel level at end in 0.5% units (`0xFF` = unknown).
    pub fuel_end_pct_x2: u8,
    /// Maximum speed seen during the drive in km/h.
    pub max_speed_kmh: u8,
}

/// Status of an app-initiated remote run. Only Running is provisional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IdleOutcome {
    Running = 0,
    Takeover = 1,
    Stopped = 2,
    Expired = 3,
    Stalled = 4,
    Fault = 5,
    Aborted = 6,
}

/// Cumulative snapshot keyed by the accepted signed Start counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleRecord {
    pub session_id: u64,
    /// UTC seconds at engine confirmation, zero if unknown.
    pub start_unix: u32,
    pub duration_ms: u32,
    pub fuel_used_ml: Option<u32>,
    pub coverage_pct: u8,
    /// Half-percent units, 0 through 200.
    pub fuel_start_pct_x2: Option<u8>,
    pub start_fix: Option<GpsFix>,
    pub outcome: IdleOutcome,
}
