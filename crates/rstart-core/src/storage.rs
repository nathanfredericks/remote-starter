//! Persistent flash state store, the trip queue and the log sequence store.

#![allow(async_fn_in_trait)]

use core::ops::Range;

use embedded_storage_async::nor_flash::NorFlash;
use rstart_proto::{DistanceQuality, FaultCode, FuelMethod, GpsFix, TripRecord};
use sequential_storage::cache::NoCache;
use sequential_storage::map::{fetch_item, store_item};

use crate::hal::HalError;

/// Fixed-size binary representation length of [`PersistentState`].
pub const PERSISTENT_STATE_BYTES: usize = 80;

/// Room for the largest item in `sec_store`, with its key.
const ITEM_BUF_BYTES: usize = 128;

/// Persisted parked GNSS fix stored in flash across reboots and deep sleep.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PersistedFix {
    /// Latitude in `1e-7` degrees.
    pub lat_e7: i32,
    /// Longitude in `1e-7` degrees.
    pub lon_e7: i32,
    /// Horizontal accuracy estimate in meters.
    pub acc_m: u16,
    /// Unix time (s) when the fix was recorded (`0` = unknown).
    pub unix_s: u32,
    /// `true` if the car may no longer be there.
    pub stale: bool,
}

/// Persisted fuel level reading stored in flash across reboots and deep sleep.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PersistedFuel {
    /// Fuel level in `0.5%` units (`0..=200`).
    pub fuel_pct_x2: u8,
    /// Unix time (s) when the fuel reading was recorded (`0` = unknown).
    pub unix_s: u32,
}

/// Critical controller state persisted across reboots and deep sleep.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistentState {
    /// Last accepted monotonic command counter (anti-replay).
    pub cmd_counter: u64,
    /// `true` if remote start is locked out due to low settled battery voltage.
    pub low_battery_lockout: bool,
    /// Where the car was last parked, if known.
    pub last_parked_fix: Option<PersistedFix>,
    /// Last known fuel level reading, if any.
    pub cached_fuel: Option<PersistedFuel>,
    /// Last known vehicle odometer reading in kilometers, if any.
    pub odometer_km: Option<u32>,
    /// Rolling fuel economy in tenths of L/100 km (`0` means unset; `VehicleCanState`
    /// applies `CanProfileConfig::default_l_per_100km_x10` when `0`).
    pub l_per_100km_x10: u16,
    /// Averaged fuel level (`0.5%` units) over the last 60 s of the previous drive, used to
    /// detect a refuel at the next start.
    pub prev_end_fuel_pct_x2: Option<u8>,
    /// Next trip identifier to assign.
    pub next_trip_id: u32,
    /// Wire tag of the latched hardware fault ([`rstart_proto::FaultCode`]), if any. It
    /// survives a reboot so a module with a known fault keeps refusing starts.
    pub latched_fault: Option<u8>,
    /// Alert sequence epoch, bumped at each boot so alert numbers never repeat.
    pub alert_epoch: u16,
    /// Last known Unix time (s) at the save (`0` = unknown).
    pub last_unix_s: u32,
    /// Data used in the current budget window, in kB.
    pub budget_used_kb: u32,
    /// Time elapsed in the current budget window, in seconds.
    pub budget_elapsed_s: u32,
}

impl PersistentState {
    /// Numbers this boot: the next alert epoch, which every saved state has as 1 or more.
    ///
    /// An erased or unreadable store reads as epoch 0. The last numbers used are then unknown, so
    /// trips and alerts both restart at `random` (the lower half of each range, far from where it
    /// wraps). That keeps them apart from the numbers used before.
    pub fn begin_boot(&mut self, random: u32) {
        if self.alert_epoch == 0 {
            self.next_trip_id = random >> 1;
            self.alert_epoch = (random & 0x7FFF) as u16;
        } else {
            self.alert_epoch = self.alert_epoch.wrapping_add(1);
        }
        self.alert_epoch = self.alert_epoch.max(1);
    }

    /// The fault that refuses starts, if any. A tag this version does not know (saved by a
    /// newer one) still stands for a hardware fault, so it reads as a general one.
    pub fn latched_fault_code(&self) -> Option<FaultCode> {
        self.latched_fault
            .map(|tag| FaultCode::from_u8(tag).unwrap_or(FaultCode::FailSafeSelfTestFailed))
    }

