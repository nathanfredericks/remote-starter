//! JSON forms of the types that the car and the relay use themselves.

use std::time::Duration;

use rstart_proto::{
    AlertEvent, CommandOutcome, DoorMask, FaultCode, LocationReport, LockState, ParkSource,
    RefusalReason, TelemetrySnapshot, ValidityFlags, ValidityFlags2, VehicleState,
    UNKNOWN_CABIN_C_X10, UNKNOWN_COOLANT_C, UNKNOWN_ODOMETER_KM, UNKNOWN_RANGE_KM,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::config::encode_hex;
use crate::prices::{PriceRecord, PriceSnapshot};
use crate::records::{RefuelView, TripEntry};
use crate::settings::MaintenanceRecord;
use crate::DeviceShadow;

/// Response of `GET /v1/devices/{device_id}/fuel-prices` and payload of the `prices_updated` event.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FuelPricesDto {
    /// Latest price per zone (zones 1..=6 that have any), ordered by zone.
    pub current: Vec<PriceRecord>,
    /// All stored prices, oldest first (empty in WebSocket events).
    pub history: Vec<PriceRecord>,
    /// `true` after a failed scrape until the next success; `current` is then the last known.
    pub stale: bool,
    /// Unix seconds of the last successful scrape.
    pub last_success_unix: Option<i64>,
    /// Message of the last failed scrape.
    pub last_error: Option<String>,
}

impl FuelPricesDto {
    pub(super) fn from_snapshot(s: PriceSnapshot, with_history: bool) -> Self {
        Self {
            current: s.current,
            history: if with_history { s.history } else { Vec::new() },
            stale: s.stale,
            last_success_unix: s.last_success_unix,
            last_error: s.last_error,
        }
    }
}

/// JSON representation of a vehicle's oil-change maintenance status.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
pub struct MaintenanceDto {
    /// Odometer reading at the last logged oil change, if recorded.
    pub last_oil_change_km: Option<u32>,
    /// Configured oil-change service interval in kilometers.
    pub oil_interval_km: u32,
    /// Kilometers driven since the last logged oil change, if both readings are known.
    pub km_since_oil_change: Option<u32>,
    /// `true` when `km_since_oil_change >= oil_interval_km`.
    pub oil_change_due: bool,
}

impl MaintenanceDto {
    pub(super) fn from_record(record: MaintenanceRecord, current_odometer_km: Option<u32>) -> Self {
        let km_since_oil_change = match (record.last_oil_change_km, current_odometer_km) {
            (Some(last), Some(current)) => Some(current.saturating_sub(last)),
            _ => None,
        };
        let oil_change_due = km_since_oil_change
            .map(|km| km >= record.oil_interval_km)
            .unwrap_or(false);
        Self {
            last_oil_change_km: record.last_oil_change_km,
            oil_interval_km: record.oil_interval_km,
            km_since_oil_change,
            oil_change_due,
        }
    }
}

/// JSON representation of a vehicle's latest relay shadow state.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DeviceShadowDto {
    /// Hex-encoded 8-byte vehicle controller identifier.
    pub device_id: String,
    /// `true` if an authenticated datagram arrived within the configured `online_window`.
    pub online: bool,
    /// Elapsed milliseconds since the most recent authenticated datagram, if any.
    pub last_seen_ms_ago: Option<u64>,
    /// Starter battery voltage (mV) from the most recent `Keepalive`.
    pub last_keepalive_vbat_mv: Option<u16>,
    /// Compact controller state discriminant from the most recent `Keepalive`.
    pub last_keepalive_state: Option<u8>,
    /// Latest decoded telemetry snapshot, if any.
    pub latest_snapshot: Option<TelemetrySnapshotDto>,
    /// Total unique `TelemetryPush` batches accepted.
    pub telemetry_batches_received: u64,
    /// Total duplicate `TelemetryPush` batches ignored.
    pub duplicate_batches_ignored: u64,
    /// Total unique `AlertPush` events accepted.
    pub alerts_received: u64,
    /// Oil-change maintenance status.
    pub maintenance: MaintenanceDto,
}

