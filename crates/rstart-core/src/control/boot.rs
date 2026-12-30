//! Loads what the last boot has saved, and puts the [`Controller`] together.

use core::ops::Range;

use ed25519_dalek::VerifyingKey;
use rstart_proto::OtaBoard;

use super::{
    Board, Car, CarDrivers, CarState, Controller, Journal, LinkKeys, RelayLink, Saves, Updates,
};
use crate::hal::{Clock, Csprng};
use crate::restarts::{opens_log, RestartGate};
use crate::snapshot::TelemetryCadence;
use crate::{
    BatteryGuardian, BleOtaSession, CabinSensor, CanProfileConfig, ClockSource,
    CommandAuthenticator, DataBudgetGovernor, DriveMonitor, FlashPersistence, IgnitionConfig,
    IgnitionSupervisor, LiveStatus, NtcConfig, OtaManager, OtaState, ParkedRadioPolicy,
    PersistentState, StateStore, TripQueue, TripSender, TripStore, VehicleCanState, WallClock,
};

/// What differs between modules, builds and boots, but never while one runs.
pub struct Settings {
    pub version: u32,
    /// Only updates for this board are taken.
    pub board: OtaBoard,
    /// Signs the images of updates.
    pub ota_key: VerifyingKey,
    /// Signs the commands.
    pub client_key: VerifyingKey,
    /// The owner's Mac, for updates over Bluetooth.
    pub ble_client_pub: [u8; 32],
    pub ignition: IgnitionConfig,
    pub can: CanProfileConfig,
    /// The cabin sensor's divider and thermistor.
    pub ntc: NtcConfig,
    /// Where [`Saves`] keeps its data in flash.
    pub state_range: Range<u32>,
    /// Where [`Journal`] keeps its alerts, and where its records.
    pub log_ranges: [Range<u32>; 2],
    /// The longest look for satellites.
    pub gnss_timeout_ms: u32,
    /// The longest time between two keepalives while the car is not parked.
    pub keepalive_active_ms: u64,
    /// The length of the deep sleep that this boot has ended. `None` after any other reset.
    pub slept_s: Option<u32>,
    /// Too many crashes in a row: no outputs, CAN or log.
    pub reduced: bool,
    pub has_cabin_sensor: bool,
    /// The module may rest while the car is parked ([`super::Next::Rest`]).
    pub parked_rest: bool,
}

/// What a [`Controller`] is made of.
pub struct BootParts<B: Board> {
    pub drivers: CarDrivers<B>,
    pub modem: B::Modem,
    pub keys: LinkKeys,
    pub radio: B::Radio,
    pub slots: B::Slots,
    pub flash: B::Flash,
    pub rng: B::Rng,
    pub settings: Settings,
}

