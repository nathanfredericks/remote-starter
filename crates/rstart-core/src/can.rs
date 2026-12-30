//! Vehicle-agnostic HS-CAN / MS-CAN decoder, UDS/OBD-II poller, and CAN power-gating.

use rstart_proto::{AlertEvent, LockState};

use crate::clock::WallClock;
use crate::config::CanProfileConfig;
use crate::hal::{CanBus, CanBusId, CanFrame, EngineView, HalError};
use crate::storage::{PersistedFuel, PersistentState};
use crate::trip::MAX_INTEGRATION_STEP_MS;

/// Maximum time (ms) an unanswered OBD/UDS request blocks the next poll.
pub const POLL_RESPONSE_TIMEOUT_MS: u64 = 500;

/// A live fuel reading older than this is replaced by the next sample, not blended with it.
/// Longer than `fuel_poll_interval_ms`, shorter than a fuel stop.
pub const FUEL_BLEND_MAX_AGE_MS: u64 = 90_000;

/// Integrated speed (km/h·ms) that makes one kilometre.
const KMH_MS_PER_KM: u64 = 3_600_000;

/// What the module asks the car for. Each has its own interval.
#[derive(Copy, Clone)]
enum Request {
    Engine,
    Fuel,
    Odometer,
    Coolant,
    Maf,
}

/// An OBD-II Mode 01 request for `pid`.
const fn mode01(pid: u8) -> [u8; 8] {
    [0x02, 0x01, pid, 0, 0, 0, 0, 0]
}

/// A UDS request (service `0x22`) for the value `did`.
const fn uds_read(did: u16) -> [u8; 8] {
    let [high, low] = did.to_be_bytes();
    [0x03, 0x22, high, low, 0, 0, 0, 0]
}

/// Decoded vehicle CAN state and transceiver power-gating controller.
///
/// All CAN arbitration IDs, signal scales, UDS DIDs, OBD-II PIDs, fuel tank capacity,
/// and polling intervals are supplied via [`CanProfileConfig`].
pub struct VehicleCanState {
    config: CanProfileConfig,

    /// Engine RPM from the newest `config.hs_id_rpm` frame or PID `0x0C` reply; `0` once that is
    /// stale (see [`Self::expire_stale`]).
    pub rpm: u16,
    /// Road speed in km/h from the newest PID `0x0D` reply; `0` once that reply is stale.
    pub speed_kmh: u16,
    rpm_updated_ms: Option<u64>,
    /// Monotonic time of the latest valid speed reading.
    pub speed_updated_ms: Option<u64>,
    /// When each [`Request`] was last tried.
    last_request_ms: [Option<u64>; 5],
    next_engine_pid_is_speed: bool,
    /// Monotonic timestamp (ms) of the newest HS-CAN frame of any ID.
    last_hs_rx_ms: Option<u64>,
    /// Monotonic timestamp (ms) up to which the receivers have listened.
    last_listen_ms: Option<u64>,
    /// Monotonic timestamp (ms) of the newest `config.hs_id_key_on` frame.
    last_key_on_rx_ms: Option<u64>,
    charging_since_ms: Option<u64>,
    /// `true` while the alternator counts as charging (asserted after 2 s, released after 5 s low).
    charging: bool,
    charging_low_since_ms: Option<u64>,

    /// Filtered fuel level in `0.5%` units (`0..=200`).
    pub fuel_pct_x2: Option<u8>,
    /// Monotonic timestamp (ms) of the last fuel update. Meaningless while
    /// `fuel_age_known` is `false`.
    pub fuel_updated_ms: u64,
    /// `false` when the fuel level was restored from flash without a usable time.
    pub fuel_age_known: bool,
    /// `true` once `fuel_pct_x2` comes from a live sample (not a restored value).
    fuel_live: bool,
    /// Most recent unfiltered fuel sample in `0.5%` units (used for trip/refuel averaging).
    pub fuel_raw_pct_x2: Option<u8>,
    use_mode01_fallback: bool,

    /// Most recently decoded engine coolant temperature in °C.
    pub coolant_c: Option<i16>,
    /// Configurable coolant temperature warm-up alert threshold in °C.
    pub warmup_threshold_c: i16,
    warmup_alert_fired: bool,

    /// Latest MAF reading in hundredths of g/s (`(256A+B)`), if any.
    pub maf_x100: Option<u32>,
    /// Monotonic timestamp (ms) of the last MAF update.
    pub maf_updated_ms: u64,
    /// Monotonic timestamp (ms) of the outstanding OBD/UDS request, if any.
    pending_request_ms: Option<u64>,

    gear_park: Option<bool>,
    /// Monotonic timestamp (ms) of the frame `gear_park` was decoded from.
    gear_updated_ms: Option<u64>,

    /// Most recently decoded vehicle odometer reading in km.
    pub odometer_km: Option<u32>,
    /// Last live reading, excluding restored dashboard data.
    pub odometer: Option<crate::trip::OdometerSample>,
    /// Rolling fuel economy estimate in tenths of L/100 km.
    pub l_per_100km_x10: u16,
    /// Fuel level at the start of the current economy distance.
    ema_ref_fuel_pct_x2: Option<u8>,
    /// Distance driven since `ema_ref_fuel_pct_x2`, as integrated speed (km/h·ms).
    econ_dist_acc: u64,
    /// Previous speed reply (km/h, ms) for the distance integration.
    econ_prev_speed: Option<(u16, u64)>,

    /// Decoded door-ajar bitmask.
    pub doors_ajar_mask: u8,
    /// Decoded central locking state.
    pub lock_state: LockState,
    /// `true` once at least one door or lock status frame has been received.
    pub doors_valid: bool,
    /// Monotonic timestamp (ms) of the last central-locking status frame, if any.
    lock_updated_ms: Option<u64>,
    /// `true` while `lock_state` was observed during the current CAN power session (the
    /// state is then current: any later lock/unlock would produce a new frame).
    lock_live: bool,
    /// `true` while `lock_state` is only what the module last pressed on its fob.
    lock_from_press: bool,
    /// `true` once the car has woken for that press.
    lock_press_heard: bool,
    /// When the module last did something that wakes the car: a fob press or a session.
    own_wake_ms: u64,

    /// `true` when the CAN transceiver power rail is currently enabled.
    pub can_powered: bool,
    last_activity_ms: u64,
    /// When CAN was last switched on.
    powered_ms: u64,
    /// Since when CAN has been on while parked.
    parked_on_since_ms: Option<u64>,
    /// Start of the parked listen in progress, until a frame arrives or it ends.
    sample_started_ms: Option<u64>,
    /// CAN is on because of a parked listen.
    on_for_listen: bool,
    next_sample_ms: u64,
    parked_sampling: bool,
    /// One parked listen is wanted whatever `parked_sampling` says.
    listen_requested: bool,
}

impl Default for VehicleCanState {
    fn default() -> Self {
        Self::new()
    }
}

impl VehicleCanState {
    /// Creates a new [`VehicleCanState`] with default [`CanProfileConfig`].
    pub const fn new() -> Self {
        Self::with_config(CanProfileConfig::default_config())
    }

    /// Creates a new [`VehicleCanState`] with an explicit [`CanProfileConfig`].
    pub const fn with_config(config: CanProfileConfig) -> Self {
        Self {
            warmup_threshold_c: config.warmup_threshold_c,
            l_per_100km_x10: config.default_l_per_100km_x10,
            config,
            rpm: 0,
            speed_kmh: 0,
            rpm_updated_ms: None,
            speed_updated_ms: None,
            last_request_ms: [None; 5],
            next_engine_pid_is_speed: false,
            last_hs_rx_ms: None,
            last_listen_ms: None,
            last_key_on_rx_ms: None,
            charging_since_ms: None,
            charging: false,
            charging_low_since_ms: None,
            fuel_pct_x2: None,
            fuel_updated_ms: 0,
            fuel_age_known: false,
            fuel_live: false,
            fuel_raw_pct_x2: None,
            use_mode01_fallback: false,
            coolant_c: None,
            warmup_alert_fired: false,
            maf_x100: None,
            maf_updated_ms: 0,
            pending_request_ms: None,
            gear_park: None,
            gear_updated_ms: None,
            odometer_km: None,
            odometer: None,
            ema_ref_fuel_pct_x2: None,
            econ_dist_acc: 0,
            econ_prev_speed: None,
            doors_ajar_mask: 0,
            lock_state: LockState::Unknown,
            doors_valid: false,
            lock_updated_ms: None,
            lock_live: false,
            lock_from_press: false,
            lock_press_heard: false,
            own_wake_ms: 0,
            can_powered: false,
            last_activity_ms: 0,
            powered_ms: 0,
            parked_on_since_ms: None,
            sample_started_ms: None,
            on_for_listen: false,
            next_sample_ms: 0,
            parked_sampling: true,
            listen_requested: false,
        }
    }

    /// Returns the active [`CanProfileConfig`].
    pub const fn config(&self) -> &CanProfileConfig {
        &self.config
    }

    /// Makes the warm-up alert ready for a new remote start: the coolant reading of the last
    /// run is forgotten, since the coolant is read only while a remote start runs.
    pub fn reset_warmup_alert(&mut self) {
        self.warmup_alert_fired = false;
        self.coolant_c = None;
    }

    /// Restores cached odometer and rolling fuel economy across reboot/park.
    ///
    /// When `l_per_100km_x10 == 0` (unset in flash), preserves
    /// `config.default_l_per_100km_x10`.
    pub fn restore_odometer_and_econ(&mut self, odometer_km: Option<u32>, l_per_100km_x10: u16) {
        self.odometer_km = odometer_km;
        self.odometer = None;
        if l_per_100km_x10 > 0 {
            self.l_per_100km_x10 = l_per_100km_x10;
        }
    }

    /// Restores cached fuel state across reboot/park. `updated_ms` is the reading's time on
    /// the monotonic clock, or `None` when its age is unknown (no wall clock yet). The
    /// restored value is not live: the first live sample replaces it.
    pub fn restore_cached_fuel(&mut self, fuel_pct_x2: u8, updated_ms: Option<u64>) {
        self.fuel_pct_x2 = Some(fuel_pct_x2.min(200));
        self.fuel_updated_ms = updated_ms.unwrap_or(0);
        self.fuel_age_known = updated_ms.is_some();
        self.fuel_live = false;
    }

    /// Copies the values restored after a reboot into `saved`.
    pub fn store_into(&self, wall: &WallClock, saved: &mut PersistentState) {
        saved.odometer_km = self.odometer_km;
        saved.l_per_100km_x10 = self.l_per_100km_x10;
        let unix_s = if self.fuel_age_known {
            wall.unix_s(self.fuel_updated_ms).unwrap_or(0)
        } else {
            // Still the restored reading, with the time it was saved with.
            saved.cached_fuel.map_or(0, |f| f.unix_s)
        };
        saved.cached_fuel = self.fuel_pct_x2.map(|fuel_pct_x2| PersistedFuel {
            fuel_pct_x2,
            unix_s,
        });
    }