    /// Encodes [`PersistentState`] into a fixed-size little-endian byte array.
    pub fn encode(&self) -> [u8; PERSISTENT_STATE_BYTES] {
        let mut buf = [0u8; PERSISTENT_STATE_BYTES];
        buf[0..8].copy_from_slice(&self.cmd_counter.to_le_bytes());
        // Bytes 8..12 reserved (0).
        buf[12] = u8::from(self.low_battery_lockout);
        if let Some(fix) = self.last_parked_fix {
            buf[13] = 1;
            buf[14..18].copy_from_slice(&fix.lat_e7.to_le_bytes());
            buf[18..22].copy_from_slice(&fix.lon_e7.to_le_bytes());
            buf[22..24].copy_from_slice(&fix.acc_m.to_le_bytes());
            buf[24..28].copy_from_slice(&fix.unix_s.to_le_bytes());
            // 0 means the place is not in doubt. Bytes 29..32 reserved (0).
            buf[28] = u8::from(fix.stale);
        }
        if let Some(fuel) = self.cached_fuel {
            buf[32] = 1;
            buf[33] = fuel.fuel_pct_x2;
            // Bytes 38..42 reserved (0).
            buf[34..38].copy_from_slice(&fuel.unix_s.to_le_bytes());
        }
        // Bytes 42..46 reserved (0).
        if let Some(odo) = self.odometer_km {
            buf[46] = 1;
            buf[47..51].copy_from_slice(&odo.to_le_bytes());
        }
        buf[51..53].copy_from_slice(&self.l_per_100km_x10.to_le_bytes());
        if let Some(pct) = self.prev_end_fuel_pct_x2 {
            buf[53] = 1;
            buf[54] = pct;
        }
        // Byte 55: latched fault tag + 1 (0 = none).
        buf[55] = self.latched_fault.map_or(0, |t| t.saturating_add(1));
        buf[56..60].copy_from_slice(&self.next_trip_id.to_le_bytes());
        buf[60..62].copy_from_slice(&self.alert_epoch.to_le_bytes());
        buf[62..66].copy_from_slice(&self.last_unix_s.to_le_bytes());
        buf[66..70].copy_from_slice(&self.budget_used_kb.to_le_bytes());
        buf[70..74].copy_from_slice(&self.budget_elapsed_s.to_le_bytes());
        // Bytes 74..80 reserved (0).
        buf
    }

    /// Decodes [`PersistentState`] from a little-endian byte slice.
    ///
    /// Preserves `l_per_100km_x10 == 0` as unset so `VehicleCanState` applies the
    /// active `CanProfileConfig::default_l_per_100km_x10`.
    ///
    /// A shorter record is an error: starts are then refused until `sec_store` is erased.
    pub fn decode(buf: &[u8]) -> Result<Self, HalError> {
        if buf.len() < PERSISTENT_STATE_BYTES {
            return Err(HalError::StorageError);
        }
        let cmd_counter =
            u64::from_le_bytes(buf[0..8].try_into().map_err(|_| HalError::StorageError)?);
        let low_battery_lockout = buf[12] != 0;
        let last_parked_fix = if buf[13] != 0 {
            let lat_e7 =
                i32::from_le_bytes(buf[14..18].try_into().map_err(|_| HalError::StorageError)?);
            let lon_e7 =
                i32::from_le_bytes(buf[18..22].try_into().map_err(|_| HalError::StorageError)?);
            let acc_m =
                u16::from_le_bytes(buf[22..24].try_into().map_err(|_| HalError::StorageError)?);
            let unix_s = get_u32(buf, 24);
            Some(PersistedFix {
                lat_e7,
                lon_e7,
                acc_m,
                unix_s,
                stale: buf[28] != 0,
            })
        } else {
            None
        };
        let cached_fuel = if buf[32] != 0 {
            let fuel_pct_x2 = buf[33];
            let unix_s = get_u32(buf, 34);
            Some(PersistedFuel {
                fuel_pct_x2,
                unix_s,
            })
        } else {
            None
        };
        let odometer_km = if buf[46] != 0 {
            Some(u32::from_le_bytes(
                buf[47..51].try_into().map_err(|_| HalError::StorageError)?,
            ))
        } else {
            None
        };
        let l_per_100km_x10 =
            u16::from_le_bytes(buf[51..53].try_into().map_err(|_| HalError::StorageError)?);
        let prev_end_fuel_pct_x2 = if buf[53] != 0 { Some(buf[54]) } else { None };
        let latched_fault = buf[55].checked_sub(1);

        Ok(Self {
            cmd_counter,
            low_battery_lockout,
            last_parked_fix,
            cached_fuel,
            odometer_km,
            l_per_100km_x10,
            prev_end_fuel_pct_x2,
            next_trip_id: get_u32(buf, 56),
            latched_fault,
            alert_epoch: u16::from_le_bytes([buf[60], buf[61]]),
            last_unix_s: get_u32(buf, 62),
            budget_used_kb: get_u32(buf, 66),
            budget_elapsed_s: get_u32(buf, 70),
        })
    }
}

/// Async persistence interface for [`PersistentState`].
pub trait StateStore {
    /// Loads the latest persisted controller state (or [`PersistentState::default`] if empty).
    async fn load(&mut self) -> Result<PersistentState, HalError>;
    /// Persists `state` durably to non-volatile storage.
    async fn save(&mut self, state: &PersistentState) -> Result<(), HalError>;
}

/// Wear-leveled NOR flash implementation backed by `sequential-storage`.
pub struct FlashPersistence<F> {
    flash: F,
    range: Range<u32>,
    read_only: bool,
    /// The last [`TripStore::load_trips`] failed, so unsent trips may still be stored.
    trips_unread: bool,
    undecodable_trips: usize,
}

impl<F: NorFlash> FlashPersistence<F> {
    const STATE_KEY: u8 = 1;

    /// Creates a new wear-leveled [`FlashPersistence`] over `range` of `flash`.
    pub const fn new(flash: F, range: Range<u32>) -> Self {
        Self {
            flash,
            range,
            read_only: false,
            trips_unread: false,
            undecodable_trips: 0,
        }
    }