impl DeviceShadowDto {
    pub(super) fn from_shadow(
        s: &DeviceShadow,
        maintenance: MaintenanceDto,
        online_window: Duration,
    ) -> Self {
        let last_seen_ms_ago = s.last_seen.map(|t| t.elapsed().as_millis() as u64);
        let online = s
            .last_seen
            .map(|t| t.elapsed() <= online_window)
            .unwrap_or(false);
        Self {
            device_id: encode_hex(&s.device_id),
            online,
            last_seen_ms_ago,
            last_keepalive_vbat_mv: s.last_keepalive_vbat_mv,
            last_keepalive_state: s.last_keepalive_state,
            latest_snapshot: s.latest_snapshot.map(TelemetrySnapshotDto::from),
            telemetry_batches_received: s.telemetry_batches_received,
            duplicate_batches_ignored: s.duplicate_batches_ignored,
            alerts_received: s.alerts_received,
            maintenance,
        }
    }
}

/// Decoded door and trunk ajar states from [`DoorMask`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
pub struct DoorsDto {
    /// Front driver door ajar.
    pub driver: bool,
    /// Front passenger door ajar.
    pub passenger: bool,
    /// Rear left door ajar.
    pub rear_left: bool,
    /// Rear right door ajar.
    pub rear_right: bool,
    /// Trunk or hatch ajar.
    pub trunk_ajar: bool,
}

/// JSON representation of a [`TelemetrySnapshot`].
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct TelemetrySnapshotDto {
    /// Starter battery voltage in millivolts.
    pub vbat_mv: u16,
    /// Fuel level in half-percent units (`0..=200`, or `UNKNOWN_FUEL_PCT_X2`).
    pub fuel_pct_x2: u8,
    /// Age of the fuel reading in minutes.
    pub fuel_age_min: u16,
    /// Raw [`DoorMask`] bitfield.
    pub doors_ajar_mask: u8,
    /// Individual decoded door/trunk ajar flags.
    pub doors: DoorsDto,
    /// Door lock state, a [`LockStateName`]: `"Unknown"`, `"Locked"` or `"Unlocked"`. A string so
    /// a newer name never breaks an older client.
    pub lock_state: String,
    /// `true` when `lock_state` was read from the bus this session; `false` when it is the
    /// last known value carried over (the bus may be asleep).
    pub lock_live: bool,
    /// `true` when `lock_state` is what the module last pressed on its fob. The car has not said
    /// so, and may have been locked or unlocked some other way since.
    #[serde(default)]
    pub lock_from_press: bool,
    /// Controller state.
    pub vehicle_state: VehicleStateDto,
    /// Privacy-preserving location.
    pub location: LocationDto,
    /// Raw [`ValidityFlags`] bitfield.
    pub flags: u8,
    /// Remaining driving range in kilometers (`None` when [`UNKNOWN_RANGE_KM`]).
    pub range_km: Option<u16>,
    /// `true` when range is estimated rather than directly reported by the cluster.
    pub range_estimated: bool,
    /// Odometer reading in kilometers (`None` when [`UNKNOWN_ODOMETER_KM`]).
    pub odometer_km: Option<u32>,
    /// Engine coolant temperature in degrees Celsius (`None` when [`UNKNOWN_COOLANT_C`]).
    pub coolant_c: Option<i16>,
    /// Cabin temperature in tenths of a degree Celsius (`None` when unknown).
    pub cabin_c_x10: Option<i16>,
    /// `true` when a fault has latched and remote start stays off until someone checks the car
    /// (`ValidityFlags2::FAULT_LATCHED`).
    pub needs_repair: bool,
}

impl From<TelemetrySnapshot> for TelemetrySnapshotDto {
    fn from(s: TelemetrySnapshot) -> Self {
        let lock_state = LockStateName::from(s.lock_state).as_str().to_string();
        let vehicle_state = VehicleStateDto::from(s.vehicle_state);
        let location = LocationDto::from(s.location);

        Self {
            vbat_mv: s.vbat_mv,
            fuel_pct_x2: s.fuel_pct_x2,
            fuel_age_min: s.fuel_age_min,
            doors_ajar_mask: s.doors_ajar_mask,
            doors: DoorsDto {
                driver: (s.doors_ajar_mask & DoorMask::DRIVER) != 0,
                passenger: (s.doors_ajar_mask & DoorMask::PASSENGER) != 0,
                rear_left: (s.doors_ajar_mask & DoorMask::REAR_LEFT) != 0,
                rear_right: (s.doors_ajar_mask & DoorMask::REAR_RIGHT) != 0,
                trunk_ajar: (s.doors_ajar_mask & DoorMask::TRUNK_AJAR) != 0,
            },
            lock_state,
            lock_live: (s.flags2 & ValidityFlags2::LOCK_LIVE) != 0,
            lock_from_press: (s.flags2 & ValidityFlags2::LOCK_FROM_PRESS) != 0,
            vehicle_state,
            location,
            flags: s.flags,
            range_km: (s.range_km != UNKNOWN_RANGE_KM).then_some(s.range_km),
            range_estimated: (s.flags & ValidityFlags::RANGE_ESTIMATED) != 0,
            odometer_km: (s.odometer_km != UNKNOWN_ODOMETER_KM).then_some(s.odometer_km),
            coolant_c: (s.coolant_c != UNKNOWN_COOLANT_C).then_some(s.coolant_c),
            cabin_c_x10: ((s.flags2 & ValidityFlags2::CABIN_VALID) != 0
                && s.cabin_c_x10 != UNKNOWN_CABIN_C_X10)
                .then_some(s.cabin_c_x10),
            needs_repair: (s.flags2 & ValidityFlags2::FAULT_LATCHED) != 0,
        }
    }
}