    /// Re-bases a restored fuel reading's time once the wall clock is known. Ignored (returns
    /// `false`) when there is no fuel value or a live sample has already replaced it.
    pub fn set_fuel_updated_ms(&mut self, updated_ms: u64) -> bool {
        if self.fuel_pct_x2.is_none() || self.fuel_live {
            return false;
        }
        self.fuel_updated_ms = updated_ms;
        self.fuel_age_known = true;
        true
    }

    /// `true` when `fuel_pct_x2` comes from a live sample rather than a restored value.
    pub const fn fuel_is_live(&self) -> bool {
        self.fuel_live
    }

    /// Returns `Some(true)` if the gear selector is in Park, `Some(false)` if in another gear,
    /// or `None` if the gear signal is not configured, has not been received, or has gone
    /// stale (cleared by [`Self::expire_stale`]; [`Self::engine_view`] checks it directly).
    pub const fn gear_is_park(&self) -> Option<bool> {
        self.gear_park
    }

    /// Returns `true` if a new OBD/UDS request may be sent (none outstanding, or the
    /// outstanding one timed out).
    fn can_send_request(&self, now_ms: u64) -> bool {
        match self.pending_request_ms {
            None => true,
            Some(t) => now_ms.saturating_sub(t) >= POLL_RESPONSE_TIMEOUT_MS,
        }
    }

    /// Returns fuel age in minutes relative to `now_ms`, or `u16::MAX` if there is no fuel
    /// value or its age is unknown.
    pub fn fuel_age_min(&self, now_ms: u64) -> u16 {
        if self.fuel_pct_x2.is_none() || !self.fuel_age_known {
            return u16::MAX;
        }
        (now_ms.saturating_sub(self.fuel_updated_ms) / 60_000).min(u16::MAX as u64) as u16
    }

    /// Returns the age of the last central-locking frame in seconds, or `u32::MAX` if none
    /// has been received (same convention as [`Self::fuel_age_min`]).
    pub fn lock_age_s(&self, now_ms: u64) -> u32 {
        match self.lock_updated_ms {
            None => u32::MAX,
            Some(t) => (now_ms.saturating_sub(t) / 1_000).min(u64::from(u32::MAX - 1)) as u32,
        }
    }

    /// `true` when `lock_state` is known and was observed in the current CAN power session,
    /// i.e. it is still being monitored and therefore current. Cleared when CAN powers down.
    pub const fn lock_is_live(&self) -> bool {
        self.lock_live
    }

    /// Takes a press of the module's fob as the lock state until the car says otherwise. A
    /// state the car is reporting now is left alone: it reports the change itself.
    ///
    /// The press is forgotten when the car does not wake within `config.own_wake_window_ms`,
    /// and when it wakes later: every lock, unlock and door movement wakes it.
    pub fn note_lock_press(&mut self, now_ms: u64, state: LockState) {
        self.note_own_wake(now_ms);
        if !self.lock_live {
            self.lock_state = state;
            self.lock_from_press = true;
            self.lock_press_heard = false;
        }
    }

    /// The module is doing something that wakes the car, so a wake says nothing about the locks
    /// for `config.own_wake_window_ms`.
    pub fn note_own_wake(&mut self, now_ms: u64) {
        self.own_wake_ms = now_ms;
    }