    /// Makes every later save fail without touching flash. Used when [`StateStore::load`]
    /// failed: saving defaults would hide the damage from the next boot and restart the
    /// command counter at 0.
    pub fn set_read_only(&mut self) {
        self.read_only = true;
    }

    /// Records the last [`TripStore::load_trips`] left out because this version cannot decode
    /// them.
    pub const fn undecodable_trips(&self) -> usize {
        self.undecodable_trips
    }

    /// The flash, and the part of it that this store shares with [`crate::IdleQueue`].
    pub(crate) fn parts(&mut self) -> (&mut F, Range<u32>) {
        (&mut self.flash, self.range.clone())
    }

    async fn fetch<'b>(
        &mut self,
        key: u8,
        buf: &'b mut [u8; ITEM_BUF_BYTES],
    ) -> Result<Option<&'b [u8]>, HalError> {
        let (cache, range) = (&mut NoCache::new(), self.range.clone());
        fetch_item(&mut self.flash, range, cache, buf, &key)
            .await
            .map_err(|_| HalError::StorageError)
    }

    async fn store(&mut self, key: u8, bytes: &[u8]) -> Result<(), HalError> {
        if self.read_only {
            return Err(HalError::StorageError);
        }
        let (cache, buf) = (&mut NoCache::new(), &mut [0; ITEM_BUF_BYTES]);
        store_item(
            &mut self.flash,
            self.range.clone(),
            cache,
            buf,
            &key,
            &bytes,
        )
        .await
        .map_err(|_| HalError::StorageError)
    }
}

impl<F: NorFlash> StateStore for FlashPersistence<F> {
    async fn load(&mut self) -> Result<PersistentState, HalError> {
        match self
            .fetch(Self::STATE_KEY, &mut [0; ITEM_BUF_BYTES])
            .await?
        {
            Some(bytes) => PersistentState::decode(bytes),
            None => Ok(PersistentState::default()),
        }
    }

    async fn save(&mut self, state: &PersistentState) -> Result<(), HalError> {
        self.store(Self::STATE_KEY, &state.encode()).await
    }
}

/// Number of [`TripRecord`]s retained by a [`TripQueue`]. Each has its own flash key from `0x21`
/// up, so 31 is the most that fits below the log sequence (`0x40`).
pub const TRIP_QUEUE_CAP: usize = 31;

/// Fixed-size binary length of one encoded [`TripRecord`].
pub const TRIP_RECORD_BYTES: usize = 64;

const EMPTY_TRIP: TripRecord = TripRecord {
    trip_id: 0,
    start_unix: 0,
    end_unix: 0,
    duration_s: 0,
    start_fix: None,
    end_fix: None,
    odo_start_km: 0,
    odo_end_km: 0,
    distance_m: 0,
    distance_quality: DistanceQuality::Legacy,
    fuel_used_ml: 0,
    fuel_method: FuelMethod::Unknown,
    fuel_start_pct_x2: 0xFF,
    fuel_end_pct_x2: 0xFF,
    max_speed_kmh: 0,
};

fn put_fix(buf: &mut [u8], fix: Option<GpsFix>) {
    if let Some(f) = fix {
        buf[0] = 1;
        buf[1..5].copy_from_slice(&f.lat_e7.to_le_bytes());
        buf[5..9].copy_from_slice(&f.lon_e7.to_le_bytes());
        buf[9..11].copy_from_slice(&f.accuracy_m.to_le_bytes());
        buf[11..13].copy_from_slice(&f.age_s.to_le_bytes());
    }
}

fn get_fix(buf: &[u8]) -> Option<GpsFix> {
    if buf[0] == 0 {
        return None;
    }
    Some(GpsFix {
        lat_e7: i32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]),
        lon_e7: i32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]),
        accuracy_m: u16::from_le_bytes([buf[9], buf[10]]),
        age_s: u16::from_le_bytes([buf[11], buf[12]]),
    })
}

fn get_u32(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
}

/// Encodes a [`TripRecord`] into its fixed 64-byte flash representation.
pub fn encode_trip(t: &TripRecord) -> [u8; TRIP_RECORD_BYTES] {
    let mut b = [0u8; TRIP_RECORD_BYTES];
    b[0] = 1; // record version
    b[1..5].copy_from_slice(&t.trip_id.to_le_bytes());
    b[5..9].copy_from_slice(&t.start_unix.to_le_bytes());
    b[9..13].copy_from_slice(&t.end_unix.to_le_bytes());
    b[13..17].copy_from_slice(&t.duration_s.to_le_bytes());
    put_fix(&mut b[17..30], t.start_fix);
    put_fix(&mut b[30..43], t.end_fix);
    b[43..47].copy_from_slice(&t.odo_start_km.to_le_bytes());
    b[47..51].copy_from_slice(&t.odo_end_km.to_le_bytes());
    b[51..55].copy_from_slice(&t.distance_m.to_le_bytes());
    b[55..59].copy_from_slice(&t.fuel_used_ml.to_le_bytes());
    b[59] = t.fuel_method.to_u8();
    b[60] = t.fuel_start_pct_x2;
    b[61] = t.fuel_end_pct_x2;
    b[62] = t.max_speed_kmh;
    // A 0 in this byte decodes as Legacy.
    b[63] = t.distance_quality.to_u8();
    b
}

