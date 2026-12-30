//! The simulated car with the module's real main loop in it.

use std::cell::{Ref, RefMut};
use std::net::SocketAddr;
use std::rc::Rc;

use ed25519_dalek::SigningKey;
use rstart_core::clock::BOOT_BASE_MS;
use rstart_core::control::{
    BootParts, CarDrivers, Controller, LinkKeys, Next, Settings, HIBERNATE_SLEEP_S,
};
use rstart_core::inputs::InputFilter;
use rstart_core::{
    BatteryGuardian, Clock, FlashPersistence, IgnitionConfig, IgnitionState, IgnitionSupervisor,
    NtcConfig, OfflineLog, OtaState, OutputMask, PersistedFuel, PersistentState, SafetyInputs,
    StateStore, VbatCalibration, VehicleCanState,
};
use rstart_proto::{x25519_public_from_secret, AlertEvent, OtaBoard, TelemetrySnapshot};

use crate::ble_sim::SimRadio;
use crate::energy::Meter;
use crate::net_sim::{NetSim, SimModem, WallTime, WALL_UNIX};
use crate::plant::{PlantConfig, SimulatedVehiclePlant};
use crate::sim_board::{
    AlertWatch, SharedPlant, SimBoard, SimCan, SimFlash, SimRng, SimSlots, LOG, SEC_STORE,
};
use crate::trace;

pub(crate) const DEVICE_ID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
pub(crate) const DEVICE_PRIV: [u8; 32] = [0x22; 32];
pub(crate) const RELAY_PRIV: [u8; 32] = [0x11; 32];
/// The key of the one Mac that may update the module over Bluetooth.
pub(crate) const MAC_PRIV: [u8; 32] = [0x33; 32];

/// The module's tick period, as in the firmware.
const TICK_MS: u64 = 5;

/// The plant gives the battery's own voltage.
const NO_DIVIDER: (u32, u32) = (0, 1);

/// The version that a new module runs.
const FIRST_VERSION: u32 = 1;

/// Signs the owner's commands.
pub(crate) fn command_key() -> SigningKey {
    SigningKey::from_bytes(&[0x55; 32])
}

/// Signs the images of updates.
pub(crate) fn image_key() -> SigningKey {
    SigningKey::from_bytes(&[0x99; 32])
}

/// The module's keys as the relay knows them.
pub(crate) fn relay_keys() -> LinkKeys {
    LinkKeys {
        device_id: DEVICE_ID,
        device_priv: DEVICE_PRIV,
        relay_pub: x25519_public_from_secret(&RELAY_PRIV),
    }
}

/// What outlives a restart of the module, and what the scenario shares with its drivers.
struct Hardware {
    plant: SharedPlant,
    net: Rc<NetSim>,
    flash: SimFlash,
    slots: SimSlots,
    radio: SimRadio,
    alerts: AlertWatch,
    ignition: IgnitionConfig,
    parked_rest: bool,
}

impl Hardware {
    async fn boot(&self, version: u32, slept_s: Option<u32>) -> Controller<SimBoard> {
        let now_ms = self.plant.now_ms();
        let mut inputs = self.plant.clone();
        // It has read the pins for long enough to know that the brake is released.
        let mut filter = InputFilter::new(NO_DIVIDER, VbatCalibration::new([(None, None); 3]));
        for at_ms in [now_ms - 20, now_ms] {
            filter.update(at_ms, inputs.read_raw());
        }
        let can = self.plant.borrow().config().can_profile;
        Controller::boot(BootParts {
            drivers: CarDrivers {
                outputs: self.plant.clone(),
                inputs,
                filter,
                can: SimCan::new(self.plant.clone()),
                alive: self.plant.clone(),
                clock: self.plant.clone(),
                hooks: self.alerts.clone(),
                tick_ms: TICK_MS,
            },
            modem: SimModem(self.net.clone()),
            keys: self.net.module_keys(),
            radio: self.radio.clone(),
            slots: self.slots.clone(),
            flash: self.flash.clone(),
            rng: SimRng::new(now_ms),
            settings: Settings {
                version,
                board: OtaBoard::LilyGo,
                ota_key: image_key().verifying_key(),
                client_key: command_key().verifying_key(),
                ble_client_pub: x25519_public_from_secret(&MAC_PRIV),
                ignition: self.ignition,
                can,
                ntc: NtcConfig::default_config(),
                state_range: SEC_STORE,
                log_ranges: LOG,
                gnss_timeout_ms: 30_000,
                keepalive_active_ms: 60_000,
                slept_s,
                reduced: false,
                has_cabin_sensor: true,
                parked_rest: self.parked_rest,
            },
        })
        .await
    }
}