/// JSON representation of a [`VehicleState`], tagged by `type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type")]
pub enum VehicleStateDto {
    /// Parked, engine off, ready for commands.
    Parked,
    /// Cranking the starter.
    Cranking {
        /// 1-based cranking attempt.
        attempt: u8,
    },
    /// Running under remote-start control.
    RemoteRunning {
        /// Seconds of run time left.
        remaining_s: u16,
    },
    /// Being driven; details hidden.
    DrivingHidden,
    /// Lockout after a fault.
    FaultCooldown {
        /// Seconds of cooldown left.
        remaining_s: u16,
    },
    /// Remote start locked out by low battery.
    LowBatteryLockout,
    /// Controller hibernating.
    Hibernating,
}

impl From<VehicleState> for VehicleStateDto {
    fn from(v: VehicleState) -> Self {
        match v {
            VehicleState::Parked => Self::Parked,
            VehicleState::Cranking { attempt } => Self::Cranking { attempt },
            VehicleState::RemoteRunning { remaining_s } => Self::RemoteRunning { remaining_s },
            VehicleState::DrivingHidden => Self::DrivingHidden,
            VehicleState::FaultCooldown { remaining_s } => Self::FaultCooldown { remaining_s },
            VehicleState::LowBatteryLockout => Self::LowBatteryLockout,
            VehicleState::Hibernating => Self::Hibernating,
        }
    }
}

/// JSON representation of a [`LocationReport`], tagged by `type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type")]
pub enum LocationDto {
    /// Moving; coordinates hidden.
    MovingHidden,
    /// Recent fix taken while parked.
    ParkedFix {
        /// Latitude in degrees times 1e7.
        lat_e7: i32,
        /// Longitude in degrees times 1e7.
        lon_e7: i32,
        /// Horizontal accuracy in metres.
        acc_m: u16,
        /// Age of the fix in minutes.
        age_min: u32,
    },
    /// Last fix from before entering a covered area.
    StaleGarageFix {
        /// Latitude in degrees times 1e7.
        lat_e7: i32,
        /// Longitude in degrees times 1e7.
        lon_e7: i32,
        /// Horizontal accuracy in metres.
        acc_m: u16,
        /// Age of the fix in minutes.
        age_min: u32,
    },
    /// No valid fix.
    Unknown,
}

impl From<LocationReport> for LocationDto {
    fn from(l: LocationReport) -> Self {
        match l {
            LocationReport::MovingHidden => Self::MovingHidden,
            LocationReport::ParkedFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            } => Self::ParkedFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            },
            LocationReport::StaleGarageFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            } => Self::StaleGarageFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            },
            LocationReport::Unknown => Self::Unknown,
        }
    }
}

/// JSON representation of a [`CommandOutcome`].
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommandOutcomeDto {
    /// Command was accepted and executed.
    Confirmed,
    /// Command was refused due to a precondition or authentication check.
    Refused {
        /// A [`RefusalReasonName`]; a string so a newer name never breaks an older client.
        reason: String,
    },
    /// Command execution aborted due to a vehicle fault.
    FaultAborted {
        /// A [`FaultCodeName`]; a string so a newer name never breaks an older client.
        fault: String,
    },
}

impl From<CommandOutcome> for CommandOutcomeDto {
    fn from(o: CommandOutcome) -> Self {
        match o {
            CommandOutcome::Confirmed => Self::Confirmed,
            CommandOutcome::Refused(r) => Self::Refused {
                reason: RefusalReasonName::from(r).as_str().to_string(),
            },
            CommandOutcome::FaultAborted(f) => Self::FaultAborted {
                fault: FaultCodeName::from(f).as_str().to_string(),
            },
        }
    }
}