/// Decodes a [`TripRecord`] from its fixed 64-byte flash representation.
pub fn decode_trip(b: &[u8]) -> Result<TripRecord, HalError> {
    if b.len() < TRIP_RECORD_BYTES || b[0] != 1 {
        return Err(HalError::StorageError);
    }
    Ok(TripRecord {
        trip_id: get_u32(b, 1),
        start_unix: get_u32(b, 5),
        end_unix: get_u32(b, 9),
        duration_s: get_u32(b, 13),
        start_fix: get_fix(&b[17..30]),
        end_fix: get_fix(&b[30..43]),
        odo_start_km: get_u32(b, 43),
        odo_end_km: get_u32(b, 47),
        distance_m: get_u32(b, 51),
        distance_quality: DistanceQuality::from_u8(b[63]).map_err(|_| HalError::StorageError)?,
        fuel_used_ml: get_u32(b, 55),
        fuel_method: FuelMethod::from_u8(b[59]).map_err(|_| HalError::StorageError)?,
        fuel_start_pct_x2: b[60],
        fuel_end_pct_x2: b[61],
        max_speed_kmh: b[62],
    })
}

/// Bounded zero-allocation ring of up to [`TRIP_QUEUE_CAP`] unsent [`TripRecord`]s.
///
/// Records are removed only by [`TripQueue::ack`] (on `Packet::TripAck`); when full, the
/// oldest unsent record is evicted to make room.
#[derive(Clone, Debug)]
pub struct TripQueue {
    buf: [TripRecord; TRIP_QUEUE_CAP],
    head: usize,
    len: usize,
}

impl Default for TripQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl TripQueue {
    /// Creates an empty [`TripQueue`].
    pub const fn new() -> Self {
        Self {
            buf: [EMPTY_TRIP; TRIP_QUEUE_CAP],
            head: 0,
            len: 0,
        }
    }

    /// Returns the number of queued (unacknowledged) records.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no records are queued.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends a record; if full, evicts the oldest and returns `true`.
    pub fn push(&mut self, rec: TripRecord) -> bool {
        if self.len == TRIP_QUEUE_CAP {
            self.buf[self.head] = rec;
            self.head = (self.head + 1) % TRIP_QUEUE_CAP;
            true
        } else {
            let tail = (self.head + self.len) % TRIP_QUEUE_CAP;
            self.buf[tail] = rec;
            self.len += 1;
            false
        }
    }

    /// Returns the `idx`-th oldest queued record (`0` = oldest).
    pub fn get(&self, idx: usize) -> Option<&TripRecord> {
        if idx >= self.len {
            return None;
        }
        Some(&self.buf[(self.head + idx) % TRIP_QUEUE_CAP])
    }

    /// The number for the next trip. It is `saved`, unless power failed after the newest trip
    /// was stored and before the state record was: that trip then still has the saved number.
    pub fn next_trip_id(&self, saved: u32) -> u32 {
        let newest = self.len.checked_sub(1).and_then(|i| self.get(i));
        newest.map_or(saved, |trip| saved.max(trip.trip_id.wrapping_add(1)))
    }

    /// Returns the oldest queued record without removing it.
    pub fn peek_oldest(&self) -> Option<&TripRecord> {
        self.get(0)
    }

    /// Removes the record with `trip_id` (acknowledged by the relay), preserving order.
    /// Returns `true` if a record was removed.
    pub fn ack(&mut self, trip_id: u32) -> bool {
        let Some(pos) =
            (0..self.len).find(|&i| self.buf[(self.head + i) % TRIP_QUEUE_CAP].trip_id == trip_id)
        else {
            return false;
        };
        for i in pos + 1..self.len {
            let next = self.buf[(self.head + i) % TRIP_QUEUE_CAP];
            self.buf[(self.head + i - 1) % TRIP_QUEUE_CAP] = next;
        }
        self.len -= 1;
        true
    }
}

/// Async persistence interface for the unsent [`TripQueue`].
pub trait TripStore {
    /// Loads the persisted trip queue (empty if none was stored), without the records this
    /// version cannot decode.
    async fn load_trips(&mut self) -> Result<TripQueue, HalError>;
    /// Persists the queue durably (call after every push and after every ack). It replaces the
    /// stored queue, so it fails while that could not be loaded.
    async fn save_trips(&mut self, queue: &TripQueue) -> Result<(), HalError>;
}

impl<F: NorFlash> FlashPersistence<F> {
    const TRIP_META_KEY: u8 = 0x20;
    const TRIP_SLOT_KEY_BASE: u8 = 0x21;
}