/// A car with the module in it, connected to a real relay.
pub struct SimVehicle {
    pub device_id: [u8; 8],
    pub net: Rc<NetSim>,
    pub(crate) controller: Controller<SimBoard>,
    hardware: Hardware,
    version: u32,
    /// The version in the other slot.
    other_version: u32,
    asleep_until_ms: Option<u64>,
    /// What the boot after the deep sleep is told of it.
    slept_s: u32,
    /// A rest ends then, unless a datagram ends it.
    resting_until_ms: Option<u64>,
    pub(crate) meter: Meter,
}

impl SimVehicle {
    /// Connects a module that was installed a while ago: it has read the fuel level on an earlier
    /// drive (scenario 15 covers a fresh install, which has not).
    pub(crate) async fn connect(
        relay_addr: SocketAddr,
        wall: WallTime,
        plant_config: PlantConfig,
        ignition: IgnitionConfig,
        parked_rest: bool,
    ) -> Self {
        let mut plant = SimulatedVehiclePlant::with_config(plant_config);
        // One clock for the car and the module.
        plant.time_ms = BOOT_BASE_MS;
        let fuel_pct_x2 = (u16::from(plant.fuel_raw_u8) * 200 / 255) as u8;
        let plant = SharedPlant::new(plant);
        let net = NetSim::new(plant.clone(), wall, relay_addr, relay_keys()).await;
        let net = Rc::new(net);
        let hardware = Hardware {
            net: net.clone(),
            flash: SimFlash::new(plant.clone()),
            slots: SimSlots::new(plant.clone()),
            radio: SimRadio::default(),
            alerts: AlertWatch::new(plant.clone()),
            ignition,
            parked_rest,
            plant,
        };
        let saved = PersistentState {
            alert_epoch: 1,
            cached_fuel: Some(PersistedFuel {
                fuel_pct_x2,
                unix_s: WALL_UNIX,
            }),
            ..PersistentState::default()
        };
        let mut store = FlashPersistence::new(hardware.flash.clone(), SEC_STORE);
        store.save(&saved).await.expect("a saved state");

        let mut vehicle = Self {
            device_id: DEVICE_ID,
            net,
            controller: Box::pin(hardware.boot(FIRST_VERSION, None)).await,
            hardware,
            version: FIRST_VERSION,
            other_version: FIRST_VERSION,
            asleep_until_ms: None,
            slept_s: 0,
            resting_until_ms: None,
            meter: Meter::default(),
        };
        vehicle.pass().await;
        assert!(
            vehicle.controller.link().is_up(),
            "a session with the relay"
        );
        vehicle.take_answers().await;
        vehicle
    }

    /// The module starts again: only its flash is left.
    pub(crate) async fn reboot(&mut self) {
        self.boot(None).await;
    }

    /// The module starts with the image in the other slot, which has yet to prove itself.
    pub(crate) async fn boot_new_image(&mut self, version: u32) {
        self.other_version = std::mem::replace(&mut self.version, version);
        self.hardware.slots.select_new_image();
        self.reboot().await;
    }

    async fn boot(&mut self, slept_s: Option<u32>) {
        self.hardware.radio = SimRadio::default();
        self.controller = Box::pin(self.hardware.boot(self.version, slept_s)).await;
    }

    /// One pass of the module's main loop, and what the hardware does after it.
    async fn pass(&mut self) {
        if let Some(until_ms) = self.asleep_until_ms {
            if self.now_ms() < until_ms {
                return;
            }
            self.asleep_until_ms = None;
            self.boot(Some(self.slept_s)).await;
        }
        if let Some(until_ms) = self.resting_until_ms {
            if self.now_ms() < until_ms && !self.net.announces_datagram() {
                return;
            }
            self.resting_until_ms = None;
        }
        let next = self.controller.pass().await;
        trace::state(self.now_ms(), self.sup().state());
        match next {
            Next::Again => {}
            Next::Rest { max_ms } => {
                self.hardware.plant.check_rest();
                self.resting_until_ms = Some(self.now_ms() + max_ms);
            }
            Next::Restart(_) => match self.ota_state() {
                OtaState::Staged { version } => self.boot_new_image(version).await,
                OtaState::RolledBack => {
                    std::mem::swap(&mut self.version, &mut self.other_version);
                    self.reboot().await;
                }
                _ => self.reboot().await,
            },
            Next::Sleep { save_age_s } => {
                self.slept_s = save_age_s + HIBERNATE_SLEEP_S;
                self.asleep_until_ms = Some(self.now_ms() + u64::from(HIBERNATE_SLEEP_S) * 1_000);
            }
        }
    }

    /// Step size used by [`Self::tick`]: fine while anything is happening (a session, an
    /// engine, powered CAN, relay outputs, a brake pedal the filter does not believe yet),
    /// coarse while the car sits idle and parked. A module that may rest is awake only for a
    /// moment then, so that is always fine.
    fn step_ms(&self) -> u64 {
        if let Some(until_ms) = self.resting_until_ms {
            return until_ms.saturating_sub(self.now_ms()).max(1);
        }
        let plant = self.plant();
        let busy = self.sup().state() != IgnitionState::Parked
            || self.can().can_powered
            || plant.rpm > 0
            || plant.pcm_powered()
            || plant.key_cranking
            || plant.brake_pressed != self.controller.car.state.snap.brake
            || plant.outputs != OutputMask::NONE
            || self.sup().fob_busy()
            || self.hardware.parked_rest;
        if busy {
            10
        } else {
            1_000
        }
    }