impl<B: Board> Controller<B> {
    /// Switches nothing on. May write to flash, so no output may be on.
    pub async fn boot(parts: BootParts<B>) -> Self {
        let BootParts {
            drivers,
            modem,
            keys,
            radio,
            slots,
            flash,
            mut rng,
            settings,
        } = parts;
        let boot_ms = drivers.clock.now_ms();

        let mut store = FlashPersistence::new(flash.clone(), settings.state_range.clone());
        let loaded = store.load().await;
        if let Err(e) = loaded {
            // It is not erased: the command counter would go back to 0, and with it every old
            // command would run again.
            B::print(format_args!(
                "state store unreadable ({e:?}): commands refused, nothing saved"
            ));
        }
        let mut state = loaded.unwrap_or_default();
        let wall = restored_wall(&state, settings.slept_s, boot_ms);

        let ota = OtaManager::new(settings.board, settings.version, settings.ota_key);
        let ble = BleOtaSession::new(keys.device_priv, settings.ble_client_pub);
        let updates = Updates::open(ota, slots, ble, radio, boot_ms).await;
        let rolled_back = updates.ota.state() == OtaState::RolledBack;
        if rolled_back {
            B::forget_crashes();
        }

        let can = restored_can(&state, settings.can, &wall);
        let trips = load_trips::<B>(&mut store).await;
        let mut random = [0; 4];
        rng.fill_bytes(&mut random);
        state.begin_boot(u32::from_le_bytes(random));
        state.next_trip_id = trips.next_trip_id(state.next_trip_id);

        let mut supervisor = IgnitionSupervisor::with_config(settings.ignition);
        supervisor.reduced = settings.reduced;
        supervisor.restore_latched_fault(state.latched_fault_code());
        if let Some(code) = supervisor.latched_fault() {
            let tag = state.latched_fault;
            B::print(format_args!(
                "latched fault from before the reboot: {code:?} (stored as {tag:?})"
            ));
        }
        let drive = DriveMonitor::new(settings.can, &state, boot_ms);
        let fuel_dated = wall.is_known();
        let car = Car::new(drivers, CarState::new(supervisor, can, drive, wall, trips));

        let mut budget = DataBudgetGovernor::new(boot_ms);
        let elapsed_s = state
            .budget_elapsed_s
            .saturating_add(settings.slept_s.unwrap_or(0));
        budget.restore(boot_ms, state.budget_used_kb, elapsed_s);
        let battery = if settings.slept_s.is_some() {
            BatteryGuardian::after_hibernation()
        } else {
            BatteryGuardian::new(state.low_battery_lockout)
        };

        let mut saves = Saves::open(state, store, loaded.is_err()).await;
        let log_flash = opens_log(settings.reduced, rolled_back).then_some(flash);
        let log_ranges = settings.log_ranges.clone();
        let journal = Journal::open(log_flash, log_ranges, &car, &mut saves).await;
        // From here on the alert epoch is fixed, and it is in flash before anything uses it.
        let saved = saves.save_at_boot(&car, &mut budget).await;
        let boot_id = saves.state().alert_epoch;
        let saved = if saved.is_ok() { "saved" } else { "not saved" };
        B::print(format_args!("state: alert epoch {boot_id} ({saved})"));

        Self {
            car,
            auth: CommandAuthenticator::new(keys.device_id, settings.client_key),
            link: RelayLink::new(modem, keys, budget),
            journal,
            saves,
            updates,
            battery,
            parked_radio: ParkedRadioPolicy::new(boot_ms, settings.slept_s.is_some()),
            cabin: CabinSensor::new(),
            trip_sender: TripSender::default(),
            live_status: LiveStatus::new(boot_id),
            telemetry: TelemetryCadence::default(),
            restart_gate: RestartGate::default(),
            rng,
            settings,
            boot_ms,
            rested: false,
            fuel_dated,
            cabin_asked_ms: None,
            was_driving: false,
            announced_run: None,
        }
    }
}

/// The time is known only after a deep sleep: it was saved just before. An unknown time was saved
/// as 0, and the clock ignores a time that long ago.
fn restored_wall(state: &PersistentState, slept_s: Option<u32>, now_ms: u64) -> WallClock {
    let mut wall = WallClock::new();
    if let Some(slept_s) = slept_s {
        let unix_s = state.last_unix_s.saturating_add(slept_s);
        wall.set(now_ms, unix_s, ClockSource::Restored);
    }
    wall
}

fn restored_can(
    state: &PersistentState,
    profile: CanProfileConfig,
    wall: &WallClock,
) -> VehicleCanState {
    let mut can = VehicleCanState::with_config(profile);
    can.restore_odometer_and_econ(state.odometer_km, state.l_per_100km_x10);
    if let Some(fuel) = state.cached_fuel {
        // Its age is unknown until the time is known.
        let read_ms = wall.mono_ms_for_unix(fuel.unix_s);
        can.restore_cached_fuel(fuel.fuel_pct_x2, read_ms);
    }
    can
}

async fn load_trips<B: Board>(store: &mut FlashPersistence<B::Flash>) -> TripQueue {
    let mut loaded = store.load_trips().await;
    if loaded.is_err() {
        loaded = store.load_trips().await;
    }
    let left_out = store.undecodable_trips();
    if left_out > 0 {
        B::print(format_args!(
            "trips: {left_out} stored in a form this version cannot read, left out"
        ));
    }
    loaded.unwrap_or_else(|e| {
        B::print(format_args!(
            "trips: store unreadable ({e:?}); left as it is, new trips stay in RAM"
        ));
        TripQueue::new()
    })
}