    fn in_own_wake_window(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.own_wake_ms) <= self.config.own_wake_window_ms
    }

    /// Forgets the press, because someone may have locked or unlocked the car since.
    pub fn forget_lock_press(&mut self) {
        if core::mem::take(&mut self.lock_from_press) {
            self.lock_state = LockState::Unknown;
        }
    }

    /// `true` while `lock_state` is only what the module last pressed on its fob.
    pub const fn lock_is_from_press(&self) -> bool {
        self.lock_from_press
    }

    /// Processes a received CAN frame from either HS-CAN or MS-CAN.
    pub fn on_frame(&mut self, bus: CanBusId, frame: CanFrame, now_ms: u64) {
        self.last_activity_ms = now_ms;
        // A frame during a parked listen: the bus is awake, the quiet window applies.
        self.sample_started_ms = None;
        if self.in_own_wake_window(now_ms) {
            self.lock_press_heard = true;
        } else {
            self.forget_lock_press();
        }

        let dlc = usize::from(frame.dlc).min(frame.data.len());
        let data = &frame.data[..dlc];

        match bus {
            CanBusId::Hs => {
                self.last_hs_rx_ms = Some(now_ms);
                if let Some(g) = self.config.gear.filter(|g| g.can_id == frame.id) {
                    if let Some(byte) = data.get(usize::from(g.byte_idx)) {
                        self.gear_park = Some((byte & g.mask) == g.park_value);
                        self.gear_updated_ms = Some(now_ms);
                    }
                }
                if frame.id == self.config.hs_id_key_on {
                    self.last_key_on_rx_ms = Some(now_ms);
                }
                if self.config.hs_id_rpm == Some(frame.id) && dlc >= 2 {
                    self.update_rpm([data[0], data[1]], now_ms);
                }
                if self.config.hs_id_odometer == Some(frame.id) && dlc >= 3 {
                    let odo =
                        (u32::from(data[0]) << 16) | (u32::from(data[1]) << 8) | u32::from(data[2]);
                    self.update_odometer(odo, false, now_ms);
                } else if self.config.hs_id_ipc_resp == Some(frame.id) && dlc >= 4 {
                    self.pending_request_ms = None;
                    let did = u16::from_be_bytes([data[2], data[3]]);
                    if data[1] == 0x62 && did == self.config.uds_odometer_did && dlc >= 7 {
                        let raw = (u32::from(data[4]) << 16)
                            | (u32::from(data[5]) << 8)
                            | u32::from(data[6]);
                        self.update_odometer(raw, self.config.uds_odometer_tenths, now_ms);
                    } else if data[1] == 0x62 && did == self.config.uds_fuel_did && dlc >= 5 {
                        self.update_fuel_raw(data[4], now_ms);
                    }
                } else if self.config.hs_id_uds_resp == Some(frame.id) && dlc >= 4 {
                    self.pending_request_ms = None;
                    if dlc >= 5
                        && data[1] == 0x62
                        && u16::from_be_bytes([data[2], data[3]]) == self.config.uds_fuel_did
                    {
                        self.use_mode01_fallback = false;
                        self.update_fuel_raw(data[4], now_ms);
                    } else if data[1] == 0x7F && data[2] == 0x22 {
                        // Negative response to UDS 0x22 -> fall back to OBD-II Mode 01.
                        self.use_mode01_fallback = true;
                    } else if dlc >= 5 && data[1] == 0x41 && data[2] == self.config.obd_rpm_pid {
                        self.update_rpm([data[3], data[4]], now_ms);
                    } else if data[1] == 0x41 && data[2] == self.config.obd_speed_pid {
                        self.integrate_econ_distance(now_ms);
                        self.speed_kmh = u16::from(data[3]);
                        self.econ_prev_speed = Some((self.speed_kmh, now_ms));
                        self.speed_updated_ms = Some(now_ms);
                    } else if data[1] == 0x41 && data[2] == self.config.obd_fuel_pid {
                        self.update_fuel_raw(data[3], now_ms);
                    } else if data[1] == 0x41 && data[2] == self.config.obd_coolant_pid {
                        self.coolant_c = Some(i16::from(data[3]) - 40);
                    } else if dlc >= 5 && data[1] == 0x41 && data[2] == self.config.obd_maf_pid {
                        self.maf_x100 = Some(u32::from(u16::from_be_bytes([data[3], data[4]])));
                        self.maf_updated_ms = now_ms;
                    }
                }
            }
            CanBusId::Ms => {
                if self.config.ms_id_fuel == Some(frame.id) && dlc >= 1 {
                    self.update_fuel_raw(data[0], now_ms);
                } else if self.config.ms_id_doors == Some(frame.id) {
                    if self.config.doors_byte_idx < dlc {
                        let raw = data[self.config.doors_byte_idx];
                        self.doors_ajar_mask = self
                            .config
                            .door_bits
                            .iter()
                            .enumerate()
                            .filter(|(_, bit)| raw & **bit != 0)
                            .fold(0, |mask, (i, _)| mask | (1 << i));
                        self.doors_valid = true;
                    }
                } else if self.config.ms_id_locks == Some(frame.id)
                    && self.config.locks_byte_idx < dlc
                {
                    let val = data[self.config.locks_byte_idx] & self.config.locks_bitmask;
                    self.lock_state = if val == self.config.locks_locked_val {
                        LockState::Locked
                    } else if val == self.config.locks_unlocked_val {
                        LockState::Unlocked
                    } else {
                        LockState::Unknown
                    };
                    self.lock_updated_ms = Some(now_ms);
                    self.lock_live = self.lock_state != LockState::Unknown;
                    self.lock_from_press = false;
                    self.doors_valid = true;
                }
            }
        }
    }

    /// Zeroes `rpm` and `speed_kmh`, and forgets the gear, once their readings are older than
    /// `config.engine_fresh_ms`. Call once per supervisory tick.
    pub fn expire_stale(&mut self, now_ms: u64) {
        let fresh = self.config.engine_fresh_ms;
        if self
            .rpm_updated_ms
            .is_none_or(|t| now_ms.saturating_sub(t) > fresh)
        {
            self.rpm = 0;
            self.rpm_updated_ms = None;
        }
        if self
            .speed_updated_ms
            .is_none_or(|t| now_ms.saturating_sub(t) > fresh)
        {
            self.speed_kmh = 0;
            self.speed_updated_ms = None;
        }
        if self
            .gear_updated_ms
            .is_none_or(|t| now_ms.saturating_sub(t) > fresh)
        {
            self.gear_park = None;
            self.gear_updated_ms = None;
        }
        // Without the parked listen nobody would have heard the car wake.
        let listens = self.config.can_parked_sample_interval_ms > 0;
        if listens && !self.lock_press_heard && !self.in_own_wake_window(now_ms) {
            self.forget_lock_press();
        }
    }

    /// Fresh engine readings for the ignition supervisor (`None` = no fresh reply).
    pub fn engine_view(&self, now_ms: u64) -> EngineView {
        let fresh = self.config.engine_fresh_ms;
        let is_fresh = |t: Option<u64>| t.is_some_and(|t| now_ms.saturating_sub(t) <= fresh);
        EngineView {
            rpm: is_fresh(self.rpm_updated_ms).then_some(self.rpm),
            speed_kmh: is_fresh(self.speed_updated_ms).then_some(self.speed_kmh),
            last_hs_rx_ms: self.last_hs_rx_ms,
            last_listen_ms: self.last_listen_ms,
            gear_is_park: self.gear_park.filter(|_| is_fresh(self.gear_updated_ms)),
            key_off: is_fresh(self.last_hs_rx_ms) && !is_fresh(self.last_key_on_rx_ms),
        }
    }

    /// Tracks the alternator: returns `true` once `vbat_mv` has been at or above
    /// `config.vbat_charging_mv` for 2 s. A battery charger gives the same voltage, so this
    /// alone neither powers CAN nor allows a request (see [`Self::key_drive_likely`]). Once
    /// true it
    /// stays true until the voltage has been below the threshold for 5 s in a row, so a
    /// short dip (a heavy load, a cold idle) does not end a key drive.
    pub fn update_charging(&mut self, now_ms: u64, vbat_mv: u16) -> bool {
        if vbat_mv >= self.config.vbat_charging_mv {
            self.charging_low_since_ms = None;
            let since = *self.charging_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(since) >= 2_000 {
                self.charging = true;
            }
        } else {
            self.charging_since_ms = None;
            if self.charging {
                let low = *self.charging_low_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(low) >= 5_000 {
                    self.charging = false;
                    self.charging_low_since_ms = None;
                }
            }
        }
        self.charging
    }

    /// The owner is probably driving on the key, so engine requests are allowed while parked:
    /// the voltage shows charging and the PCM's key-on frame is fresh. The frame proves the
    /// bus is awake already, so a charger on a sleeping car never makes the module transmit.
    pub fn key_drive_likely(&self, now_ms: u64) -> bool {
        self.charging
            && self
                .last_key_on_rx_ms
                .is_some_and(|t| now_ms.saturating_sub(t) <= self.config.engine_fresh_ms)
    }

    /// Sends the Mode 01 engine requests, alternating PID `0x0C` (RPM) and `0x0D` (speed),
    /// every `config.engine_poll_interval_ms` while `wanted` and CAN is powered.
    ///
    /// `wanted` is the caller's decision: a session with `RUN` on, a key drive, or
    /// [`Self::key_drive_likely`]. Nothing is sent on a sleeping bus outside a session, so the
    /// module never wakes the car or keeps it awake by itself.
    pub async fn maybe_poll_engine<C: CanBus>(
        &mut self,
        now_ms: u64,
        wanted: bool,
        can: &mut C,
    ) -> Result<bool, HalError> {
        if !wanted {
            return Ok(false);
        }
        let pid = if self.next_engine_pid_is_speed {
            self.config.obd_speed_pid
        } else {
            self.config.obd_rpm_pid
        };
        let sent = self
            .request(now_ms, Request::Engine, mode01(pid), can)
            .await?;
        self.next_engine_pid_is_speed ^= sent;
        Ok(sent)
    }

    /// Asks for the fuel level every `config.fuel_poll_interval_ms`, ONLY when
    /// `rpm > config.can_tx_min_rpm`.
    pub async fn maybe_poll_fuel<C: CanBus>(
        &mut self,
        now_ms: u64,
        can: &mut C,
    ) -> Result<bool, HalError> {
        if self.rpm <= self.config.can_tx_min_rpm {
            return Ok(false);
        }
        let data = if self.use_mode01_fallback {
            mode01(self.config.obd_fuel_pid)
        } else {
            uds_read(self.config.uds_fuel_did)
        };
        self.request(now_ms, Request::Fuel, data, can).await
    }

    /// Asks the instrument cluster for the odometer (UDS `0x22`, `config.uds_odometer_did`)
    /// every `config.odometer_poll_interval_ms`, ONLY when `rpm > config.can_tx_min_rpm`. A
    /// refusal changes nothing: the cluster may only be busy, or it answered a scan tool.
    pub async fn maybe_poll_odometer<C: CanBus>(
        &mut self,
        now_ms: u64,
        can: &mut C,
    ) -> Result<bool, HalError> {
        if self.rpm <= self.config.can_tx_min_rpm {
            return Ok(false);
        }
        let data = uds_read(self.config.uds_odometer_did);
        self.request(now_ms, Request::Odometer, data, can).await
    }

    /// Asks for the coolant temperature every `config.coolant_poll_interval_ms`, ONLY while
    /// `is_remote_running && rpm > config.can_tx_min_rpm`.
    pub async fn maybe_poll_coolant<C: CanBus>(
        &mut self,
        now_ms: u64,
        is_remote_running: bool,
        can: &mut C,
    ) -> Result<bool, HalError> {
        if !is_remote_running || self.rpm <= self.config.can_tx_min_rpm {
            return Ok(false);
        }
        let data = mode01(self.config.obd_coolant_pid);
        self.request(now_ms, Request::Coolant, data, can).await
    }

    /// Asks for the air flow every `config.maf_poll_interval_ms`, ONLY when
    /// `rpm > config.can_tx_min_rpm`. Call after the fuel, coolant and odometer polls so they
    /// take priority when several are due.
    pub async fn maybe_poll_maf<C: CanBus>(
        &mut self,
        now_ms: u64,
        can: &mut C,
    ) -> Result<bool, HalError> {
        if self.rpm <= self.config.can_tx_min_rpm {
            return Ok(false);
        }
        let data = mode01(self.config.obd_maf_pid);
        self.request(now_ms, Request::Maf, data, can).await
    }

    /// Sends `data` once the request's interval has passed, while CAN is powered, the car model
    /// has an address for it, and no other request waits for its answer. `true` if it was sent.
    async fn request<C: CanBus>(
        &mut self,
        now_ms: u64,
        request: Request,
        data: [u8; 8],
        can: &mut C,
    ) -> Result<bool, HalError> {
        let cfg = &self.config;
        let (id, interval_ms) = match request {
            Request::Engine => (cfg.hs_id_uds_req, cfg.engine_poll_interval_ms),
            Request::Fuel => (cfg.hs_id_uds_req, cfg.fuel_poll_interval_ms),
            Request::Odometer => (cfg.hs_id_ipc_req, cfg.odometer_poll_interval_ms),
            Request::Coolant => (cfg.hs_id_uds_req, cfg.coolant_poll_interval_ms),
            Request::Maf => (cfg.hs_id_uds_req, cfg.maf_poll_interval_ms),
        };
        let Some(id) = id else {
            return Ok(false);
        };
        let last_ms = self.last_request_ms[request as usize];
        let due = last_ms.is_none_or(|t| now_ms.saturating_sub(t) >= interval_ms);
        if !due || !self.can_powered || !self.can_send_request(now_ms) {
            return Ok(false);
        }
        // A failed request waits too: without an acknowledgement each one takes 20 ms.
        self.last_request_ms[request as usize] = Some(now_ms);
        can.send_hs_uds(id, data).await?;
        self.pending_request_ms = Some(now_ms);
        Ok(true)
    }

    /// Fires `Some(AlertEvent::WarmupReady { coolant_c })` once per remote-run session
    /// when `coolant_c >= warmup_threshold_c`.
    pub fn check_warmup_alert(&mut self, is_remote_running: bool) -> Option<AlertEvent> {
        if !is_remote_running || self.warmup_alert_fired {
            return None;
        }
        let coolant_c = self.coolant_c?;
        if coolant_c >= self.warmup_threshold_c {
            self.warmup_alert_fired = true;
            return Some(AlertEvent::WarmupReady { coolant_c });
        }
        None
    }

    /// Estimates the remaining range (km) from `fuel_pct_x2`, `config.tank_capacity_l_x10` and
    /// `l_per_100km_x10`.
    pub fn range_km(&self) -> Option<u16> {
        let fuel_x2 = self.fuel_pct_x2?;
        if self.l_per_100km_x10 == 0 {
            return None;
        }
        let km = (u32::from(fuel_x2) * self.config.tank_capacity_l_x10 * 100)
            / (200 * u32::from(self.l_per_100km_x10));
        Some(km.min(u32::from(u16::MAX)) as u16)
    }

    /// Manages CAN power:
    /// - ON whenever `keep_on` (not parked).
    /// - Otherwise it stays on while frames are present and is switched OFF once neither
    ///   bus has carried a frame for `config.can_quiet_poweroff_ms` (the quiet window), so
    ///   lock and door changes made after parking are still seen until the car sleeps. After a
    ///   parked listen the window is `config.can_quiet_after_listen_ms`. It is switched OFF in
    ///   any case after `config.can_parked_on_max_ms`.
    /// - Once off, it is powered for `config.can_parked_sample_ms` every
    ///   `config.can_parked_sample_interval_ms` (the parked listen), and stays on if a
    ///   frame arrives, so a change made while the car slept is seen too. A lock press that the
    ///   car has not answered yet is listened for even while the parked listen is stopped.
    pub async fn update_power<C: CanBus>(
        &mut self,
        now_ms: u64,
        keep_on: bool,
        can: &mut C,
    ) -> Result<(), HalError> {
        let interval = self.config.can_parked_sample_interval_ms;
        if self.can_powered
            && now_ms.saturating_sub(self.powered_ms) >= self.config.can_parked_sample_ms
        {
            self.last_listen_ms = Some(now_ms);
        }
        if keep_on {
            self.parked_on_since_ms = None;
            self.sample_started_ms = None;
            self.on_for_listen = false;
            if !self.can_powered {
                can.set_power(true).await?;
                self.can_powered = true;
                self.powered_ms = now_ms;
                self.last_activity_ms = now_ms;
            }
        } else if self.can_powered {
            let parked_on_since = *self.parked_on_since_ms.get_or_insert(now_ms);
            let too_long =
                now_ms.saturating_sub(parked_on_since) >= self.config.can_parked_on_max_ms;
            let quiet_window_ms = if self.on_for_listen {
                self.config.can_quiet_after_listen_ms
            } else {
                self.config.can_quiet_poweroff_ms
            };
            let quiet = match self.sample_started_ms {
                Some(started) => now_ms.saturating_sub(started) >= self.config.can_parked_sample_ms,
                None => now_ms.saturating_sub(self.last_activity_ms) >= quiet_window_ms,
            };
            if quiet || too_long {
                can.set_power(false).await?;
                self.can_powered = false;
                self.lock_live = false;
                self.parked_on_since_ms = None;
                self.sample_started_ms = None;
                if !quiet && self.last_hs_rx_ms.is_some_and(|t| t >= parked_on_since) {
                    // Cut off while the engine bus may be talking: nothing says that it is quiet.
                    self.last_listen_ms = None;
                }
                self.next_sample_ms = now_ms.saturating_add(interval);
            }
        } else if (self.parked_sampling
            || self.charging
            || self.listen_requested
            || (self.lock_from_press && !self.lock_press_heard))
            && interval > 0
            && now_ms >= self.next_sample_ms
        {
            // Schedule first, so a failed power-up is retried one interval later.
            self.next_sample_ms = now_ms.saturating_add(interval);
            can.set_power(true).await?;
            self.listen_requested = false;
            self.can_powered = true;
            self.powered_ms = now_ms;
            self.last_activity_ms = now_ms;
            self.sample_started_ms = Some(now_ms);
            self.on_for_listen = true;
        }
        Ok(())
    }

    /// Takes one parked listen at once, also while the periodic ones are stopped: a command is
    /// coming that needs to know whether the bus is quiet.
    pub fn listen_now(&mut self) {
        if !self.can_powered {
            self.listen_requested = true;
            self.next_sample_ms = 0;
        }
    }

    /// Allows or stops the parked listen. It runs in any case while the voltage shows charging,
    /// so a key start on a weak battery is noticed.
    pub fn set_parked_sampling(&mut self, enabled: bool) {
        self.parked_sampling = enabled;
    }

    /// `quarter_rpm` is big-endian.
    fn update_rpm(&mut self, quarter_rpm: [u8; 2], now_ms: u64) {
        self.rpm = u16::from_be_bytes(quarter_rpm) / 4;
        self.rpm_updated_ms = Some(now_ms);
    }

    fn update_odometer(&mut self, raw: u32, tenths: bool, now_ms: u64) {
        let sample = crate::trip::OdometerSample {
            raw,
            tenths,
            at_ms: now_ms,
        };
        self.odometer_km = Some(sample.km());
        self.odometer = Some(sample);
    }

    /// Adds the distance since the previous speed reply (previous speed × elapsed time,
    /// clamped to [`MAX_INTEGRATION_STEP_MS`]) to the economy distance.
    fn integrate_econ_distance(&mut self, now_ms: u64) {
        if let Some((prev_kmh, prev_ms)) = self.econ_prev_speed {
            let dt = now_ms.saturating_sub(prev_ms).min(MAX_INTEGRATION_STEP_MS);
            self.econ_dist_acc = self.econ_dist_acc.saturating_add(u64::from(prev_kmh) * dt);
        }
    }

    /// Rolling economy on each fuel update: once `fuel_econ_min_delta_km` of integrated
    /// distance has passed, the fuel drop over it gives a L/100 km sample (clamped, 3:1 EMA)
    /// and the reference restarts. A refuel restarts the reference with no sample.
    fn update_econ(&mut self, cur_fuel: u8) {
        let Some(ref_fuel) = self.ema_ref_fuel_pct_x2 else {
            self.ema_ref_fuel_pct_x2 = Some(cur_fuel);
            self.econ_dist_acc = 0;
            return;
        };
        if cur_fuel >= ref_fuel.saturating_add(self.config.refuel_threshold_pct_x2) {
            self.ema_ref_fuel_pct_x2 = Some(cur_fuel);
            self.econ_dist_acc = 0;
            return;
        }
        let min_acc = u64::from(self.config.fuel_econ_min_delta_km) * KMH_MS_PER_KM;
        if self.econ_dist_acc < min_acc.max(1) {
            return;
        }
        let dist_m = self.econ_dist_acc / (KMH_MS_PER_KM / 1000);
        if ref_fuel > cur_fuel && dist_m > 0 {
            let delta_fuel_x2 = u64::from(ref_fuel - cur_fuel);
            // Litres used = drop/200 × tank_l_x10/10; L/100 km ×10 = litres × 1e6 / dist_m.
            let sample = (delta_fuel_x2 * u64::from(self.config.tank_capacity_l_x10) * 100_000)
                / (200 * dist_m);
            let clamped = sample.clamp(
                u64::from(self.config.econ_min_x10),
                u64::from(self.config.econ_max_x10),
            ) as u32;
            self.l_per_100km_x10 = ((u32::from(self.l_per_100km_x10) * 3 + clamped) / 4) as u16;
        }
        self.ema_ref_fuel_pct_x2 = Some(cur_fuel);
        self.econ_dist_acc = 0;
    }

    /// Applies a fuel sample. A restored value, or a live one older than
    /// [`FUEL_BLEND_MAX_AGE_MS`], is replaced outright so the low-fuel cutoff acts on the
    /// first poll of a run; otherwise the sample is blended 3:1 with the previous value.
    fn update_fuel_raw(&mut self, raw: u8, now_ms: u64) {
        // Scale 0..=255 to 0..=200 (0.5% units).
        let sample_x2 = ((u16::from(raw) * 200) / 255) as u8;
        let fresh = self.fuel_live
            && self.fuel_age_known
            && now_ms.saturating_sub(self.fuel_updated_ms) <= FUEL_BLEND_MAX_AGE_MS;
        let filtered = match self.fuel_pct_x2 {
            Some(prev) if fresh => ((u16::from(prev) * 3 + u16::from(sample_x2)) / 4) as u8,
            _ => sample_x2,
        };
        self.fuel_pct_x2 = Some(filtered);
        self.fuel_raw_pct_x2 = Some(sample_x2);
        self.fuel_updated_ms = now_ms;
        self.fuel_age_known = true;
        self.fuel_live = true;
        self.update_econ(filtered);
    }
}

