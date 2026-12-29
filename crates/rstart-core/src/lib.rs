//! `rstart-core`: `#![no_std]`, zero-allocation, `#![forbid(unsafe_code)]` hardware-free
//! remote-start logic: fob presses, dual-CAN telemetry, power guardian and OTA. The default CAN
//! profile is for one car.

#![no_std]
#![forbid(unsafe_code)]

pub mod ble_ota;
pub mod ble_window;
pub mod can;
pub mod clock;
pub mod config;
pub mod control;
pub mod drive;
pub mod hal;
mod idle;
mod idle_queue;
pub mod ignition;
pub use idle::IdleTracker;
pub use idle_queue::IdleQueue;
pub mod inputs;
pub mod link;
pub mod live_status;
pub mod net;
pub mod ntc;
pub mod offline_log;
pub mod ota;
mod parked_radio;
pub mod power_gps;
pub mod restarts;
mod session;
pub mod snapshot;
pub mod stop_test;
pub mod storage;
#[cfg(test)]
mod testing;
pub mod trip;
mod uplink;
mod vbat_cal;

pub use ble_ota::{BleOtaEvent, BleOtaSession, CarFacts, BLE_OTA_MAX_FRAME};
pub use ble_window::BleWindowController;
pub use can::VehicleCanState;
pub use clock::{utc_from_cgnsinf, ClockSource, WallClock};
pub use config::{
    CanProfileConfig, GearSignalConfig, IgnitionConfig, NetOtaConfig, NtcConfig, PowerGpsConfig,
    StartMode, CRANK_CAP_LIMIT_MS,
};
pub use drive::{DriveEvents, DriveMonitor};
pub use hal::{
    BleLinkEvent, BleRadio, BootRecord, CanBus, CanBusId, CanFrame, CellularModem, Clock, Csprng,
    EngineView, GnssFix, HalError, HardwareWatchdog, InputSnapshot, OtaStorage, OutputMask,
    RawInputs, RelayOutputs, SafetyInputs, SelfTestFailure,
};
pub use ignition::{
    fob_wait_ms, FobCommand, IgnitionState, IgnitionSupervisor, KillReason, FOB_QUEUE_LEN,
    FOB_START_HOLDOFF_MS,
};
pub use link::{LinkKind, LinkPolicy};
pub use live_status::LiveStatus;
pub use net::{CommandAuthenticator, DataBudgetGovernor, ReconnectBackoff, ResendTimer};
pub use ntc::{cabin_c_x10_from_mv, ntc_resistance_ohm, CabinAction, CabinSensor, NtcError};
pub use offline_log::{
    AlertPushResult, BootAnchor, GapFlag, LogError, MemFlash, MemFlashError, OfflineLog,
};
pub use ota::{ChunkOutcome, OtaManager, OtaState};
pub use parked_radio::{ParkedRadioFacts, ParkedRadioPolicy};
pub use power_gps::{
    distance_meters_e7, BatteryGuardian, BatteryTier, ParkedGpsManager, StoredFix,
};
pub use storage::{
    FlashPersistence, LogSeqState, LogSeqStore, PersistedFix, PersistedFuel, PersistentState,
    StateStore, TripQueue, TripStore, TRIP_QUEUE_CAP,
};
pub use trip::{
    drive_fix_since, gps_fix_from_stored, maf_to_ml, ParkDetector, ParkInputs, RefuelDetector,
    TripEvents, TripInputs, TripSender, TripTracker,
};
pub use vbat_cal::VbatCalibration;