impl<F: NorFlash> TripStore for FlashPersistence<F> {
    async fn load_trips(&mut self) -> Result<TripQueue, HalError> {
        self.trips_unread = true;
        self.undecodable_trips = 0;
        let len = self
            .fetch(Self::TRIP_META_KEY, &mut [0; ITEM_BUF_BYTES])
            .await?
            .and_then(|meta| meta.first())
            .map_or(0, |&len| usize::from(len).min(TRIP_QUEUE_CAP));
        let mut q = TripQueue::new();
        for i in 0..len {
            let key = Self::TRIP_SLOT_KEY_BASE + i as u8;
            match self
                .fetch(key, &mut [0; ITEM_BUF_BYTES])
                .await?
                .map(decode_trip)
            {
                Some(Ok(rec)) => {
                    q.push(rec);
                }
                Some(Err(_)) => self.undecodable_trips += 1,
                None => {}
            }
        }
        self.trips_unread = false;
        Ok(q)
    }

    async fn save_trips(&mut self, queue: &TripQueue) -> Result<(), HalError> {
        if self.trips_unread {
            return Err(HalError::StorageError);
        }
        for i in 0..queue.len() {
            let Some(rec) = queue.get(i) else { break };
            let key = Self::TRIP_SLOT_KEY_BASE + i as u8;
            self.store(key, &encode_trip(rec)).await?;
        }
        self.store(Self::TRIP_META_KEY, &[queue.len() as u8]).await
    }
}

/// Encoded length of a [`LogSeqState`] (`[ceiling u32][flags u8]`).
pub const LOG_SEQ_STATE_BYTES: usize = 5;

/// Sequence state of the offline log ([`crate::offline_log::OfflineLog`]) kept outside the
/// log's own flash ranges, so record seqs are never reused even after every record was
/// acknowledged and popped.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct LogSeqState {
    /// Every record seq below this value may already have been used.
    pub seq_ceiling: u32,
    /// Records were dropped and the relay has not been told yet.
    pub history_gap: bool,
}

impl LogSeqState {
    /// Encodes the state as `[seq_ceiling u32 LE][flags u8]`.
    pub fn encode(&self) -> [u8; LOG_SEQ_STATE_BYTES] {
        let c = self.seq_ceiling.to_le_bytes();
        [c[0], c[1], c[2], c[3], u8::from(self.history_gap)]
    }

    /// Decodes a state written by [`Self::encode`].
    pub fn decode(buf: &[u8]) -> Result<Self, HalError> {
        if buf.len() != LOG_SEQ_STATE_BYTES {
            return Err(HalError::StorageError);
        }
        Ok(Self {
            seq_ceiling: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            history_gap: buf[4] & 1 != 0,
        })
    }
}

/// Async persistence interface for the offline log's [`LogSeqState`].
pub trait LogSeqStore {
    /// Loads the stored state ([`LogSeqState::default`] if none was stored).
    async fn load_log_seq(&mut self) -> Result<LogSeqState, HalError>;
    /// Persists `state` durably.
    async fn save_log_seq(&mut self, state: &LogSeqState) -> Result<(), HalError>;
}

/// `None` while flash may not be written: every call fails.
impl<S: LogSeqStore> LogSeqStore for Option<&mut S> {
    async fn load_log_seq(&mut self) -> Result<LogSeqState, HalError> {
        match self {
            Some(store) => store.load_log_seq().await,
            None => Err(HalError::StorageError),
        }
    }

    async fn save_log_seq(&mut self, state: &LogSeqState) -> Result<(), HalError> {
        match self {
            Some(store) => store.save_log_seq(state).await,
            None => Err(HalError::StorageError),
        }
    }
}

impl<F: NorFlash> FlashPersistence<F> {
    const LOG_SEQ_KEY: u8 = 0x40;
}

impl<F: NorFlash> LogSeqStore for FlashPersistence<F> {
    async fn load_log_seq(&mut self) -> Result<LogSeqState, HalError> {
        match self
            .fetch(Self::LOG_SEQ_KEY, &mut [0; ITEM_BUF_BYTES])
            .await?
        {
            Some(bytes) => LogSeqState::decode(bytes),
            None => Ok(LogSeqState::default()),
        }
    }

    async fn save_log_seq(&mut self, state: &LogSeqState) -> Result<(), HalError> {
        self.store(Self::LOG_SEQ_KEY, &state.encode()).await
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use embassy_futures::block_on;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::offline_log::{MemFlash, MEM_FLASH_PAGE};
    use crate::testing::{trip, InMemoryStateStore};

    /// Size of `sec_store` in the firmware's partition table.
    const STORE_BYTES: usize = 8 * MEM_FLASH_PAGE;

    fn erased_store() -> Vec<u8> {
        vec![0xFF; STORE_BYTES]
    }

    /// A store freshly opened over `mem`, as after a reboot.
    fn open(mem: &mut [u8]) -> FlashPersistence<MemFlash<'_>> {
        FlashPersistence::new(MemFlash::new(mem), 0..STORE_BYTES as u32)
    }

    #[test]
    fn an_erased_store_restarts_numbers_at_random_and_a_saved_one_counts_on() {
        let mut mem = erased_store();
        block_on(async {
            let mut store = open(&mut mem);
            let mut state = store.load().await.unwrap();
            state.begin_boot(0x8765_4321);
            assert_eq!(state.next_trip_id, 0x43B2_A190);
            assert_eq!(state.alert_epoch, 0x4321);
            store.save(&state).await.unwrap();

            let mut state = open(&mut mem).load().await.unwrap();
            state.begin_boot(0xFFFF_FFFF);
            assert_eq!(state.next_trip_id, 0x43B2_A190);
            assert_eq!(state.alert_epoch, 0x4322);
        });
    }