/// JSON representation of an [`AlertEvent`].
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlertEventDto {
    /// Vehicle controller reported a fault condition.
    Fault {
        /// A [`FaultCodeName`]; a string so a newer name never breaks an older client.
        fault: String,
    },
    /// Starter battery voltage dropped below the warning threshold.
    LowBatteryWarning {
        /// Measured battery voltage in millivolts.
        vbat_mv: u16,
    },
    /// Remote-start run timer expired normally.
    RemoteStartExpired,
    /// Over-the-air firmware update completed.
    OtaCompleted {
        /// Newly activated firmware version.
        firmware_version: u32,
    },
    /// Engine coolant reached the cabin warm-up target temperature.
    WarmupReady {
        /// Measured coolant temperature in degrees Celsius.
        coolant_c: i16,
    },
    /// Vehicle was parked (gear in Park or key-off).
    Parked {
        /// A [`ParkSourceName`]: `"KeyOff"` or `"GearPark"`.
        source: String,
        /// Newest GNSS fix seen during the drive, if any.
        last_fix: Option<GpsFixDto>,
        /// Fuel level in 0.5% units (`None` when unknown).
        fuel_pct_x2: Option<u8>,
        /// Odometer in km (`None` when unknown).
        odometer_km: Option<u32>,
    },
    /// A refuel was detected at the start of a drive.
    RefuelDetected {
        /// Fuel level before refuel in 0.5% units.
        pct_before_x2: u8,
        /// Fuel level after refuel in 0.5% units.
        pct_after_x2: u8,
        /// Last parked fix, if any.
        location: Option<GpsFixDto>,
    },
}

/// JSON representation of a [`rstart_proto::GpsFix`].
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct GpsFixDto {
    /// Latitude in degrees times 1e7.
    pub lat_e7: i32,
    /// Longitude in degrees times 1e7.
    pub lon_e7: i32,
    /// Horizontal accuracy in meters.
    pub accuracy_m: u16,
    /// Age of the fix in seconds.
    pub age_s: u16,
}

impl From<rstart_proto::GpsFix> for GpsFixDto {
    fn from(f: rstart_proto::GpsFix) -> Self {
        Self {
            lat_e7: f.lat_e7,
            lon_e7: f.lon_e7,
            accuracy_m: f.accuracy_m,
            age_s: f.age_s,
        }
    }
}

impl From<AlertEvent> for AlertEventDto {
    fn from(a: AlertEvent) -> Self {
        match a {
            AlertEvent::Fault(f) => Self::Fault {
                fault: FaultCodeName::from(f).as_str().to_string(),
            },
            AlertEvent::LowBatteryWarning { vbat_mv } => Self::LowBatteryWarning { vbat_mv },
            AlertEvent::RemoteStartExpired => Self::RemoteStartExpired,
            AlertEvent::OtaCompleted { firmware_version } => {
                Self::OtaCompleted { firmware_version }
            }
            AlertEvent::WarmupReady { coolant_c } => Self::WarmupReady { coolant_c },
            AlertEvent::Parked {
                source,
                last_fix,
                fuel_pct_x2,
                odometer_km,
            } => Self::Parked {
                source: ParkSourceName::from(source).as_str().to_string(),
                last_fix: last_fix.map(Into::into),
                fuel_pct_x2: (fuel_pct_x2 != 0xFF).then_some(fuel_pct_x2),
                odometer_km: (odometer_km != 0).then_some(odometer_km),
            },
            AlertEvent::RefuelDetected {
                pct_before_x2,
                pct_after_x2,
                location,
            } => Self::RefuelDetected {
                pct_before_x2,
                pct_after_x2,
                location: location.map(Into::into),
            },
        }
    }
}