    /// Advances simulated time by `dt_ms`, in sub-steps of at most 10 ms while the car is
    /// active (1 s while idle and parked), and returns the first alert raised.
    pub async fn tick(&mut self, dt_ms: u64) -> Option<AlertEvent> {
        let before = self.alert_log().len();
        let mut remaining = dt_ms;
        while remaining > 0 {
            let step = remaining.min(self.step_ms());
            let (began_ms, can_on) = (self.now_ms(), self.can().can_powered);
            self.hardware.plant.step(step);
            if self.is_resting() {
                self.hardware.plant.check_rest();
                self.meter.add_asleep(step);
            } else if self.is_asleep() {
                self.meter.add_hibernating(step);
            } else {
                self.meter.add_awake(step, can_on);
            }
            Box::pin(self.pass()).await;
            // A pass can take time as well.
            let pass_ms = self.now_ms() - began_ms - step;
            self.meter.add_awake(pass_ms, can_on);
            remaining -= step;
        }
        let first = self.alert_log().get(before).copied();
        first
    }

    /// Ticks in 10 ms steps until `cond` holds or `max_ms` has passed; returns whether it held.
    pub(crate) async fn run_until(
        &mut self,
        max_ms: u64,
        mut cond: impl FnMut(&SimVehicle) -> bool,
    ) -> bool {
        let mut waited = 0;
        while waited < max_ms {
            if cond(self) {
                return true;
            }
            self.tick(10).await;
            waited += 10;
        }
        cond(self)
    }

    /// Ticks until the module has handled every answer of the relay. Without a session it reads
    /// none, and the next handshake replaces what waits.
    pub(crate) async fn take_answers(&mut self) {
        while self.controller.link().is_up() && self.net.has_datagram() {
            self.tick(10).await;
        }
    }

    /// Moves the time on without anything happening in the car or the module.
    pub(crate) fn skip_ms(&mut self, ms: u64) {
        self.plant_mut().time_ms += ms;
    }

    /// The simulated car.
    pub fn plant(&self) -> Ref<'_, SimulatedVehiclePlant> {
        self.hardware.plant.borrow()
    }

    /// The simulated car, to change something in it.
    pub fn plant_mut(&mut self) -> RefMut<'_, SimulatedVehiclePlant> {
        self.hardware.plant.borrow_mut()
    }

    /// The time, for the car and for the module.
    pub fn now_ms(&self) -> u64 {
        self.hardware.plant.now_ms()
    }

    /// Every alert that the module has raised, in order.
    pub fn alert_log(&self) -> Ref<'_, Vec<AlertEvent>> {
        self.hardware.alerts.alerts()
    }

    /// The module's ignition supervisor.
    pub fn sup(&self) -> &IgnitionSupervisor {
        &self.controller.car.state.supervisor
    }

    /// What the module knows from the CAN buses.
    pub(crate) fn can(&self) -> &VehicleCanState {
        &self.controller.car.state.can
    }

    pub(crate) fn battery(&self) -> &BatteryGuardian {
        self.controller.battery()
    }

    /// The module's offline log.
    pub(crate) fn log(&self) -> &OfflineLog<SimFlash> {
        self.controller.journal().log().expect("an offline log")
    }

    pub(crate) fn ota_state(&self) -> OtaState {
        self.controller.updates().ota.state()
    }

    pub(crate) const fn version(&self) -> u32 {
        self.version
    }

    pub(crate) const fn is_asleep(&self) -> bool {
        self.asleep_until_ms.is_some()
    }

    pub(crate) const fn is_resting(&self) -> bool {
        self.resting_until_ms.is_some()
    }

    pub(crate) const fn slots(&self) -> &SimSlots {
        &self.hardware.slots
    }

    pub(crate) const fn radio(&self) -> &SimRadio {
        &self.hardware.radio
    }

    /// The module's flash.
    pub(crate) fn flash(&self) -> SimFlash {
        self.hardware.flash.clone()
    }

    /// What the module would find after a power loss.
    pub(crate) fn sec_store(&self) -> FlashPersistence<SimFlash> {
        FlashPersistence::new(self.flash(), SEC_STORE)
    }

    pub fn snapshot(&self) -> TelemetrySnapshot {
        self.controller.snapshot()
    }

    /// Whether the Bluetooth update window is open now.
    pub(crate) fn ble_window_open(&mut self) -> bool {
        let now_ms = self.now_ms();
        let engine = self.can().engine_view(now_ms);
        let state = &mut self.controller.car.state;
        state
            .ble_window
            .is_ble_window_open(now_ms, &state.supervisor, &engine)
    }
}