    /// A record with the mark byte unset and a parked place at 44.6476, -63.5806.
    const RECORD_WITHOUT_MARK: [u8; PERSISTENT_STATE_BYTES] = [
        42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 224, 174, 156, 26, 208, 94, 26, 218, 8, 0, 64,
        11, 28, 107, 0, 0, 0, 0, 1, 120, 164, 11, 28, 107, 0, 0, 0, 0, 0, 0, 0, 0, 1, 209, 90, 2,
        0, 84, 0, 1, 97, 14, 210, 4, 0, 0, 239, 190, 8, 12, 28, 107, 0, 200, 0, 0, 128, 132, 30, 0,
        0, 0, 0, 0, 0, 0,
    ];

    #[test]
    fn a_record_without_the_mark_of_a_doubtful_place_loads_as_not_out_of_date() {
        let parked = PersistentState::decode(&RECORD_WITHOUT_MARK).unwrap();
        let fix = parked.last_parked_fix.unwrap();
        assert_eq!((fix.lat_e7, fix.lon_e7), (446_476_000, -635_806_000));
        assert_eq!(
            (fix.acc_m, fix.unix_s, fix.stale),
            (8, 1_797_000_000, false)
        );
        assert_eq!(parked.encode(), RECORD_WITHOUT_MARK);
    }

    #[test]
    fn the_reserved_bytes_are_ignored_and_saved_as_0() {
        let mut record = RECORD_WITHOUT_MARK;
        for reserved in [8..12, 29..32, 38..46, 74..80] {
            record[reserved].fill(0xA5);
        }
        let state = PersistentState::decode(&record).unwrap();
        assert_eq!(state.encode(), RECORD_WITHOUT_MARK);
    }

    #[test]
    fn the_mark_of_a_doubtful_place_changes_only_a_byte_older_code_does_not_read() {
        let mut marked = PersistentState::decode(&RECORD_WITHOUT_MARK).unwrap();
        marked.last_parked_fix.as_mut().unwrap().stale = true;
        let mut record = RECORD_WITHOUT_MARK;
        record[28] = 1;
        assert_eq!(marked.encode(), record);
        assert_eq!(PersistentState::decode(&record), Ok(marked));
    }

    #[test]
    fn a_latched_fault_with_an_unknown_tag_still_refuses_starts() {
        let with_tag = |latched_fault| PersistentState {
            latched_fault,
            ..PersistentState::default()
        };
        assert_eq!(with_tag(None).latched_fault_code(), None);
        assert_eq!(
            with_tag(Some(10)).latched_fault_code(),
            Some(FaultCode::StartStuck)
        );
        // A tag from a newer version, and a retired one.
        for tag in [200, 12] {
            assert_eq!(
                with_tag(Some(tag)).latched_fault_code(),
                Some(FaultCode::FailSafeSelfTestFailed)
            );
        }
    }

    /// `trip(5)` in flash.
    const TRIP_RECORD: [u8; TRIP_RECORD_BYTES] = [
        1, 5, 0, 0, 0, 5, 210, 73, 107, 0, 0, 0, 0, 93, 2, 0, 0, 1, 64, 50, 195, 26, 64, 171, 38,
        218, 5, 0, 0, 0, 1, 255, 255, 255, 255, 2, 0, 0, 0, 5, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0,
        57, 48, 0, 0, 231, 3, 0, 0, 3, 255, 20, 130, 0,
    ];

    #[test]
    fn everything_saved_keeps_its_key_and_its_bytes() {
        let mut mem = erased_store();
        block_on(async {
            let mut store = open(&mut mem);
            let state = PersistentState::decode(&RECORD_WITHOUT_MARK).unwrap();
            store.save(&state).await.unwrap();
            let mut queue = trips([4]);
            queue.push(trip(5));
            store.save_trips(&queue).await.unwrap();
            let seq = LogSeqState {
                seq_ceiling: 0x0102_0304,
                history_gap: true,
            };
            store.save_log_seq(&seq).await.unwrap();

            let saved: [(u8, &[u8]); 4] = [
                (1, &RECORD_WITHOUT_MARK),
                (0x20, &[2]),
                (0x22, &TRIP_RECORD),
                (0x40, &[4, 3, 2, 1, 1]),
            ];
            for (key, bytes) in saved {
                let mut buf = [0; 128];
                let found: Option<&[u8]> = fetch_item(
                    &mut store.flash,
                    0..STORE_BYTES as u32,
                    &mut NoCache::new(),
                    &mut buf,
                    &key,
                )
                .await
                .unwrap();
                assert_eq!(found, Some(bytes), "key {key:#x}");
            }
        });
    }

    fn trips(ids: impl IntoIterator<Item = u32>) -> TripQueue {
        let mut queue = TripQueue::new();
        for trip_id in ids {
            queue.push(TripRecord {
                trip_id,
                ..EMPTY_TRIP
            });
        }
        queue
    }

    /// Oldest first.
    fn contents(queue: TripQueue) -> Vec<TripRecord> {
        (0..queue.len()).map(|i| *queue.get(i).unwrap()).collect()
    }