/// JSON frame pushed over `/v1/devices/{device_id}/ws`.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEventDto {
    /// Live telemetry update.
    Telemetry {
        /// Hex-encoded 8-byte vehicle controller identifier.
        device_id: String,
        /// Latest telemetry snapshot.
        snapshot: TelemetrySnapshotDto,
    },
    /// Live alert notification.
    Alert {
        /// Hex-encoded 8-byte vehicle controller identifier.
        device_id: String,
        /// Alert event payload.
        alert: AlertEventDto,
        /// Telemetry snapshot captured when the alert fired.
        snapshot: TelemetrySnapshotDto,
        /// When the car raised the alert (Unix seconds); `null` when the relay cannot place it
        /// in time. Absent in frames from relays older than this field.
        raised_unix: Option<u64>,
    },
    /// A trip was received, costed and stored.
    TripRecorded {
        /// Hex-encoded 8-byte vehicle controller identifier.
        device_id: String,
        /// The stored trip.
        trip: TripEntry,
    },
    /// A fill-up was detected and stored.
    RefuelDetected {
        /// Hex-encoded 8-byte vehicle controller identifier.
        device_id: String,
        /// The stored fill-up (not yet corrected).
        refuel: RefuelView,
    },
    /// New NSERB prices were stored.
    PricesUpdated {
        /// Current prices (history omitted).
        prices: FuelPricesDto,
    },
    /// Something the operator should look at, such as a failed price scrape.
    OperatorAlert {
        /// Human-readable description.
        message: String,
    },
}

/// Declares a fieldless name enum mirroring a firmware enum variant for variant, with an
/// exhaustive `From` conversion (no wildcard arm, so a new firmware variant fails to compile
/// here until it is named) and `as_str`, which returns the variant name.
macro_rules! name_enum {
    ($(#[$meta:meta])* $name:ident from $src:ident { $($(#[$vmeta:meta])* $variant:ident,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl From<$src> for $name {
            fn from(v: $src) -> Self {
                match v {
                    $($src::$variant => Self::$variant,)+
                }
            }
        }

        impl $name {
            /// The name as sent in JSON.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant),)+
                }
            }
        }
    };
}

name_enum! {
    /// Name of a [`RefusalReason`], as sent in `CommandOutcomeDto::Refused::reason`.
    RefusalReasonName from RefusalReason {
        /// Brake pedal pressed.
        BrakePressed,
        /// Car is being driven.
        AlreadyDriving,
        /// A remote run is already active.
        AlreadyRemoteRunning,
        /// Battery below the start threshold.
        LowBatteryLockout,
        /// Post-fault cooldown.
        CooldownActive,
        /// Counter replayed or stale.
        ReplayOrStaleCounter,
        /// Challenge nonce expired or unknown.
        ExpiredOrUnknownNonce,
        /// Signature failed verification.
        InvalidSignature,
        /// Car state does not allow an OTA update.
        OtaUnsafeState,
        /// OTA version not newer than the running firmware.
        OtaDowngradeRejected,
        /// Fuel below the start threshold.
        LowFuelLockout,
        /// Run already at its maximum length.
        RunLimitReached,
        /// Car is not parked.
        NotParked,
        /// Argument out of range.
        InvalidArgument,
        /// No remote run is active.
        NotRunning,
        /// Car is awake (key on or inside its key-off window).
        CarAwake,
        /// A hardware fault is latched.
        FaultLatched,
        /// No fuel reading has been taken yet.
        FuelUnknown,
        /// The fob press queue is full.
        Busy,
    }
}

name_enum! {
    /// Name of a [`FaultCode`], as sent in fault fields.
    FaultCodeName from FaultCode {
        /// Brake pressed during a remote run without takeover.
        UnauthorizedBrakeAbort,
        /// Engine stalled during a remote run.
        MidRunStall,
        /// Cranking ended without engine RPM.
        CrankFailedNoRpm,
        /// I/O expander bus fault.
        ExpanderBusFault,
        /// Vehicle CAN bus fault.
        CanBusFault,
        /// OTA image failed verification.
        OtaVerifyFailed,
        /// Bootloader rolled back to the previous firmware.
        OtaRolledBack,
        /// Run ended on critically low fuel.
        LowFuelCutoff,
        /// START wire high with the START output off.
        StartStuck,
        /// START wire did not go high when commanded.
        StartSenseFault,
        /// Heartbeat or KILL self-test failed.
        FailSafeSelfTestFailed,
        /// Engine still reports RPM after KILL.
        EngineStillRunning,
        /// A drive stopped with no brake edge seen.
        BrakeSenseFault,
        /// Start abandoned because the car was awake (not latched).
        StartAbandonedCarAwake,
    }
}

name_enum! {
    /// Name of a [`LockState`], as sent in the snapshot's `lock_state`.
    LockStateName from LockState {
        /// Not known yet.
        Unknown,
        /// Doors locked.
        Locked,
        /// Doors unlocked.
        Unlocked,
    }
}

name_enum! {
    /// Name of a [`ParkSource`], as sent in the `parked` alert's `source`.
    ParkSourceName from ParkSource {
        /// Driving to parked at key-off.
        KeyOff,
        /// Gear selector reported Park.
        GearPark,
    }
}