#[cfg(test)]
mod tests {
    use embassy_futures::block_on;
    use rstart_proto::{CommandOutcome, FaultCode};

    use super::*;
    use crate::clock::ClockSource;
    use crate::config::GearSignalConfig;
    use crate::testing::Rig;

    fn hs_frame(id: u16) -> CanFrame {
        CanFrame {
            id,
            dlc: 8,
            data: [0; 8],
        }
    }

    #[test]
    fn key_off_needs_an_awake_bus_without_the_key_on_frame() {
        let mut can = VehicleCanState::new();
        let key_on = can.config().hs_id_key_on;
        let fresh = can.config().engine_fresh_ms;
        assert!(!can.engine_view(0).key_off, "a silent bus proves nothing");

        can.on_frame(CanBusId::Hs, hs_frame(key_on), 1_000);
        can.on_frame(CanBusId::Hs, hs_frame(0x430), 1_000 + fresh);
        assert!(!can.engine_view(1_000 + fresh).key_off);
        // The cluster talks on after the PCM has stopped, then the bus goes to sleep.
        assert!(can.engine_view(1_000 + fresh + 1).key_off);
        assert!(!can.engine_view(1_000 + 2 * fresh + 1).key_off);
    }

    #[test]
    fn warmup_alert_waits_for_a_coolant_reading_of_this_run() {
        let coolant = |temp_c: u8| CanFrame {
            id: 0x7E8,
            dlc: 4,
            data: [0x03, 0x41, 0x05, temp_c + 40, 0, 0, 0, 0],
        };
        let mut can = VehicleCanState::new();
        can.on_frame(CanBusId::Hs, coolant(80), 1_000);

        // A new start, hours later.
        can.reset_warmup_alert();
        assert_eq!(can.check_warmup_alert(true), None);
        assert_eq!(can.coolant_c, None, "nor is the old value sent to the app");
        can.on_frame(CanBusId::Hs, coolant(20), 40_000_000);
        assert_eq!(can.check_warmup_alert(true), None);
        can.on_frame(CanBusId::Hs, coolant(55), 40_600_000);
        assert_eq!(
            can.check_warmup_alert(true),
            Some(AlertEvent::WarmupReady { coolant_c: 55 })
        );
    }

    #[test]
    fn fuel_level_is_right_after_a_short_fuel_stop() {
        let mut can = VehicleCanState::new();
        let mut level_after = |raw: u8, now_ms: u64| {
            let frame = CanFrame {
                id: 0x7E8,
                dlc: 8,
                data: [0x04, 0x62, 0xF4, 0x2F, raw, 0, 0, 0],
            };
            can.on_frame(CanBusId::Hs, frame, now_ms);
            can.fuel_pct_x2
        };
        assert_eq!(level_after(64, 60_000), Some(50));
        // Three minutes at the pump, then the first reading of the next drive.
        assert_eq!(level_after(255, 240_000), Some(200));
        // Within a drive the readings are smoothed.
        assert_eq!(level_after(204, 300_000), Some(190));
    }

    #[test]
    fn short_replies_are_ignored() {
        let replies: [(u16, [u8; 8]); 9] = [
            (0x728, [0x06, 0x62, 0x61, 0x80, 0x0F, 0x42, 0x40, 0]),
            (0x728, [0x04, 0x62, 0xF4, 0x2F, 0x80, 0, 0, 0]),
            (0x7E8, [0x04, 0x62, 0xF4, 0x2F, 0x80, 0, 0, 0]),
            (0x7E8, [0x03, 0x7F, 0x22, 0x31, 0, 0, 0, 0]),
            (0x7E8, [0x04, 0x41, 0x0C, 0x0E, 0x10, 0, 0, 0]),
            (0x7E8, [0x03, 0x41, 0x0D, 0x28, 0, 0, 0, 0]),
            (0x7E8, [0x03, 0x41, 0x2F, 0x80, 0, 0, 0, 0]),
            (0x7E8, [0x03, 0x41, 0x05, 0x5F, 0, 0, 0, 0]),
            (0x7E8, [0x04, 0x41, 0x10, 0x01, 0x00, 0, 0, 0]),
        ];
        let others = [0x230, 0x385, 0x3B1].map(|id| (id, [0xFF; 8]));
        for (id, data) in replies.into_iter().chain(others) {
            for dlc in 0..=8 {
                for bus in [CanBusId::Hs, CanBusId::Ms] {
                    VehicleCanState::new().on_frame(bus, CanFrame { id, dlc, data }, 1_000);
                }
            }
        }
        // The fuel byte itself is missing.
        let mut can = VehicleCanState::new();
        let (id, data) = replies[1];
        can.on_frame(CanBusId::Hs, CanFrame { id, dlc: 4, data }, 1_000);
        assert_eq!(can.fuel_pct_x2, None);
    }

    struct NullCan;