    #[test]
    fn thirty_one_unsent_trips_survive_many_saves_beside_everything_else_stored() {
        let mut mem = erased_store();
        let queue = trips(1..=31);
        block_on(async {
            let mut store = open(&mut mem);
            // The idle queue's 16 slots (`idle_queue.rs`), each at its largest.
            for key in 0x50..=0x5Fu8 {
                store_item(
                    &mut store.flash,
                    0..STORE_BYTES as u32,
                    &mut NoCache::new(),
                    &mut [0; 128],
                    &key,
                    &[key; 64].as_slice(),
                )
                .await
                .unwrap();
            }
            store.save_log_seq(&LogSeqState::default()).await.unwrap();
            for epoch in 1..=30 {
                let state = PersistentState {
                    alert_epoch: epoch,
                    ..PersistentState::default()
                };
                store.save(&state).await.unwrap();
                store.save_trips(&queue).await.unwrap();
            }

            let mut store = open(&mut mem);
            assert_eq!(store.load().await.unwrap().alert_epoch, 30);
            let stored = store.load_trips().await.unwrap();
            assert_eq!(stored.len(), 31);
            assert_eq!(contents(stored), contents(queue));
            for key in 0x50..=0x5Fu8 {
                let mut buf = [0; 128];
                let idle: Option<&[u8]> = fetch_item(
                    &mut store.flash,
                    0..STORE_BYTES as u32,
                    &mut NoCache::new(),
                    &mut buf,
                    &key,
                )
                .await
                .unwrap();
                assert_eq!(idle, Some([key; 64].as_slice()));
            }
        });
    }

    #[test]
    fn a_trip_that_does_not_decode_leaves_the_others_loaded() {
        let mut mem = erased_store();
        block_on(async {
            let mut store = open(&mut mem);
            store.save_trips(&trips([1, 2, 3])).await.unwrap();
            // Trip 2 as a newer version might write it, with a distance quality unknown here.
            let mut newer = encode_trip(trips([2]).get(0).unwrap());
            newer[63] = 200;
            store_item(
                &mut store.flash,
                0..STORE_BYTES as u32,
                &mut NoCache::new(),
                &mut [0; 128],
                &(FlashPersistence::<MemFlash<'_>>::TRIP_SLOT_KEY_BASE + 1),
                &newer.as_slice(),
            )
            .await
            .unwrap();

            let mut store = open(&mut mem);
            let loaded = store.load_trips().await.unwrap();
            assert_eq!(contents(loaded), contents(trips([1, 3])));
            assert_eq!(store.undecodable_trips(), 1);
        });
    }

    #[test]
    fn trips_that_could_not_be_read_are_not_overwritten() {
        let mut mem = erased_store();
        block_on(async {
            open(&mut mem).save_trips(&trips([1, 2])).await.unwrap();

            let mut store = open(&mut mem);
            store.flash.fail_next_read();
            assert!(store.load_trips().await.is_err());
            assert!(store.save_trips(&trips([3])).await.is_err());
            let loaded = store.load_trips().await.unwrap();
            assert_eq!(contents(loaded), contents(trips([1, 2])));
            store.save_trips(&trips([1, 2, 3])).await.unwrap();

            let loaded = open(&mut mem).load_trips().await.unwrap();
            assert_eq!(contents(loaded), contents(trips([1, 2, 3])));
        });
    }

    #[test]
    fn a_trip_stored_just_before_a_power_loss_keeps_its_number_to_itself() {
        let mut mem = erased_store();
        block_on(async {
            let saved = PersistentState {
                next_trip_id: 57,
                ..PersistentState::default()
            };
            open(&mut mem).save(&saved).await.unwrap();
            // Trip 57 ends and is stored; power fails before `next_trip_id: 58` is.
            open(&mut mem).save_trips(&trips([56, 57])).await.unwrap();

            let mut store = open(&mut mem);
            let saved = store.load().await.unwrap().next_trip_id;
            let queue = store.load_trips().await.unwrap();
            assert_eq!(queue.next_trip_id(saved), 58);
        });
    }

    #[test]
    fn the_saved_trip_number_is_used_when_it_is_ahead_of_the_queue() {
        assert_eq!(trips([]).next_trip_id(57), 57);
        assert_eq!(trips([55, 56]).next_trip_id(57), 57);
        assert_eq!(trips([12]).next_trip_id(57), 57);
        assert_eq!(trips([u32::MAX]).next_trip_id(0), 0);
    }

    #[test]
    fn the_alert_epoch_is_never_0() {
        let mut erased = PersistentState::default();
        erased.begin_boot(0x8000);
        assert_eq!(erased.alert_epoch, 1);
        let mut last = PersistentState {
            alert_epoch: u16::MAX,
            ..PersistentState::default()
        };
        last.begin_boot(7);
        assert_eq!(last.alert_epoch, 1);
    }

    #[test]
    fn persistent_state_odometer_and_econ_codec() {
        let state = PersistentState {
            cmd_counter: 42,
            low_battery_lockout: true,
            last_parked_fix: Some(PersistedFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                acc_m: 8,
                unix_s: 1_797_000_000,
                stale: true,
            }),
            cached_fuel: Some(PersistedFuel {
                fuel_pct_x2: 120,
                unix_s: 1_797_000_100,
            }),
            odometer_km: Some(154_321),
            l_per_100km_x10: 84,
            prev_end_fuel_pct_x2: Some(97),
            next_trip_id: 1234,
            latched_fault: Some(13),
            alert_epoch: 0xBEEF,
            last_unix_s: 1_797_000_200,
            budget_used_kb: 51_200,
            budget_elapsed_s: 2_000_000,
        };
        let encoded = state.encode();
        let mut record = RECORD_WITHOUT_MARK;
        record[28] = 1;
        assert_eq!(encoded, record);
        let decoded = PersistentState::decode(&encoded).unwrap();
        assert_eq!(decoded, state);

        // A shorter record (an older layout, or damage) is refused.
        for len in [0, 56, 64, 79] {
            assert!(PersistentState::decode(&encoded[..len]).is_err());
        }
    }

    #[test]
    fn trip_queue_ring_and_ack_removal() {
        let mut q = TripQueue::new();
        assert!(q.is_empty());
        assert_eq!(q.peek_oldest(), None);
        for id in 1..=3 {
            assert!(!q.push(trip(id)));
        }
        assert!(!q.is_empty());
        assert_eq!(q.len(), 3);
        assert_eq!(q.peek_oldest().unwrap().trip_id, 1);

        assert_eq!(q.get(2), Some(&trip(3)));

        // Ack removes only the acknowledged record (middle), preserving order; unknown ids ignored.
        assert!(q.ack(2));
        assert!(!q.ack(2));
        assert!(!q.ack(99));
        assert_eq!(q.len(), 2);
        assert_eq!(q.get(0).unwrap().trip_id, 1);
        assert_eq!(q.get(1).unwrap().trip_id, 3);

        // Records stay queued until acked (peek does not remove).
        assert_eq!(q.peek_oldest().unwrap().trip_id, 1);
        assert!(q.ack(1));
        assert_eq!(q.peek_oldest().unwrap().trip_id, 3);

        // Ring overflow evicts the oldest.
        let mut q = TripQueue::new();
        let cap = TRIP_QUEUE_CAP as u32;
        for id in 0..cap {
            assert!(!q.push(trip(id)));
        }
        assert!(q.push(trip(cap)));
        assert_eq!(q.len(), TRIP_QUEUE_CAP);
        assert_eq!(q.get(0).unwrap().trip_id, 1);
        assert_eq!(q.get(TRIP_QUEUE_CAP - 1).unwrap().trip_id, cap);
    }

    #[test]
    fn a_full_queue_loses_only_its_oldest_trips_and_an_ack_only_its_own() {
        let mut queue = trips(1..=33);
        assert_eq!(contents(queue.clone()), contents(trips(3..=33)));
        assert!(queue.ack(5));
        assert_eq!(contents(queue), contents(trips((3..=4).chain(6..=33))));
    }

    #[test]
    fn a_damaged_trip_record_is_refused() {
        let good = encode_trip(&trip(3));
        assert_eq!(decode_trip(&good), Ok(trip(3)));
        assert!(decode_trip(&good[..TRIP_RECORD_BYTES - 1]).is_err());
        let mut unknown_version = good;
        unknown_version[0] = 9;
        assert!(decode_trip(&unknown_version).is_err());
    }

    #[test]
    fn a_log_state_is_read_as_it_was_saved_with_and_without_a_gap() {
        for history_gap in [false, true] {
            let state = LogSeqState {
                seq_ceiling: 0x0102_0304,
                history_gap,
            };
            assert!(LogSeqState::decode(&state.encode()) == Ok(state));
        }
        assert!(LogSeqState::decode(&[0; LOG_SEQ_STATE_BYTES - 1]).is_err());
    }

    #[test]
    fn trip_store_persists_queue_across_load() {
        block_on(async {
            let mut store = InMemoryStateStore::default();
            assert!(store.load_trips().await.unwrap().is_empty());
            let mut q = TripQueue::new();
            q.push(trip(4));
            q.push(trip(5));
            store.save_trips(&q).await.unwrap();
            let mut loaded = store.load_trips().await.unwrap();
            assert_eq!(contents(loaded.clone()), contents(q.clone()));
            assert!(loaded.ack(4));
            store.save_trips(&loaded).await.unwrap();
            assert_eq!(store.load_trips().await.unwrap().len(), 1);
            store.fail_writes = true;
            assert!(store.save_trips(&q).await.is_err());
        });
    }
}

#[test]
fn trip_distance_quality_flash() {
    use DistanceQuality::*;
    let mut bytes = encode_trip(&EMPTY_TRIP);
    assert_eq!(bytes[63], 0);
    for (i, quality) in [Legacy, Odometer, Estimated, Incomplete, Unavailable]
        .into_iter()
        .enumerate()
    {
        bytes[63] = i as u8;
        let trip = decode_trip(&bytes).unwrap();
        assert_eq!(trip.distance_quality, quality);
        assert_eq!(encode_trip(&trip), bytes);
    }
    bytes[63] = 5;
    assert!(decode_trip(&bytes).is_err());
}