    impl CanBus for NullCan {
        async fn set_power(&mut self, _on: bool) -> Result<(), HalError> {
            Ok(())
        }
        async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
            None
        }
        async fn send_hs_uds(&mut self, _id: u16, _data: [u8; 8]) -> Result<(), HalError> {
            Ok(())
        }
    }

    /// A bus with nobody awake to acknowledge a request. Counts the attempts.
    struct UnansweredCan(u32);

    impl CanBus for UnansweredCan {
        async fn set_power(&mut self, _on: bool) -> Result<(), HalError> {
            Ok(())
        }
        async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
            None
        }
        async fn send_hs_uds(&mut self, _id: u16, _data: [u8; 8]) -> Result<(), HalError> {
            self.0 += 1;
            Err(HalError::Timeout)
        }
    }

    #[test]
    fn a_failed_request_waits_its_interval() {
        // Each one blocks the safety tick for 20 ms.
        let tries_in_two_minutes = [
            ("engine", 1_200),
            ("fuel", 2),
            ("odometer", 24),
            ("coolant", 8),
            ("maf", 120),
        ];
        for (request, tries) in tries_in_two_minutes {
            let mut can = VehicleCanState::new();
            let mut bus = UnansweredCan(0);
            block_on(can.update_power(0, true, &mut bus)).unwrap();
            can.rpm = 900;
            for now_ms in (1_000..121_000).step_by(5) {
                let _ = block_on(async {
                    match request {
                        "engine" => can.maybe_poll_engine(now_ms, true, &mut bus).await,
                        "fuel" => can.maybe_poll_fuel(now_ms, &mut bus).await,
                        "odometer" => can.maybe_poll_odometer(now_ms, &mut bus).await,
                        "coolant" => can.maybe_poll_coolant(now_ms, true, &mut bus).await,
                        _ => can.maybe_poll_maf(now_ms, &mut bus).await,
                    }
                });
            }
            assert_eq!(bus.0, tries, "{request}");
        }
    }

    /// Runs the CAN power control of a parked car every 5 ms from `from_ms` up to `to_ms`.
    fn park(can: &mut VehicleCanState, from_ms: u64, to_ms: u64) {
        for t in (from_ms..to_ms).step_by(5) {
            block_on(can.update_power(t, false, &mut NullCan)).unwrap();
        }
    }

    #[test]
    fn listen_counts_once_it_has_run_its_full_length() {
        let mut can = VehicleCanState::new();
        let len = can.config().can_parked_sample_ms;
        park(&mut can, 1_000, 1_000 + len);
        assert!(can.can_powered);
        assert_eq!(can.engine_view(1_000 + len).last_listen_ms, None);
        park(&mut can, 1_000 + len, 1_005 + len);
        assert!(!can.can_powered);
        assert_eq!(can.engine_view(2_000).last_listen_ms, Some(1_000 + len));

        // Kept on, the receivers listen all the time.
        block_on(can.update_power(3_000, true, &mut NullCan)).unwrap();
        block_on(can.update_power(9_000, true, &mut NullCan)).unwrap();
        assert_eq!(can.engine_view(9_000).last_listen_ms, Some(9_000));
    }

    #[test]
    fn a_parked_listen_finds_an_awake_bus_and_ends_soon_after_it_sleeps() {
        // From recordings of the car, and how long the CAN boards take to hear anything.
        const LONGEST_GAP_MS: u64 = 111;
        const POWER_UP_MS: u64 = 17;
        const AWAKE_MS: u64 = 6_000;
        const T: u64 = 1_000_000;
        for first_ms in 0..LONGEST_GAP_MS {
            let mut can = VehicleCanState::new();
            let mut on_ms = 0;
            for t in T..T + 20_000 {
                block_on(can.update_power(t, false, &mut NullCan)).unwrap();
                on_ms += u64::from(can.can_powered);
                let is_sent = (t - T) % LONGEST_GAP_MS == first_ms && t < T + AWAKE_MS;
                if is_sent && can.can_powered && t >= can.powered_ms + POWER_UP_MS {
                    can.on_frame(CanBusId::Ms, hs_frame(0x041), t);
                }
            }
            assert!(
                (AWAKE_MS + 4_500..AWAKE_MS + 5_500).contains(&on_ms),
                "{first_ms}: {on_ms}"
            );
        }
    }

    #[test]
    fn a_talking_bus_does_not_keep_can_on_for_good() {
        for low_battery in [false, true] {
            let mut can = VehicleCanState::new();
            let max = can.config().can_parked_on_max_ms;
            can.set_parked_sampling(!low_battery);
            block_on(can.update_power(0, true, &mut NullCan)).unwrap();
            // Parked from here on, with a frame every second while the receivers are on.
            for t in (1_000..1_000 + max).step_by(1_000) {
                park(&mut can, t, t + 1_000);
                assert!(can.can_powered);
                can.on_frame(CanBusId::Hs, hs_frame(0x041), t + 999);
            }
            park(&mut can, 1_000 + max, 5_000 + max);
            assert!(!can.can_powered);
            // Cut off in mid-talk: that is no proof of a quiet bus.
            assert_eq!(can.engine_view(5_000 + max).last_listen_ms, None);
            // The regular listens go on, but not with a low battery.
            park(&mut can, 5_000 + max, 6_100 + max);
            assert_eq!(can.can_powered, !low_battery);
        }
    }

    #[test]
    fn a_talking_body_bus_does_not_hide_that_the_engine_bus_is_quiet() {
        let mut can = VehicleCanState::new();
        let max = can.config().can_parked_on_max_ms;
        block_on(can.update_power(0, true, &mut NullCan)).unwrap();
        for t in (1_000..1_000 + max).step_by(1_000) {
            park(&mut can, t, t + 1_000);
            can.on_frame(CanBusId::Ms, hs_frame(0x041), t + 999);
        }
        park(&mut can, 1_000 + max, 1_005 + max);
        assert!(!can.can_powered);
        assert_eq!(
            can.engine_view(1_005 + max).last_listen_ms,
            Some(1_000 + max)
        );
    }

    #[test]
    fn listen_now_works_with_the_parked_listen_off() {
        let mut can = VehicleCanState::new();
        can.set_parked_sampling(false);
        park(&mut can, 1_000, 20_000);
        assert_eq!(can.engine_view(20_000).last_listen_ms, None);

        can.listen_now();
        park(&mut can, 20_000, 40_000);
        // One listen, not the periodic one.
        assert_eq!(
            can.engine_view(40_000).last_listen_ms,
            Some(20_000 + can.config().can_parked_sample_ms)
        );
    }

    #[test]
    fn a_restored_fuel_reading_is_saved_again_with_its_own_time() {
        const UNIX: u32 = 1_800_000_000;
        let mut saved = PersistentState {
            cached_fuel: Some(PersistedFuel {
                fuel_pct_x2: 80,
                unix_s: UNIX,
            }),
            odometer_km: Some(123_456),
            l_per_100km_x10: 91,
            ..PersistentState::default()
        };
        let before = saved;
        let mut can = VehicleCanState::new();
        can.restore_odometer_and_econ(saved.odometer_km, saved.l_per_100km_x10);
        can.restore_cached_fuel(80, None);
        let mut wall = WallClock::new();
        can.store_into(&wall, &mut saved);
        assert_eq!(saved, before);
        wall.set(600_000, UNIX + 3_600, ClockSource::Relay);
        can.store_into(&wall, &mut saved);
        assert_eq!(saved, before);
    }

    struct MockCan {
        powered: bool,
        tx_count: u32,
        last_tx: Option<(u16, [u8; 8])>,
    }

    impl MockCan {
        const fn new() -> Self {
            Self {
                powered: false,
                tx_count: 0,
                last_tx: None,
            }
        }
    }

    impl CanBus for MockCan {
        async fn set_power(&mut self, on: bool) -> Result<(), HalError> {
            self.powered = on;
            Ok(())
        }
        async fn try_recv(&mut self) -> Option<(CanBusId, CanFrame)> {
            None
        }
        async fn send_hs_uds(&mut self, id: u16, data: [u8; 8]) -> Result<(), HalError> {
            self.tx_count += 1;
            self.last_tx = Some((id, data));
            Ok(())
        }
    }

    #[test]
    fn stale_gear_reading_is_never_read_as_park() {
        let mut prof = CanProfileConfig::default_config();
        prof.gear = Some(GearSignalConfig {
            can_id: 0x171,
            byte_idx: 0,
            mask: 0x0F,
            park_value: 0x01,
        });
        let mut can = VehicleCanState::with_config(prof);
        let fresh = can.config().engine_fresh_ms;
        let gear = |v: u8| CanFrame {
            id: 0x171,
            dlc: 8,
            data: [v, 0, 0, 0, 0, 0, 0, 0],
        };
        assert_eq!(can.engine_view(0).gear_is_park, None);
        can.on_frame(CanBusId::Hs, gear(0x01), 1_000);
        assert_eq!(can.engine_view(1_000).gear_is_park, Some(true));
        assert_eq!(can.engine_view(1_000 + fresh).gear_is_park, Some(true));
        // Older than the freshness window speed uses: unknown, not Park.
        assert_eq!(can.engine_view(1_000 + fresh + 1).gear_is_park, None);
        can.expire_stale(1_000 + fresh);
        assert_eq!(can.gear_is_park(), Some(true));
        can.expire_stale(1_000 + fresh + 1);
        assert_eq!(can.gear_is_park(), None);
        assert_eq!(can.engine_view(1_000 + fresh + 1).gear_is_park, None);
        // A new reading out of Park is fresh again.
        can.on_frame(CanBusId::Hs, gear(0x03), 5_000);
        assert_eq!(can.engine_view(5_000).gear_is_park, Some(false));
        assert_eq!(can.engine_view(5_000 + fresh + 1).gear_is_park, None);
    }

    /// An OBD Mode 01 fuel-level reply carrying `raw` (0..=255).
    fn obd_fuel_frame(raw: u8) -> CanFrame {
        CanFrame {
            id: 0x7E8,
            dlc: 4,
            data: [0x03, 0x41, 0x2F, raw, 0, 0, 0, 0],
        }
    }

    #[test]
    fn restored_fuel_is_replaced_by_first_live_sample_and_cutoff_fires() {
        block_on(async {
            let mut rig = Rig::new();
            let cfg = rig.cfg();
            let mut can = VehicleCanState::new();

            // Restored 50% with no clock: age unknown, not live.
            can.restore_cached_fuel(100, None);
            assert_eq!(can.fuel_age_min(rig.now), u16::MAX);
            assert!(!can.fuel_is_live());
            // The clock syncs: the restored reading is re-based to 2 minutes ago.
            assert!(can.set_fuel_updated_ms(rig.now));
            rig.now += 120_000;
            assert_eq!(can.fuel_age_min(rig.now), 2);

            assert_eq!(
                rig.request(900).await,
                CommandOutcome::Confirmed,
                "restored 50% passes the start check"
            );
            rig.continue_to_running().await;

            // First live sample of the run reads 5% (raw 13 -> 10): it replaces the
            // restored 50% instead of blending, so the cutoff acts at once.
            can.on_frame(CanBusId::Hs, obd_fuel_frame(13), rig.now);
            assert_eq!(can.fuel_pct_x2, Some(10));
            assert!(can.fuel_is_live());
            assert_eq!(can.fuel_age_min(rig.now), 0);
            // A live value is not re-based by a late clock sync.
            assert!(!can.set_fuel_updated_ms(0));
            assert_eq!(
                rig.sup
                    .check_live_fuel_cutoff(rig.now, can.fuel_pct_x2, &mut rig.relays)
                    .await,
                Some(AlertEvent::Fault(FaultCode::LowFuelCutoff))
            );
            assert!(cfg.low_fuel_threshold_x2 > 10);

            // A fresh live value blends 3:1 with the next sample (raw 26 -> 20).
            can.on_frame(CanBusId::Hs, obd_fuel_frame(26), rig.now + 60_000);
            assert_eq!(can.fuel_pct_x2, Some((10 * 3 + 20) / 4));
            // One from before the engine was off is replaced.
            can.on_frame(
                CanBusId::Hs,
                obd_fuel_frame(26),
                rig.now + 60_000 + FUEL_BLEND_MAX_AGE_MS + 1,
            );
            assert_eq!(can.fuel_pct_x2, Some(20));
        });
    }

    /// An OBD Mode 01 speed reply.
    fn obd_speed_frame(kmh: u8) -> CanFrame {
        CanFrame {
            id: 0x7E8,
            dlc: 4,
            data: [0x03, 0x41, 0x0D, kmh, 0, 0, 0, 0],
        }
    }

    #[test]
    fn rolling_economy_from_speed_distance_without_odometer() {
        let mut cfg = CanProfileConfig::default_config();
        cfg.hs_id_odometer = None;
        cfg.tank_capacity_l_x10 = 511; // expected figures assume the 51.1 L tank
        let mut can = VehicleCanState::with_config(cfg);
        let base: u64 = 1 << 40;
        assert_eq!(can.l_per_100km_x10, 78);

        // Reference: raw 128 -> 100 (50%).
        can.on_frame(CanBusId::Hs, obd_fuel_frame(128), base);
        assert_eq!(can.fuel_pct_x2, Some(100));
        // 60 km/h for 610 s (one reply per second) = 10 166 m.
        for s in 0..=610u64 {
            can.on_frame(CanBusId::Hs, obd_speed_frame(60), base + s * 1000);
        }
        assert_eq!(can.odometer_km, None);
        // Fuel now 48% (raw 123 -> 96). The previous reading is too old to blend, so it is
        // replaced: a drop of 4 (2% of 51.1 L = 1.022 L) over 10.166 km = 10.0 L/100 km.
        can.on_frame(CanBusId::Hs, obd_fuel_frame(123), base + 610_500);
        assert_eq!(can.fuel_pct_x2, Some(96));
        assert_eq!(can.l_per_100km_x10, (78 * 3 + 100) / 4);

        // A short distance gives no sample.
        let before = can.l_per_100km_x10;
        for s in 611..=700u64 {
            can.on_frame(CanBusId::Hs, obd_speed_frame(60), base + s * 1000);
        }
        can.on_frame(CanBusId::Hs, obd_fuel_frame(110), base + 700_500);
        assert_eq!(can.l_per_100km_x10, before);
    }

    #[test]
    fn rolling_economy_clamps_gaps_and_resets_on_refuel() {
        // Expected figures below assume the 51.1 L tank.
        let mut cfg = CanProfileConfig::default_config();
        cfg.tank_capacity_l_x10 = 511;
        let mut can = VehicleCanState::with_config(cfg);
        let base: u64 = 1 << 40;
        can.on_frame(CanBusId::Hs, obd_fuel_frame(128), base);
        // Two replies an hour apart count only MAX_INTEGRATION_STEP_MS of distance.
        can.on_frame(CanBusId::Hs, obd_speed_frame(100), base);
        can.on_frame(CanBusId::Hs, obd_speed_frame(100), base + 3_600_000);
        can.on_frame(CanBusId::Hs, obd_fuel_frame(100), base + 3_600_000);
        assert_eq!(can.l_per_100km_x10, 78);

        // Drive 10+ km, then refuel (the reading is too old to blend, so it is replaced).
        let t0 = base + 3_601_000;
        for s in 0..=610u64 {
            can.on_frame(CanBusId::Hs, obd_speed_frame(60), t0 + s * 1000);
        }
        let t1 = t0 + 610_500;
        can.on_frame(CanBusId::Hs, obd_fuel_frame(255), t1);
        assert_eq!(can.fuel_pct_x2, Some(200));
        assert_eq!(can.l_per_100km_x10, 78);

        // The refuel restarted both the reference and the distance: the next sample is a
        // drop of 4 over ~10.2 km (10.0 L/100 km), not over ~20 km.
        for s in 0..=610u64 {
            can.on_frame(CanBusId::Hs, obd_speed_frame(60), t1 + 500 + s * 1000);
        }
        can.on_frame(CanBusId::Hs, obd_fuel_frame(250), t1 + 500 + 610_500);
        assert_eq!(can.fuel_pct_x2, Some(196));
        assert_eq!(can.l_per_100km_x10, (78 * 3 + 100) / 4);
    }

    #[test]
    fn can_decode_fuel_ema_and_power_gating() {
        block_on(async {
            let mut can_state = VehicleCanState::new();
            let mut bus = MockCan::new();

            can_state.update_power(0, true, &mut bus).await.unwrap();
            assert!(bus.powered);

            // Mode 01 replies on 0x7E8: PID 0x0C raw 4000 -> 1000 rpm; PID 0x0D 20 km/h.
            can_state.on_frame(
                CanBusId::Hs,
                hs_resp([0x04, 0x41, 0x0C, 0x0F, 0xA0, 0, 0, 0], 5),
                100,
            );
            can_state.on_frame(
                CanBusId::Hs,
                hs_resp([0x03, 0x41, 0x0D, 20, 0, 0, 0, 0], 4),
                100,
            );
            assert_eq!(can_state.rpm, 1000);
            assert_eq!(can_state.speed_kmh, 20);

            // Running -> UDS fuel poll allowed once per 60s.
            assert!(can_state.maybe_poll_fuel(100, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 1);
            assert!(!can_state.maybe_poll_fuel(30_000, &mut bus).await.unwrap());
            assert!(can_state.maybe_poll_fuel(60_100, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 2);

            // UDS 0x7E8 response: 255 -> 200 (100%), then 0 -> EMA = (3*200 + 0)/4 = 150.
            let resp1 = CanFrame {
                id: 0x7E8,
                dlc: 8,
                data: [0x04, 0x62, 0xF4, 0x2F, 255, 0, 0, 0],
            };
            can_state.on_frame(CanBusId::Hs, resp1, 60_200);
            assert_eq!(can_state.fuel_pct_x2, Some(200));

            let resp2 = CanFrame {
                id: 0x7E8,
                dlc: 8,
                data: [0x04, 0x62, 0xF4, 0x2F, 0, 0, 0, 0],
            };
            can_state.on_frame(CanBusId::Hs, resp2, 120_200);
            assert_eq!(can_state.fuel_pct_x2, Some(150));

            // MS-CAN door & lock decode.
            can_state.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x3B1,
                    dlc: 8,
                    // Driver (0x80) and rear left (0x20) open, as measured on a 2009 Focus SE.
                    data: [0xA0, 0, 0, 0, 0, 0, 0, 0],
                },
                120_300,
            );
            can_state.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x385,
                    dlc: 8,
                    data: [0x7E, 0x13, 0, 0, 0, 0, 0, 0],
                },
                120_300,
            );
            assert_eq!(can_state.doors_ajar_mask, 0x05);
            assert_eq!(can_state.lock_state, LockState::Locked);

            // Zero CAN TX when rpm <= 400; CAN stays powered while frames keep arriving
            // and goes off after the quiet window.
            can_state.rpm = 0;
            assert!(!can_state.maybe_poll_fuel(200_000, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 2);
            let quiet = can_state.config().can_quiet_poweroff_ms;
            can_state
                .update_power(120_300 + quiet - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered, "held through the quiet window");
            assert!(can_state.lock_is_live());
            can_state
                .update_power(120_300 + quiet, false, &mut bus)
                .await
                .unwrap();
            assert!(!bus.powered);
            assert!(!can_state.lock_is_live());
            assert_eq!(can_state.lock_age_s(120_300 + quiet), 60);
        });
    }

    #[test]
    fn a_module_that_only_listens_knows_the_engine_speed_and_sends_nothing() {
        block_on(async {
            // Recorded on the car at idle, and with the key on and the engine off.
            let broadcast = |rpm_high, rpm_low| CanFrame {
                id: 0x201,
                dlc: 8,
                data: [rpm_high, rpm_low, 0, 0, 0x27, 0x10, 0, 0],
            };
            let mut can =
                VehicleCanState::with_config(CanProfileConfig::default_config().listen_only());
            let mut bus = MockCan::new();
            can.update_power(0, true, &mut bus).await.unwrap();
            assert_eq!(can.engine_view(0).rpm, None);

            can.on_frame(CanBusId::Hs, broadcast(0x0C, 0x04), 1_000);
            assert_eq!(can.engine_view(1_000).rpm, Some(769));
            assert_eq!(can.engine_view(1_000).speed_kmh, None);
            can.maybe_poll_engine(1_000, true, &mut bus).await.unwrap();
            can.maybe_poll_fuel(1_000, &mut bus).await.unwrap();
            can.maybe_poll_coolant(1_000, true, &mut bus).await.unwrap();
            can.maybe_poll_odometer(1_000, &mut bus).await.unwrap();
            can.maybe_poll_maf(1_000, &mut bus).await.unwrap();
            assert_eq!(bus.tx_count, 0);

            can.on_frame(CanBusId::Hs, broadcast(0, 0), 2_000);
            assert_eq!(can.engine_view(2_000).rpm, Some(0));
            let stale_ms = 2_001 + can.config().engine_fresh_ms;
            assert_eq!(can.engine_view(stale_ms).rpm, None);
        });
    }

    #[test]
    fn a_lock_press_counts_until_the_car_reports_or_it_is_forgotten() {
        block_on(async {
            let reported = |state: u8| CanFrame {
                id: 0x385,
                dlc: 8,
                data: [0x7E, state, 0, 0, 0, 0, 0, 0],
            };
            let mut can = VehicleCanState::new();
            can.forget_lock_press();
            can.note_lock_press(0, LockState::Locked);
            assert_eq!(can.lock_state, LockState::Locked);
            assert!(can.lock_is_from_press() && !can.lock_is_live());
            can.forget_lock_press();
            assert_eq!(can.lock_state, LockState::Unknown);
            assert!(!can.lock_is_from_press());

            // What the car reports replaces a press, and no press replaces it while it is current.
            can.note_lock_press(0, LockState::Locked);
            can.update_power(0, true, &mut MockCan::new())
                .await
                .unwrap();
            can.on_frame(CanBusId::Ms, reported(0x38), 1_000);
            assert_eq!(can.lock_state, LockState::Unlocked);
            can.note_lock_press(0, LockState::Locked);
            can.forget_lock_press();
            assert_eq!(can.lock_state, LockState::Unlocked);
            assert!(can.lock_is_live() && !can.lock_is_from_press());
        });
    }

    #[test]
    fn a_lock_press_needs_the_wake_it_causes_and_ends_with_the_next_one() {
        let awake = CanFrame {
            id: 0x350,
            dlc: 8,
            data: [0; 8],
        };
        let pressed = || {
            let mut can = VehicleCanState::new();
            can.note_lock_press(100_000, LockState::Locked);
            can
        };
        let window = pressed().config().own_wake_window_ms;
        let last_ms = 100_000 + window;

        // The car wakes for the press, and later for something that the module did not do.
        let mut can = pressed();
        can.on_frame(CanBusId::Hs, awake, 102_000);
        can.on_frame(CanBusId::Hs, awake, last_ms);
        can.expire_stale(last_ms + 3_600_000);
        assert_eq!(can.lock_state, LockState::Locked);
        can.on_frame(CanBusId::Hs, awake, last_ms + 3_600_000);
        assert_eq!(can.lock_state, LockState::Unknown);
        assert!(!can.lock_is_from_press());

        // The car never wakes: it did not hear the press.
        let mut can = pressed();
        can.expire_stale(last_ms);
        assert_eq!(can.lock_state, LockState::Locked);
        can.expire_stale(last_ms + 1);
        assert_eq!(can.lock_state, LockState::Unknown);

        // A second press needs its own wake.
        let mut can = pressed();
        can.on_frame(CanBusId::Hs, awake, 102_000);
        can.note_lock_press(500_000, LockState::Unlocked);
        can.expire_stale(500_001 + window);
        assert_eq!(can.lock_state, LockState::Unknown);
    }

    #[test]
    fn an_unanswered_lock_press_is_listened_for_while_the_parked_listen_is_stopped() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            can.set_parked_sampling(false);
            can.update_power(100_000, false, &mut bus).await.unwrap();
            assert!(!bus.powered);
            can.note_lock_press(100_000, LockState::Locked);
            can.update_power(100_010, false, &mut bus).await.unwrap();
            assert!(bus.powered);
        });
    }

    #[test]
    fn can_quiet_window_keeps_lock_state_live_then_powers_off() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            let quiet = can.config().can_quiet_poweroff_ms;
            can.update_power(0, true, &mut bus).await.unwrap();
            can.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x385,
                    dlc: 8,
                    data: [0x7E, 0x38, 0, 0, 0, 0, 0, 0],
                },
                301_000,
            );
            assert_eq!(can.lock_state, LockState::Unlocked);
            assert!(can.lock_is_live());
            assert_eq!(can.lock_age_s(331_000), 30);
            can.update_power(301_000 + quiet - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered && can.lock_is_live());
            can.update_power(301_000 + quiet, false, &mut bus)
                .await
                .unwrap();
            assert!(!bus.powered && !can.lock_is_live());
            assert_eq!(can.lock_state, LockState::Unlocked, "last known retained");
        });
    }

    #[test]
    fn can_odometer_request_to_cluster_in_tenths() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            can.update_power(0, true, &mut bus).await.unwrap();

            // Nothing is asked with the engine off.
            assert!(!can.maybe_poll_odometer(1_000, &mut bus).await.unwrap());
            can.rpm = 900;
            assert!(can.maybe_poll_odometer(1_000, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x720, [0x03, 0x22, 0x61, 0x80, 0, 0, 0, 0]))
            );
            // 0x0F4279 = 1,000,057 tenths = 100,005.7 km -> 100,005 km.
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x728,
                    dlc: 8,
                    data: [0x06, 0x62, 0x61, 0x80, 0x0F, 0x42, 0x79, 0],
                },
                1_050,
            );
            assert_eq!(can.odometer_km, Some(100_005));
            let sample = can.odometer.unwrap();
            assert_eq!(
                (sample.raw, sample.tenths, sample.at_ms),
                (1_000_057, true, 1_050)
            );
            // The reply ended the outstanding request; the next poll waits its interval.
            assert!(!can.maybe_poll_odometer(5_999, &mut bus).await.unwrap());
            assert!(can.maybe_poll_odometer(6_000, &mut bus).await.unwrap());

            // A negative response does not end the polling: the cluster may only be busy, or
            // the answer was for a scan tool.
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x728,
                    dlc: 8,
                    data: [0x03, 0x7F, 0x22, 0x31, 0, 0, 0, 0],
                },
                6_050,
            );
            assert!(can.maybe_poll_odometer(11_000, &mut bus).await.unwrap());
            assert_eq!(can.odometer_km, Some(100_005));
        });
    }

    #[test]
    fn can_coolant_odometer_range_and_doors() {
        block_on(async {
            // This test covers a profile with a passive odometer frame (the car has none).
            let mut cfg = CanProfileConfig::default_config();
            cfg.hs_id_odometer = Some(0x2C0);
            let mut can = VehicleCanState::with_config(cfg);
            let mut bus = MockCan::new();
            can.update_power(0, true, &mut bus).await.unwrap();
            can.rpm = 900;

            // Coolant poll only while remote running, every 15 s.
            assert!(!can
                .maybe_poll_coolant(1_000, false, &mut bus)
                .await
                .unwrap());
            assert!(can.maybe_poll_coolant(1_000, true, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x05, 0, 0, 0, 0, 0]))
            );
            assert!(!can
                .maybe_poll_coolant(10_000, true, &mut bus)
                .await
                .unwrap());
            assert!(can
                .maybe_poll_coolant(16_000, true, &mut bus)
                .await
                .unwrap());

            // Coolant response: 95 - 40 = 55 C -> fires WarmupReady once.
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x7E8,
                    dlc: 4,
                    data: [0x03, 0x41, 0x05, 95, 0, 0, 0, 0],
                },
                16_100,
            );
            assert_eq!(can.coolant_c, Some(55));
            assert_eq!(
                can.check_warmup_alert(true),
                Some(AlertEvent::WarmupReady { coolant_c: 55 })
            );
            assert_eq!(can.check_warmup_alert(true), None);

            // Odometer from 0x2C0 (123_456 km = 0x01E240) and fuel 50% (100).
            can.restore_cached_fuel(100, Some(16_000));
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x2C0,
                    dlc: 3,
                    data: [0x01, 0xE2, 0x40, 0, 0, 0, 0, 0],
                },
                16_200,
            );
            assert_eq!(can.odometer_km, Some(123_456));
            // Estimated range: 100 * 533 * 100 / (200 * 78) = 341 km.
            assert_eq!(can.range_km(), Some(341));

            // The odometer is only stored: economy comes from speed distance, not odometer.
            can.restore_cached_fuel(94, Some(20_000));
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x2C0,
                    dlc: 3,
                    data: [0x01, 0xE2, 0x54, 0, 0, 0, 0, 0],
                },
                20_100,
            );
            assert_eq!(can.odometer_km, Some(123_476));
            assert_eq!(can.l_per_100km_x10, 78);

            // MS-CAN 0x3B1: all five door bits set, other bits ignored.
            can.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x3B1,
                    dlc: 2,
                    data: [0xFF, 0x01, 0, 0, 0, 0, 0, 0],
                },
                20_200,
            );
            assert_eq!(can.doors_ajar_mask, 0x1F);
        });
    }

    // ---- CAN: engine poll, staleness, quiet window, charging -----------------------------

    fn hs_resp(data: [u8; 8], dlc: u8) -> CanFrame {
        CanFrame {
            id: 0x7E8,
            dlc,
            data,
        }
    }

    #[test]
    fn can_engine_poll_alternates_pids_and_decodes_replies() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            let cfg = *can.config();
            assert_eq!(cfg.engine_poll_interval_ms, 100);

            // CAN not powered: nothing is sent.
            assert!(!can.maybe_poll_engine(0, true, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 0);
            can.update_power(0, true, &mut bus).await.unwrap();
            assert!(bus.powered);

            // Not wanted: nothing is sent, however long we wait.
            for t in [100u64, 1_000, 60_000] {
                assert!(!can.maybe_poll_engine(t, false, &mut bus).await.unwrap());
            }
            assert_eq!(bus.tx_count, 0);

            // Wanted: PID 0x0C first, on the PCM request ID.
            assert!(can.maybe_poll_engine(1_000, true, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x0C, 0, 0, 0, 0, 0]))
            );
            // Reply: (256 * 0x1F + 0x40) / 4 = 2000 rpm.
            can.on_frame(
                CanBusId::Hs,
                hs_resp([0x04, 0x41, 0x0C, 0x1F, 0x40, 0, 0, 0], 5),
                1_020,
            );
            assert_eq!(can.rpm, 2_000);
            // Not before the interval has passed.
            assert!(!can.maybe_poll_engine(1_050, true, &mut bus).await.unwrap());
            // Then PID 0x0D.
            assert!(can.maybe_poll_engine(1_100, true, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x0D, 0, 0, 0, 0, 0]))
            );
            can.on_frame(
                CanBusId::Hs,
                hs_resp([0x03, 0x41, 0x0D, 50, 0, 0, 0, 0], 4),
                1_120,
            );
            assert_eq!(can.speed_kmh, 50);
            // And back to 0x0C.
            assert!(can.maybe_poll_engine(1_200, true, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x0C, 0, 0, 0, 0, 0]))
            );
            assert_eq!(bus.tx_count, 3);

            // An unanswered request blocks the next one until it times out.
            assert!(!can.maybe_poll_engine(1_300, true, &mut bus).await.unwrap());
            assert!(!can.maybe_poll_engine(1_699, true, &mut bus).await.unwrap());
            assert!(can.maybe_poll_engine(1_700, true, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x0D, 0, 0, 0, 0, 0]))
            );
            assert_eq!(bus.tx_count, 4);

            // A zero-rpm reply is a reading, not "no reading".
            can.on_frame(
                CanBusId::Hs,
                hs_resp([0x04, 0x41, 0x0C, 0x00, 0x00, 0, 0, 0], 5),
                1_750,
            );
            assert_eq!(can.engine_view(1_750).rpm, Some(0));
        });
    }

    #[test]
    fn can_engine_view_staleness_and_expiry() {
        let mut can = VehicleCanState::new();
        let fresh = can.config().engine_fresh_ms;
        assert_eq!(fresh, 1_000);

        // Nothing received: no readings, no frame time.
        assert_eq!(can.engine_view(0), EngineView::default());

        can.on_frame(
            CanBusId::Hs,
            hs_resp([0x04, 0x41, 0x0C, 0x0F, 0xA0, 0, 0, 0], 5),
            5_000,
        );
        assert_eq!(can.rpm, 1_000);
        assert_eq!(
            can.engine_view(5_000),
            EngineView {
                rpm: Some(1_000),
                speed_kmh: None,
                last_hs_rx_ms: Some(5_000),
                last_listen_ms: None,
                gear_is_park: None,
                key_off: true,
            }
        );
        can.on_frame(
            CanBusId::Hs,
            hs_resp([0x03, 0x41, 0x0D, 40, 0, 0, 0, 0], 4),
            5_500,
        );
        assert_eq!(can.engine_view(5_500).speed_kmh, Some(40));

        // Fresh through engine_fresh_ms, stale after.
        assert_eq!(can.engine_view(5_000 + fresh).rpm, Some(1_000));
        assert_eq!(can.engine_view(5_000 + fresh + 1).rpm, None);
        assert_eq!(can.engine_view(5_500 + fresh).speed_kmh, Some(40));
        assert_eq!(can.engine_view(5_500 + fresh + 1).speed_kmh, None);
        // The frame time is not subject to staleness.
        assert_eq!(can.engine_view(60_000).last_hs_rx_ms, Some(5_500));

        // expire_stale zeroes the public fields only once stale.
        can.expire_stale(5_000 + fresh);
        assert_eq!(can.rpm, 1_000);
        can.expire_stale(5_000 + fresh + 1);
        assert_eq!(can.rpm, 0);
        assert_eq!(can.speed_kmh, 40);
        can.expire_stale(5_500 + fresh + 1);
        assert_eq!(can.speed_kmh, 0);
        assert_eq!(can.engine_view(5_500 + fresh + 1).rpm, None);

        // MS-CAN frames are not HS-CAN activity.
        can.on_frame(
            CanBusId::Ms,
            CanFrame {
                id: 0x3B1,
                dlc: 8,
                data: [0x01, 0, 0, 0, 0, 0, 0, 0],
            },
            9_000,
        );
        assert_eq!(can.engine_view(9_000).last_hs_rx_ms, Some(5_500));
        // Any HS frame, whatever its ID, counts.
        can.on_frame(
            CanBusId::Hs,
            CanFrame {
                id: 0x123,
                dlc: 1,
                data: [0; 8],
            },
            9_500,
        );
        assert_eq!(can.engine_view(9_500).last_hs_rx_ms, Some(9_500));
    }

    #[test]
    fn can_quiet_window_powers_off_and_frames_extend_it() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            let quiet = can.config().can_quiet_poweroff_ms;
            assert_eq!(quiet, 60_000);

            // Not parked-idle: kept on regardless of silence.
            can.update_power(0, true, &mut bus).await.unwrap();
            assert!(bus.powered);
            can.update_power(10 * quiet, true, &mut bus).await.unwrap();
            assert!(bus.powered);

            // Parked: stays on while frames arrive, off after `quiet` of silence.
            let t0 = 10 * quiet;
            can.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x385,
                    dlc: 8,
                    data: [0x7E, 0x38, 0, 0, 0, 0, 0, 0],
                },
                t0,
            );
            assert!(can.lock_is_live());
            can.update_power(t0 + quiet - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered && can.can_powered && can.lock_is_live());
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x2C0,
                    dlc: 3,
                    data: [0; 8],
                },
                t0 + 30_000,
            );
            can.update_power(t0 + quiet, false, &mut bus).await.unwrap();
            assert!(bus.powered, "a frame restarted the quiet window");
            can.update_power(t0 + 30_000 + quiet - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered);
            can.update_power(t0 + 30_000 + quiet, false, &mut bus)
                .await
                .unwrap();
            assert!(!bus.powered && !can.can_powered);
            assert!(!can.lock_is_live());
            assert_eq!(can.lock_state, LockState::Unlocked, "last known retained");

            // Parked and off, with the parked listen stopped: nothing powers it back on.
            can.set_parked_sampling(false);
            can.update_power(t0 + 10 * quiet, false, &mut bus)
                .await
                .unwrap();
            assert!(!bus.powered);
            // Keep-on (no longer parked) powers it back up.
            can.update_power(t0 + 11 * quiet, true, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered);
        });
    }

    #[test]
    fn can_parked_listen_sees_a_lock_change_made_while_asleep() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            let cfg = *can.config();
            let (every, len, quiet) = (
                cfg.can_parked_sample_interval_ms,
                cfg.can_parked_sample_ms,
                cfg.can_quiet_after_listen_ms,
            );
            assert!(every > len && len > 0);

            // Parked with CAN off: the first listen starts at once, ends after `len`.
            let t0 = 1_000_000;
            can.update_power(t0, false, &mut bus).await.unwrap();
            assert!(bus.powered);
            can.update_power(t0 + len - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered);
            can.update_power(t0 + len, false, &mut bus).await.unwrap();
            assert!(!bus.powered, "a silent listen ends after its length");

            // Off until the next interval.
            let t1 = t0 + len + every;
            can.update_power(t1 - 1, false, &mut bus).await.unwrap();
            assert!(!bus.powered);
            can.update_power(t1, false, &mut bus).await.unwrap();
            assert!(bus.powered);

            // A frame inside the listen: the bus is awake, so the quiet window applies.
            can.on_frame(
                CanBusId::Ms,
                CanFrame {
                    id: 0x2C0,
                    dlc: 3,
                    data: [0; 8],
                },
                t1 + 100,
            );
            can.update_power(t1 + len + 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered, "kept on after a frame");
            can.update_power(t1 + 100 + quiet - 1, false, &mut bus)
                .await
                .unwrap();
            assert!(bus.powered);
            can.update_power(t1 + 100 + quiet, false, &mut bus)
                .await
                .unwrap();
            assert!(!bus.powered);

            // Stopped (low battery): no further listens, until the voltage shows charging.
            can.set_parked_sampling(false);
            let t2 = t1 + 100 + quiet + 5 * every;
            can.update_power(t2, false, &mut bus).await.unwrap();
            assert!(!bus.powered);
            can.update_charging(t2, 13_800);
            can.update_charging(t2 + 2_000, 13_800);
            can.update_power(t2 + 2_000, false, &mut bus).await.unwrap();
            assert!(bus.powered, "listens again while charging");
        });
    }

    #[test]
    fn can_charger_needs_a_key_on_frame() {
        let frame = |id| CanFrame {
            id,
            dlc: 8,
            data: [0; 8],
        };
        let mut can = VehicleCanState::new();
        let cfg = *can.config();
        let t = 1_000_000;

        // A key-on frame at resting voltage is not enough.
        can.update_charging(t, 12_600);
        can.on_frame(CanBusId::Hs, frame(cfg.hs_id_key_on), t);
        assert!(!can.key_drive_likely(t));

        // Neither is charging voltage, alone or with frames the car also sends with the key off.
        let mut can = VehicleCanState::new();
        can.update_charging(t, 13_800);
        assert!(can.update_charging(t + 2_000, 13_800));
        assert!(!can.key_drive_likely(t + 2_000));
        for id in [0x430, 0x041] {
            can.on_frame(CanBusId::Hs, frame(id), t + 2_000);
        }
        can.on_frame(CanBusId::Ms, frame(cfg.hs_id_key_on), t + 2_000);
        assert!(!can.key_drive_likely(t + 2_000));

        // Both together are, until the frame goes stale.
        can.on_frame(CanBusId::Hs, frame(cfg.hs_id_key_on), t + 3_000);
        assert!(can.key_drive_likely(t + 3_000 + cfg.engine_fresh_ms));
        assert!(!can.key_drive_likely(t + 3_001 + cfg.engine_fresh_ms));
    }

    #[test]
    fn can_update_charging_needs_two_seconds() {
        let mut can = VehicleCanState::new();
        let charging = can.config().vbat_charging_mv;
        assert!(!can.update_charging(0, charging));
        assert!(!can.update_charging(1_999, charging));
        assert!(can.update_charging(2_000, charging));
        assert!(can.update_charging(60_000, charging + 500));

        // A short dip does not drop it (a 2 s dip once stopped the engine polling).
        assert!(can.update_charging(61_000, charging - 1));
        assert!(can.update_charging(63_000, charging - 1));
        assert!(can.update_charging(63_500, charging));
        // The dip timer restarted: 5 s below again is needed.
        assert!(can.update_charging(64_000, charging - 1));
        assert!(can.update_charging(68_999, charging - 1));
        assert!(!can.update_charging(69_000, charging - 1));
        // Once released it needs the 2 s again.
        assert!(!can.update_charging(70_000, charging));
        assert!(!can.update_charging(71_999, charging));
        assert!(can.update_charging(72_000, charging));
    }

    #[test]
    fn can_other_polls_still_need_engine_rpm() {
        block_on(async {
            let mut can = VehicleCanState::new();
            let mut bus = MockCan::new();
            can.update_power(0, true, &mut bus).await.unwrap();
            let min = can.config().can_tx_min_rpm;

            // No reply yet / rpm at the minimum: no fuel, coolant or MAF requests.
            can.rpm = min;
            assert!(!can.maybe_poll_fuel(1_000, &mut bus).await.unwrap());
            assert!(!can.maybe_poll_coolant(1_000, true, &mut bus).await.unwrap());
            assert!(!can.maybe_poll_maf(1_000, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 0);

            // A PID 0x0C reply above the minimum enables them.
            can.on_frame(
                CanBusId::Hs,
                hs_resp([0x04, 0x41, 0x0C, 0x0F, 0xA0, 0, 0, 0], 5),
                1_100,
            );
            assert_eq!(can.rpm, 1_000);
            assert!(can.maybe_poll_fuel(1_200, &mut bus).await.unwrap());
            assert_eq!(bus.tx_count, 1);
        });
    }

    // ---- CAN: MAF poll, gear decode, one request outstanding ---------------------------

    #[test]
    fn can_maf_poll_decode_gear_and_single_outstanding_request() {
        block_on(async {
            let mut cfg = CanProfileConfig::default_config();
            cfg.gear = Some(GearSignalConfig {
                can_id: 0x230,
                byte_idx: 2,
                mask: 0x0F,
                park_value: 0x00,
            });
            let mut can = VehicleCanState::with_config(cfg);
            let mut bus = MockCan::new();

            // No TX with the engine off / CAN unpowered.
            assert!(!can.maybe_poll_maf(0, &mut bus).await.unwrap());
            can.update_power(0, true, &mut bus).await.unwrap();
            assert!(!can.maybe_poll_maf(0, &mut bus).await.unwrap());
            can.rpm = 900;

            assert!(can.maybe_poll_maf(1_000, &mut bus).await.unwrap());
            assert_eq!(
                bus.last_tx,
                Some((0x7E0, [0x02, 0x01, 0x10, 0, 0, 0, 0, 0]))
            );
            // Not due again for 1 s.
            assert!(!can.maybe_poll_maf(1_500, &mut bus).await.unwrap());

            // Reply: A=0x01 B=0xF4 -> 500 -> 5.00 g/s.
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x7E8,
                    dlc: 5,
                    data: [0x04, 0x41, 0x10, 0x01, 0xF4, 0, 0, 0],
                },
                1_050,
            );
            assert_eq!(can.maf_x100, Some(500));
            assert_eq!(can.maf_updated_ms, 1_050);

            // A fuel poll that is outstanding blocks MAF until the reply (or timeout).
            assert!(can.maybe_poll_fuel(2_000, &mut bus).await.unwrap());
            assert!(!can.maybe_poll_maf(2_100, &mut bus).await.unwrap());
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x7E8,
                    dlc: 5,
                    data: [0x03, 0x62, 0xF4, 0x2F, 0x80, 0, 0, 0],
                },
                2_150,
            );
            assert!(can.maybe_poll_maf(2_200, &mut bus).await.unwrap());
            // Unanswered MAF request times out and does not block the coolant poll forever.
            assert!(!can.maybe_poll_coolant(2_300, true, &mut bus).await.unwrap());
            assert!(can.maybe_poll_coolant(2_800, true, &mut bus).await.unwrap());

            // Gear frame: unknown until received; Park at masked value 0, Drive otherwise.
            assert_eq!(can.gear_is_park(), None);
            let gear_frame = |b2: u8| CanFrame {
                id: 0x230,
                dlc: 3,
                data: [0, 0, b2, 0, 0, 0, 0, 0],
            };
            can.on_frame(CanBusId::Hs, gear_frame(0x00), 3_000);
            assert_eq!(can.gear_is_park(), Some(true));
            can.on_frame(CanBusId::Hs, gear_frame(0x23), 3_010);
            assert_eq!(can.gear_is_park(), Some(false));
            can.on_frame(CanBusId::Hs, gear_frame(0xF0), 3_020);
            assert_eq!(can.gear_is_park(), Some(true));

            // Default profile: the measured frame, 0x230 byte 0, Park = 0xDD.
            let mut plain = VehicleCanState::new();
            assert_eq!(plain.gear_is_park(), None);
            let measured = |v: u8| CanFrame {
                id: 0x230,
                dlc: 8,
                data: [v, 0, 0, 0, 0, 0, 0, 0],
            };
            plain.on_frame(CanBusId::Hs, measured(0xDD), 4_000);
            assert_eq!(plain.gear_is_park(), Some(true));
            for other in [0xA1, 0xEE, 0x15, 0x12, 0x25] {
                plain.on_frame(CanBusId::Hs, measured(other), 4_010);
                assert_eq!(plain.gear_is_park(), Some(false));
            }
            // A gear out of Park is a KILL, so the same ID on the body bus must not count.
            plain.on_frame(CanBusId::Hs, measured(0xDD), 4_020);
            plain.on_frame(CanBusId::Ms, measured(0xA1), 4_030);
            assert_eq!(plain.gear_is_park(), Some(true));
        });
    }
}
