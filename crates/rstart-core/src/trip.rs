//! Park-event detection, trip recording (with MAF / level-delta / estimated fuel use), refuel
//! detection, and sending the finished trips.
//!
//! These types are pure state machines: the caller feeds them the latest decoded CAN state each
//! loop iteration and forwards the events they return (an [`AlertEvent`] or a
//! [`TripRecord`]) to the network layer.

use rstart_proto::{
    AlertEvent, DistanceQuality, FuelMethod, GpsFix, Packet, ParkSource, TripRecord,
    UNKNOWN_FUEL_X2,
};

use crate::config::CanProfileConfig;
use crate::net::ResendTimer;
use crate::power_gps::StoredFix;

/// Whether this authenticated relay session supports trip quality. Reset on reconnect.
#[derive(Default)]
enum DistanceSupport {
    #[default]
    Unknown,
    /// Probes sent so far, and when the newest one times out (ms).
    Waiting(u8, u64),
    Supported,
}

impl DistanceSupport {
    /// Probes sent before the relay is taken to be an old one: a probe or its reply can be
    /// lost, or take longer than one wait.
    const PROBES: u8 = 3;

    /// The relay answered a probe of this session.
    fn confirm(&mut self) {
        *self = Self::Supported;
    }

    /// Only the transmitted copy can lose quality. The flash queue owns the original.
    fn outbound(&mut self, now_ms: u64, mut trip: TripRecord) -> Option<Packet> {
        if trip.distance_quality != DistanceQuality::Legacy {
            let sent = match *self {
                Self::Supported => return Some(Packet::TripPush(trip)),
                Self::Waiting(_, deadline) if now_ms < deadline => return None,
                Self::Waiting(sent, _) => sent,
                Self::Unknown => 0,
            };
            if sent < Self::PROBES {
                *self = Self::Waiting(sent + 1, now_ms.saturating_add(3_000));
                return Some(Packet::DistanceProbe);
            }
            // No answer: this trip goes without its quality. The answers may only have been
            // lost, so the next one asks again.
            *self = Self::Unknown;
            trip.distance_quality = DistanceQuality::Legacy;
        }
        Some(Packet::TripPush(trip))
    }
}

/// Sends the oldest finished trip, again and again until its `TripAck`.
#[derive(Default)]
pub struct TripSender {
    distance: DistanceSupport,
    resend: ResendTimer,
}

impl TripSender {
    /// A new session: whatever is unacknowledged goes again at once, and the relay may be
    /// another one than before.
    pub fn on_new_session(&mut self) {
        self.distance = DistanceSupport::Unknown;
        self.resend.send_now();
    }

    /// The relay knows the quality of a distance (`DistanceSupported`).
    pub fn on_distance_supported(&mut self) {
        self.distance.confirm();
    }

    /// What to send now for the `oldest` unacknowledged trip: the trip, or first the question
    /// whether the relay knows the quality of its distance.
    pub fn next(&mut self, now_ms: u64, oldest: Option<&TripRecord>) -> Option<Packet> {
        let trip = oldest.filter(|_| self.resend.due(now_ms))?;
        self.distance.outbound(now_ms, *trip)
    }

    /// A packet from [`Self::next`] went out.
    pub fn on_sent(&mut self, now_ms: u64, packet: &Packet) {
        if matches!(packet, Packet::TripPush(_)) {
            self.resend.sent(now_ms);
        }
    }

    /// The relay has stored the oldest trip: the next one goes at once.
    pub fn on_ack(&mut self) {
        self.resend.acked();
    }

    /// `true` while a trip was sent and is not acknowledged.
    pub const fn awaiting_ack(&self) -> bool {
        self.resend.awaiting_ack()
    }
}

/// Window after engine start whose fuel readings are averaged for the start level (ms).
pub const START_FUEL_WINDOW_MS: u64 = 30_000;
/// Window before the end of a drive whose fuel readings are averaged for the end level (ms).
pub const END_FUEL_WINDOW_MS: u64 = 60_000;
/// A MAF reading older than this (ms) is not integrated.
pub const MAF_FRESH_MS: u64 = 3_000;
/// Longest single integration step (ms); longer gaps are clamped.
pub const MAX_INTEGRATION_STEP_MS: u64 = 5_000;
/// Minimum share (percent) of the drive that must be covered by fresh MAF samples for the
/// MAF fuel method to be used.
pub const MAF_MIN_COVERAGE_PCT: u64 = 70;

const FUEL_RING: usize = 16;

/// Converts a stored parked fix to a wire [`GpsFix`] with its age at `now_ms`.
pub fn gps_fix_from_stored(fix: StoredFix, now_ms: u64) -> GpsFix {
    GpsFix {
        lat_e7: fix.lat_e7,
        lon_e7: fix.lon_e7,
        accuracy_m: fix.acc_m,
        age_s: (now_ms.saturating_sub(fix.timestamp_ms) / 1_000).min(u64::from(u16::MAX)) as u16,
    }
}

/// Returns the newest GNSS fix taken since `drive_start_ms` (as a wire [`GpsFix`] aged at
/// `now_ms`), or `None` if the stored fix predates the drive (or there is none).
pub fn drive_fix_since(fix: Option<StoredFix>, drive_start_ms: u64, now_ms: u64) -> Option<GpsFix> {
    fix.filter(|f| f.timestamp_ms >= drive_start_ms)
        .map(|f| gps_fix_from_stored(f, now_ms))
}

/// Per-tick inputs for [`ParkDetector::update`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ParkInputs {
    /// `true` while the ignition supervisor is in `DrivingKey`.
    pub driving_key: bool,
    /// Latest vehicle speed in km/h.
    pub speed_kmh: u16,
    /// Gear selector state (`None` if unknown / not configured).
    pub gear_is_park: Option<bool>,
    /// Fuel level in `0.5%` units, if known.
    pub fuel_pct_x2: Option<u8>,
    /// Odometer in km, if known.
    pub odometer_km: Option<u32>,
    /// Newest GNSS fix seen during the drive with its age (`None` until a drive fix source
    /// exists).
    pub last_fix: Option<GpsFix>,
}

/// Emits one `AlertEvent::Parked` per park: on gear -> Park with speed 0 after the car moved
/// (primary), else on the `DrivingKey -> Parked` key-off transition (fallback).
///
/// After an emission, a further event is only produced once the car has moved again
/// (speed above `drove_speed_threshold_kmh`) and then parks again.
#[derive(Copy, Clone, Debug)]
pub struct ParkDetector {
    drove_threshold_kmh: u16,
    prev_driving_key: bool,
    /// The car has moved since this key drive began, or since the last event in it.
    moved: bool,
    emitted: bool,
}

impl Default for ParkDetector {
    fn default() -> Self {
        Self::new(5)
    }
}

impl ParkDetector {
    /// Creates a detector; `drove_threshold_kmh` is the speed above which the car counts as
    /// having moved.
    pub const fn new(drove_threshold_kmh: u16) -> Self {
        Self {
            drove_threshold_kmh,
            prev_driving_key: false,
            moved: false,
            emitted: false,
        }
    }

    /// Advances the detector; returns the `Parked` alert when one should be sent now.
    pub fn update(&mut self, inp: &ParkInputs) -> Option<AlertEvent> {
        if inp.driving_key && !self.prev_driving_key {
            self.moved = false;
            self.emitted = false;
        }
        let key_off = self.prev_driving_key && !inp.driving_key;
        self.prev_driving_key = inp.driving_key;
        if !inp.driving_key && !key_off {
            return None;
        }

        self.moved |= inp.speed_kmh > self.drove_threshold_kmh;
        if self.moved && inp.gear_is_park == Some(true) && inp.speed_kmh == 0 {
            Some(self.emit(ParkSource::GearPark, inp))
        } else if key_off && (self.moved || !self.emitted) {
            Some(self.emit(ParkSource::KeyOff, inp))
        } else {
            None
        }
    }

    fn emit(&mut self, source: ParkSource, inp: &ParkInputs) -> AlertEvent {
        self.emitted = true;
        self.moved = false;
        AlertEvent::Parked {
            source,
            last_fix: inp.last_fix,
            fuel_pct_x2: inp.fuel_pct_x2.unwrap_or(UNKNOWN_FUEL_X2),
            odometer_km: inp.odometer_km.unwrap_or(0),
        }
    }
}

/// Live cluster reading in the source frame's native units.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OdometerSample {
    /// Unsigned 24-bit counter.
    pub raw: u32,
    /// True for 100 m steps, false for 1 km steps.
    pub tenths: bool,
    /// Monotonic receipt time.
    pub at_ms: u64,
}

impl OdometerSample {
    pub(crate) fn km(self) -> u32 {
        if self.tenths {
            self.raw / 10
        } else {
            self.raw
        }
    }
}

/// Per-tick inputs for [`TripTracker::update`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TripInputs {
    /// `true` while the ignition supervisor is in `DrivingKey`.
    pub driving: bool,
    /// Latest vehicle speed in km/h.
    pub speed_kmh: u16,
    /// Latest unfiltered fuel reading (`0.5%` units) with the monotonic ms it was received.
    pub fuel: Option<(u8, u64)>,
    /// Last live odometer sample.
    pub odometer: Option<OdometerSample>,
    /// Monotonic receipt time for the speed, absent for a synthetic zero.
    pub speed_updated_ms: Option<u64>,
    /// Latest MAF in hundredths of g/s with the monotonic ms it was received.
    pub maf: Option<(u32, u64)>,
    /// Learned fuel economy in tenths of L/100 km (used by the `Estimate` fallback).
    pub l_per_100km_x10: u16,
    /// Wall-clock Unix seconds if the caller has one, else `0`.
    pub wall_unix: u32,
}

/// Events returned by [`TripTracker::update`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct TripEvents {
    /// Averaged fuel level (`0.5%` units) over the first 30 s after engine start, or over a
    /// shorter drive; reported once per drive when at least one reading was seen. Feed to
    /// [`RefuelDetector::check_start`], before [`RefuelDetector::on_trip_end`].
    pub start_avg_fuel_x2: Option<u8>,
    /// A finalized trip record.
    pub record: Option<TripRecord>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TripPhase {
    Idle,
    Driving,
    /// `until_ms`: when to give up (`u64::MAX` while the fix is being taken).
    AwaitingFix {
        until_ms: u64,
    },
}

/// Records one [`TripRecord`] per drive (key-on to key-off), finalized when the parked fix
/// result arrives or `trip_end_fix_timeout_ms` elapses.
pub struct TripTracker {
    cfg: CanProfileConfig,
    phase: TripPhase,
    next_trip_id: u32,
    last_parked_fix: Option<GpsFix>,
    /// A drive that begins before this was already under way when the module started.
    under_way_until_ms: u64,
    /// The newest drive, kept until the next one begins.
    drive: Drive,
    pending: Option<TripRecord>,
    last_end_avg: Option<u8>,
}

impl TripTracker {
    /// Creates a tracker; `next_trip_id` is the persisted next identifier.
    pub const fn new(cfg: CanProfileConfig, next_trip_id: u32) -> Self {
        Self {
            cfg,
            phase: TripPhase::Idle,
            next_trip_id,
            last_parked_fix: None,
            under_way_until_ms: 0,
            drive: Drive::new(0, 0, None, false),
            pending: None,
            last_end_avg: None,
        }
    }

    /// Next trip identifier to persist (`PersistentState::next_trip_id`).
    pub const fn next_trip_id(&self) -> u32 {
        self.next_trip_id
    }

    /// Sets the last parked fix (becomes the next trip's start point).
    pub fn set_last_parked_fix(&mut self, fix: Option<GpsFix>) {
        self.last_parked_fix = fix;
    }

    /// Corrects the age of the parked fix restored at boot, also in a trip that began there.
    pub fn set_restored_fix_age(&mut self, age_s: u32) {
        let finished_trip = self
            .pending
            .as_mut()
            .and_then(|trip| trip.start_fix.as_mut());
        let copies = [
            self.last_parked_fix.as_mut(),
            self.drive.start_fix.as_mut(),
            finished_trip,
        ];
        for fix in copies.into_iter().flatten() {
            fix.age_s = age_s.min(u32::from(u16::MAX)) as u16;
        }
    }

    /// Where the newest drive began, if known: the place of a fill-up just before it.
    pub const fn start_fix(&self) -> Option<GpsFix> {
        self.drive.start_fix
    }

    /// Returns the last parked fix known to the tracker.
    pub const fn last_parked_fix(&self) -> Option<GpsFix> {
        self.last_parked_fix
    }

    /// Averaged fuel level over the last 60 s of the most recently ended drive, if known.
    /// Persist it as `PersistentState::prev_end_fuel_pct_x2`.
    pub const fn last_end_avg_fuel_x2(&self) -> Option<u8> {
        self.last_end_avg
    }

    /// Returns `true` while a drive is being recorded.
    pub const fn is_driving(&self) -> bool {
        matches!(self.phase, TripPhase::Driving)
    }

    /// Returns `true` while a finished drive waits for its parked fix.
    pub const fn is_awaiting_fix(&self) -> bool {
        matches!(self.phase, TripPhase::AwaitingFix { .. })
    }

    /// Advances the tracker; see [`TripEvents`].
    pub fn update(&mut self, now_ms: u64, inp: &TripInputs) -> TripEvents {
        let mut ev = TripEvents::default();

        if let TripPhase::AwaitingFix { until_ms } = self.phase {
            // Drove again before the fix result, or none came: close the trip without a fix.
            if inp.driving || now_ms >= until_ms {
                ev.record = self.finalize(None);
            }
        }

        match self.phase {
            TripPhase::Idle => {
                if inp.driving {
                    self.begin(now_ms, inp);
                    self.drive.sample(now_ms, inp, &self.cfg, &mut ev);
                }
            }
            TripPhase::Driving => {
                self.drive.sample(now_ms, inp, &self.cfg, &mut ev);
                if !inp.driving {
                    self.end_drive(now_ms, inp);
                }
            }
            TripPhase::AwaitingFix { .. } => {}
        }
        ev
    }

    /// The module started while the car was away from its parking place: a drive that begins
    /// before `until_ms` is the rest of one, and its distance is reported as incomplete.
    pub fn expect_drive_under_way(&mut self, until_ms: u64) {
        self.under_way_until_ms = until_ms;
    }

    /// The parked fix is being taken: a finished drive waits for [`Self::on_end_fix`], however
    /// long that takes.
    pub fn expect_end_fix(&mut self) {
        if let TripPhase::AwaitingFix { until_ms } = &mut self.phase {
            *until_ms = u64::MAX;
        }
    }

    /// Delivers the parked GNSS fix result (`None` = acquisition failed) and finalizes the
    /// pending trip record, if one is waiting.
    pub fn on_end_fix(&mut self, fix: Option<GpsFix>) -> Option<TripRecord> {
        if fix.is_some() {
            self.last_parked_fix = fix;
        }
        if self.is_awaiting_fix() {
            self.finalize(fix)
        } else {
            None
        }
    }

    fn begin(&mut self, now_ms: u64, inp: &TripInputs) {
        self.phase = TripPhase::Driving;
        self.drive = Drive::new(
            now_ms,
            inp.wall_unix,
            self.last_parked_fix,
            now_ms < self.under_way_until_ms,
        );
        self.pending = None;
    }

    fn end_drive(&mut self, now_ms: u64, inp: &TripInputs) {
        let duration_s = (self.drive.duration_ms / 1_000).min(u64::from(u32::MAX)) as u32;
        let end_avg = self.drive.end_avg(now_ms);
        let start_avg = self.drive.start_avg();
        self.last_end_avg = end_avg.or(self.last_end_avg);
        // The car moved, so the old parked fix is not where the next trip starts. The end
        // fix replaces it if there is one.
        if u16::from(self.drive.max_speed) > self.cfg.drove_speed_threshold_kmh {
            self.last_parked_fix = None;
        }

        // The clock may have been set or corrected during the drive, so the start follows from
        // the time at the end.
        let (start_unix, end_unix) = match (self.drive.start_unix, inp.wall_unix) {
            (0, 0) => (0, 0),
            (start, 0) => (start, start.saturating_add(duration_s)),
            (_, end) => (end.saturating_sub(duration_s), end),
        };

        let (distance_m, mut distance_quality) = self.drive.distance(now_ms, &self.cfg);
        if self.drive.start_missed && distance_quality != DistanceQuality::Unavailable {
            distance_quality = DistanceQuality::Incomplete;
        }
        let rec = TripRecord {
            trip_id: 0,
            start_unix,
            end_unix,
            duration_s,
            start_fix: self.drive.start_fix,
            end_fix: None,
            odo_start_km: self.drive.odo_start.map_or(0, OdometerSample::km),
            odo_end_km: self.drive.odo_end.map_or(0, OdometerSample::km),
            distance_m,
            distance_quality,
            fuel_used_ml: 0,
            fuel_method: FuelMethod::Unknown,
            fuel_start_pct_x2: start_avg.unwrap_or(UNKNOWN_FUEL_X2),
            fuel_end_pct_x2: end_avg.unwrap_or(UNKNOWN_FUEL_X2),
            max_speed_kmh: self.drive.max_speed,
        };
        self.pending = Some(rec);
        self.phase = TripPhase::AwaitingFix {
            until_ms: now_ms.saturating_add(self.cfg.trip_end_fix_timeout_ms),
        };
    }

    fn finalize(&mut self, end_fix: Option<GpsFix>) -> Option<TripRecord> {
        let mut rec = self.pending.take()?;
        self.phase = TripPhase::Idle;
        rec.end_fix = end_fix;
        rec.trip_id = self.next_trip_id;
        self.next_trip_id = self.next_trip_id.wrapping_add(1);

        let (ml, method) = self.drive.fuel_used(&rec, &self.cfg);
        rec.fuel_used_ml = ml;
        rec.fuel_method = method;
        Some(rec)
    }
}

/// What one drive has gathered. Every drive begins with a new one.
struct Drive {
    start_ms: u64,
    /// The first part of this drive was not seen.
    start_missed: bool,
    start_unix: u32,
    start_fix: Option<GpsFix>,
    odo_start: Option<OdometerSample>,
    odo_end: Option<OdometerSample>,
    max_speed: u8,
    last_tick_ms: u64,
    maf_acc: u64,
    maf_cov_ms: u64,
    duration_ms: u64,
    last_speed: Option<(u64, u16)>,
    speed_cov_ms: u64,
    /// Twice the integrated speed in km/h * ms.
    speed_acc: u64,
    l_per_100km_x10: u16,

    last_fuel_ms: Option<u64>,
    start_sum: u32,
    start_n: u32,
    start_avg_reported: bool,
    ring: [(u64, u8); FUEL_RING],
    ring_head: usize,
    ring_len: usize,
}

impl Drive {
    const fn new(
        start_ms: u64,
        start_unix: u32,
        start_fix: Option<GpsFix>,
        start_missed: bool,
    ) -> Self {
        Self {
            start_ms,
            start_missed,
            start_unix,
            start_fix,
            odo_start: None,
            odo_end: None,
            max_speed: 0,
            last_tick_ms: start_ms,
            maf_acc: 0,
            maf_cov_ms: 0,
            duration_ms: 0,
            last_speed: None,
            speed_cov_ms: 0,
            speed_acc: 0,
            l_per_100km_x10: 0,
            last_fuel_ms: None,
            start_sum: 0,
            start_n: 0,
            start_avg_reported: false,
            ring: [(0, 0); FUEL_RING],
            ring_head: 0,
            ring_len: 0,
        }
    }

    fn sample(
        &mut self,
        now_ms: u64,
        inp: &TripInputs,
        cfg: &CanProfileConfig,
        ev: &mut TripEvents,
    ) {
        let dt = now_ms
            .saturating_sub(self.last_tick_ms)
            .min(MAX_INTEGRATION_STEP_MS);
        self.last_tick_ms = now_ms;
        self.duration_ms = now_ms.saturating_sub(self.start_ms);
        self.l_per_100km_x10 = inp.l_per_100km_x10;
        self.max_speed = self.max_speed.max(inp.speed_kmh.min(255) as u8);
        if let Some(at) = inp.speed_updated_ms.filter(|&at| {
            at >= self.start_ms && at <= now_ms && self.last_speed.is_none_or(|(prev, _)| at > prev)
        }) {
            if let Some((prev, speed)) = self.last_speed {
                let gap = at - prev;
                // Do not bridge a period when the CAN reader had already expired speed.
                if gap <= MAX_INTEGRATION_STEP_MS.min(cfg.engine_fresh_ms) {
                    self.speed_cov_ms += gap;
                    let area = (u64::from(speed) + u64::from(inp.speed_kmh)) * gap;
                    self.speed_acc = self.speed_acc.saturating_add(area);
                }
            }
            self.last_speed = Some((at, inp.speed_kmh));
        }

        if let Some(odo) = inp
            .odometer
            .filter(|o| o.at_ms >= self.start_ms && o.at_ms <= now_ms)
        {
            self.odo_start.get_or_insert(odo);
            self.odo_end = Some(odo);
        }

        if let Some((raw, upd_ms)) = inp.fuel {
            if self.last_fuel_ms != Some(upd_ms)
                && upd_ms.saturating_add(START_FUEL_WINDOW_MS) >= self.start_ms
            {
                self.last_fuel_ms = Some(upd_ms);
                if upd_ms <= self.start_ms.saturating_add(START_FUEL_WINDOW_MS) {
                    self.start_sum += u32::from(raw);
                    self.start_n += 1;
                }
                self.ring[self.ring_head] = (upd_ms, raw);
                self.ring_head = (self.ring_head + 1) % FUEL_RING;
                if self.ring_len < FUEL_RING {
                    self.ring_len += 1;
                }
            }
        }

        if let Some((maf_x100, upd_ms)) = inp.maf {
            if now_ms.saturating_sub(upd_ms) <= MAF_FRESH_MS {
                self.maf_acc += u64::from(maf_x100) * dt;
                self.maf_cov_ms += dt;
            }
        }

        if !self.start_avg_reported && (self.duration_ms >= START_FUEL_WINDOW_MS || !inp.driving) {
            self.start_avg_reported = true;
            ev.start_avg_fuel_x2 = self.start_avg();
        }
    }

    fn end_avg(&self, now_ms: u64) -> Option<u8> {
        let mut sum = 0u32;
        let mut n = 0u32;
        let mut latest: Option<(u64, u8)> = None;
        for i in 0..self.ring_len {
            let (ts, v) = self.ring[i];
            if now_ms.saturating_sub(ts) <= END_FUEL_WINDOW_MS {
                sum += u32::from(v);
                n += 1;
            }
            if latest.is_none_or(|(t, _)| ts >= t) {
                latest = Some((ts, v));
            }
        }
        sum.checked_div(n)
            .map(|avg| avg as u8)
            .or(latest.map(|(_, v)| v))
    }

    fn start_avg(&self) -> Option<u8> {
        self.start_sum
            .checked_div(self.start_n)
            .map(|avg| avg as u8)
    }

    fn odometer_delta(&self, now_ms: u64, cfg: &CanProfileConfig) -> Option<(u32, u32)> {
        let start = self.odo_start?;
        let end = self.odo_end?;
        let window = cfg.odometer_poll_interval_ms.saturating_mul(2);
        if start.tenths != end.tenths
            || end.at_ms <= start.at_ms
            || start.at_ms - self.start_ms > window
            || now_ms - end.at_ms > window
        {
            return None;
        }
        let steps = end.raw.checked_sub(start.raw)?;
        let resolution = if start.tenths { 100 } else { 1_000 };
        let metres = steps.checked_mul(resolution)?;
        let limit = (end.at_ms - start.at_ms).saturating_mul(250) / 3_600 + u64::from(resolution);
        (u64::from(metres) <= limit).then_some((metres, steps))
    }

    fn distance(&self, now_ms: u64, cfg: &CanProfileConfig) -> (u32, DistanceQuality) {
        let covered =
            self.duration_ms > 0 && self.speed_cov_ms >= self.duration_ms - self.duration_ms / 20;
        if let Some((metres, steps)) = self.odometer_delta(now_ms, cfg) {
            if steps >= 2 {
                return (metres, DistanceQuality::Odometer);
            }
            // A single odometer increment can straddle a rounding boundary.
            // Keep it visible without claiming the full trip was measured.
            if !covered && steps == 1 {
                return (metres, DistanceQuality::Incomplete);
            }
        }
        let metres = (self.speed_acc / 7_200).min(u64::from(u32::MAX)) as u32;
        if covered {
            (metres, DistanceQuality::Estimated)
        } else if self.speed_cov_ms > 0 {
            (metres, DistanceQuality::Incomplete)
        } else {
            (0, DistanceQuality::Unavailable)
        }
    }

    fn fuel_used(&self, rec: &TripRecord, cfg: &CanProfileConfig) -> (u32, FuelMethod) {
        // 1. MAF integration when fresh samples covered most of the drive.
        if self.duration_ms > 0
            && self.maf_cov_ms * 100 >= self.duration_ms * MAF_MIN_COVERAGE_PCT
            && cfg.afr_x100 > 0
            && cfg.fuel_density_g_per_l > 0
        {
            let ml = maf_to_ml(self.maf_acc, cfg.afr_x100, cfg.fuel_density_g_per_l);
            if ml > 0 {
                return (ml, FuelMethod::Maf);
            }
        }
        // 2. Fuel-level delta.
        if rec.fuel_start_pct_x2 != UNKNOWN_FUEL_X2
            && rec.fuel_end_pct_x2 != UNKNOWN_FUEL_X2
            && rec.fuel_start_pct_x2 > rec.fuel_end_pct_x2
        {
            let delta = u64::from(rec.fuel_start_pct_x2 - rec.fuel_end_pct_x2);
            let tank_ml = u64::from(cfg.tank_capacity_l_x10) * 100;
            return ((delta * tank_ml / 200) as u32, FuelMethod::LevelDelta);
        }
        // 3. Distance times the learned L/100 km (tenths => ml per km).
        let dist_m = rec.distance_m;
        if matches!(
            rec.distance_quality,
            DistanceQuality::Odometer | DistanceQuality::Estimated
        ) && dist_m > 0
            && self.l_per_100km_x10 > 0
        {
            let ml = u64::from(dist_m) * u64::from(self.l_per_100km_x10) / 1_000;
            return (ml as u32, FuelMethod::Estimate);
        }
        (0, FuelMethod::Unknown)
    }
}

/// Converts an integrated MAF accumulator (`sum(maf_x100 * dt_ms)`) to millilitres of fuel:
/// `ml = acc / (afr_x100 * density_g_per_l)` (rounded to nearest).
pub fn maf_to_ml(acc_x100_ms: u64, afr_x100: u16, density_g_per_l: u16) -> u32 {
    let den = u64::from(afr_x100) * u64::from(density_g_per_l);
    if den == 0 {
        return 0;
    }
    ((acc_x100_ms + den / 2) / den).min(u64::from(u32::MAX)) as u32
}

/// Detects a refuel by comparing the start-of-drive averaged fuel level with the persisted
/// end-of-previous-drive averaged level.
#[derive(Copy, Clone, Debug)]
pub struct RefuelDetector {
    threshold_x2: u8,
    prev_end_x2: Option<u8>,
}

impl RefuelDetector {
    /// Creates a detector with `threshold_x2` (`CanProfileConfig::refuel_threshold_pct_x2`) and
    /// the persisted previous end-of-drive fuel level.
    pub const fn new(threshold_x2: u8, prev_end_x2: Option<u8>) -> Self {
        Self {
            threshold_x2,
            prev_end_x2,
        }
    }

    /// Previous drive's end fuel level currently held (persist after every update).
    pub const fn prev_end_x2(&self) -> Option<u8> {
        self.prev_end_x2
    }

    /// Compares the new drive's start average; a rise of at least the threshold yields
    /// `RefuelDetected` with `location` ([`TripTracker::start_fix`]). The start average becomes the
    /// new baseline either way.
    pub fn check_start(
        &mut self,
        start_avg_x2: u8,
        location: Option<GpsFix>,
    ) -> Option<AlertEvent> {
        let out = match self.prev_end_x2 {
            Some(prev) if start_avg_x2 >= prev.saturating_add(self.threshold_x2) => {
                Some(AlertEvent::RefuelDetected {
                    pct_before_x2: prev,
                    pct_after_x2: start_avg_x2,
                    location,
                })
            }
            _ => None,
        };
        self.prev_end_x2 = Some(start_avg_x2);
        out
    }

    /// Records the end-of-drive averaged level as the baseline for the next start.
    pub fn on_trip_end(&mut self, end_avg_x2: Option<u8>) {
        if end_avg_x2.is_some() {
            self.prev_end_x2 = end_avg_x2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::can::VehicleCanState;
    use crate::hal::{CanBusId, CanFrame};
    use crate::storage::{decode_trip, encode_trip, TripQueue};
    use crate::testing::{fix, trip};

    #[test]
    fn starting_the_engine_again_where_it_stands_is_not_a_park() {
        let mut d = ParkDetector::new(5);
        d.update(&park_in(true, 40, Some(false)));
        assert!(d.update(&park_in(true, 0, Some(true))).is_some());
        assert_eq!(d.update(&park_in(false, 0, Some(true))), None);
        // Started again in Park: nothing until the car has moved and parks.
        assert_eq!(d.update(&park_in(true, 0, Some(true))), None);
        assert_eq!(d.update(&park_in(true, 30, Some(false))), None);
        assert!(d.update(&park_in(true, 0, Some(true))).is_some());
        assert_eq!(d.update(&park_in(false, 0, Some(true))), None);
    }

    #[test]
    fn a_trip_sent_without_its_distance_quality_does_not_cost_the_next_one_its_own() {
        let mut t = TripTracker::new(CanProfileConfig::default_config(), 1);
        t.update(0, &trip_in(true, 0));
        t.update(1_000, &trip_in(false, 1_000));
        let trip = t.on_end_fix(None).unwrap();
        let sent_as = |packet| match packet {
            Some(Packet::TripPush(sent)) => sent.distance_quality,
            other => panic!("{other:?}"),
        };
        let mut s = DistanceSupport::Unknown;
        for at_ms in [0, 3_000, 6_000] {
            assert_eq!(s.outbound(at_ms, trip), Some(Packet::DistanceProbe));
        }
        assert_eq!(sent_as(s.outbound(9_000, trip)), DistanceQuality::Legacy);
        // The next trip asks again.
        assert_eq!(s.outbound(60_000, trip), Some(Packet::DistanceProbe));
        // An answer counts however late it comes: the session proves who sent it.
        s.confirm();
        assert_eq!(sent_as(s.outbound(64_000, trip)), trip.distance_quality);
    }

    #[test]
    fn a_fill_up_is_seen_when_the_first_drive_is_short() {
        let mut t = TripTracker::new(CanProfileConfig::default_config(), 1);
        let pump = GpsFix {
            lat_e7: 1,
            lon_e7: 2,
            accuracy_m: 5,
            age_s: 0,
        };
        t.set_last_parked_fix(Some(pump));
        // From the pump to a parking spot in 20 s, with a full tank.
        for at_s in 0..20 {
            let fuel = (at_s > 0).then_some((190, 1_000));
            let now = at_s * 1_000;
            let ev = t.update(
                now,
                &TripInputs {
                    fuel,
                    ..trip_in(true, now)
                },
            );
            assert_eq!(ev.start_avg_fuel_x2, None);
        }
        let key_off = TripInputs {
            fuel: Some((190, 1_000)),
            ..trip_in(false, 20_000)
        };
        assert_eq!(t.update(20_000, &key_off).start_avg_fuel_x2, Some(190));
        assert_eq!((t.start_fix(), t.last_parked_fix()), (Some(pump), None));
        assert_eq!(t.update(20_005, &key_off).start_avg_fuel_x2, None);
    }

    #[test]
    fn a_clock_set_during_the_drive_does_not_end_a_trip_before_it_starts() {
        let mut t = TripTracker::new(CanProfileConfig::default_config(), 1);
        let mut inp = TripInputs {
            // Estimated after a sleep, five minutes ahead.
            wall_unix: 1_800_000_300,
            ..trip_in(true, 0)
        };
        t.update(0, &inp);
        // The relay's time arrives.
        inp.wall_unix = 1_800_000_060;
        t.update(60_000, &inp);
        inp.driving = false;
        inp.wall_unix = 1_800_000_120;
        t.update(120_000, &inp);
        let rec = t.on_end_fix(None).unwrap();
        assert_eq!(rec.duration_s, 120);
        assert_eq!(
            (rec.start_unix, rec.end_unix),
            (1_800_000_000, 1_800_000_120)
        );
    }

    #[test]
    fn drive_fix_only_if_taken_during_drive() {
        let fix = StoredFix {
            lat_e7: 1,
            lon_e7: 2,
            acc_m: 5,
            timestamp_ms: 10_000,
            stale: false,
        };
        assert!(drive_fix_since(Some(fix), 20_000, 30_000).is_none());
        let g = drive_fix_since(Some(fix), 5_000, 30_000).unwrap();
        assert_eq!((g.lat_e7, g.age_s), (1, 20));
        assert!(drive_fix_since(None, 0, 1).is_none());
    }

    // ---- Park event, trip tracker, refuel detector -------------------------------------

    fn park_in(driving_key: bool, speed: u16, gear: Option<bool>) -> ParkInputs {
        ParkInputs {
            driving_key,
            speed_kmh: speed,
            gear_is_park: gear,
            fuel_pct_x2: Some(120),
            odometer_km: Some(150_000),
            last_fix: Some(rstart_proto::GpsFix {
                lat_e7: 449_000_000,
                lon_e7: -635_000_000,
                accuracy_m: 6,
                age_s: 4,
            }),
        }
    }

    #[test]
    fn park_event_once_per_drive_gear_path() {
        let mut d = ParkDetector::new(5);
        // Before key-on: nothing.
        assert_eq!(d.update(&park_in(false, 0, Some(true))), None);
        // Key on, gear Park but never drove -> no event.
        assert_eq!(d.update(&park_in(true, 0, Some(true))), None);
        // Driving.
        assert_eq!(d.update(&park_in(true, 60, Some(false))), None);
        // Stopped at a light in D: no event.
        assert_eq!(d.update(&park_in(true, 0, Some(false))), None);
        // Gear -> Park while still rolling: no event; at speed 0: event (once).
        assert_eq!(d.update(&park_in(true, 3, Some(true))), None);
        let ev = d.update(&park_in(true, 0, Some(true))).unwrap();
        assert_eq!(
            ev,
            AlertEvent::Parked {
                source: rstart_proto::ParkSource::GearPark,
                last_fix: park_in(true, 0, None).last_fix,
                fuel_pct_x2: 120,
                odometer_km: 150_000,
            }
        );
        // Still in Park, then key-off: no second event for this drive.
        assert_eq!(d.update(&park_in(true, 0, Some(true))), None);
        assert_eq!(d.update(&park_in(false, 0, Some(true))), None);
        assert_eq!(d.update(&park_in(false, 0, Some(true))), None);

        // A new drive emits again.
        assert_eq!(d.update(&park_in(true, 40, Some(false))), None);
        assert!(d.update(&park_in(true, 0, Some(true))).is_some());
    }

    #[test]
    fn park_event_key_off_fallback_and_reparking() {
        let mut d = ParkDetector::new(5);
        // Gear unknown: key-off transition emits KeyOff exactly once with unknown fields.
        assert_eq!(d.update(&park_in(true, 50, None)), None);
        assert_eq!(d.update(&park_in(true, 0, None)), None);
        let mut off = park_in(false, 0, None);
        off.fuel_pct_x2 = None;
        off.odometer_km = None;
        off.last_fix = None;
        assert_eq!(
            d.update(&off),
            Some(AlertEvent::Parked {
                source: rstart_proto::ParkSource::KeyOff,
                last_fix: None,
                fuel_pct_x2: 0xFF,
                odometer_km: 0,
            })
        );
        assert_eq!(d.update(&off), None);

        // Gear event then moving again then key-off without gear: second park via KeyOff.
        let mut d = ParkDetector::new(5);
        assert_eq!(d.update(&park_in(true, 50, Some(false))), None);
        assert!(d.update(&park_in(true, 0, Some(true))).is_some());
        assert_eq!(d.update(&park_in(true, 30, Some(false))), None);
        assert!(matches!(
            d.update(&park_in(false, 0, Some(false))),
            Some(AlertEvent::Parked {
                source: rstart_proto::ParkSource::KeyOff,
                ..
            })
        ));
    }

    #[test]
    fn maf_integration_math() {
        // 5.00 g/s for 1000 s: 5000 g air / 14.1 / 0.745 = 476 ml.
        let acc = 500u64 * 1_000_000;
        assert_eq!(maf_to_ml(acc, 1_410, 745), 476);
        // Linear in flow, zero for zero, guarded against zero divisor.
        assert_eq!(maf_to_ml(2 * acc, 1_410, 745), 952);
        assert_eq!(maf_to_ml(0, 1_410, 745), 0);
        assert_eq!(maf_to_ml(acc, 0, 745), 0);
    }

    fn trip_in(driving: bool, now: u64) -> TripInputs {
        TripInputs {
            driving,
            speed_kmh: 50,
            fuel: None,
            odometer: None,
            speed_updated_ms: Some(now),
            maf: None,
            l_per_100km_x10: 78,
            wall_unix: 0,
        }
    }

    /// Runs a 600 s drive with 1 Hz ticks and returns the finalized record.
    fn run_drive(
        t: &mut TripTracker,
        start_ms: u64,
        maf_x100: Option<u32>,
        fuel_start: Option<u8>,
        fuel_end: Option<u8>,
        odo: Option<(u32, u32)>,
    ) -> (TripEvents, rstart_proto::TripRecord) {
        let mut first_events = TripEvents::default();
        let mut now = start_ms;
        let end_ms = start_ms + 600_000;
        while now <= end_ms {
            let speed = if now == start_ms { 0 } else { 88 };
            let mut inp = trip_in(true, now);
            inp.speed_kmh = speed;
            if let Some(m) = maf_x100 {
                inp.maf = Some((m, now));
            }
            // Fuel readings: one near the start, one near the end.
            if let Some(f) = fuel_start {
                if now >= start_ms + 5_000 && now < end_ms - 30_000 {
                    inp.fuel = Some((f, start_ms + 5_000));
                }
            }
            if let Some(f) = fuel_end {
                if now >= end_ms - 30_000 {
                    inp.fuel = Some((f, end_ms - 30_000));
                }
            }
            if let Some((a, b)) = odo {
                inp.odometer = Some(OdometerSample {
                    raw: if now < end_ms { a } else { b },
                    tenths: false,
                    at_ms: now,
                });
            }
            let ev = t.update(now, &inp);
            if ev.start_avg_fuel_x2.is_some() {
                first_events = ev;
            }
            now += 1_000;
        }
        // Key-off: driving false.
        let ev = t.update(end_ms + 1_000, &trip_in(false, end_ms + 1_000));
        assert!(ev.record.is_none());
        assert!(t.is_awaiting_fix());
        let rec = t
            .on_end_fix(Some(fix(449_100_000, -635_000_000)))
            .expect("record on fix");
        (first_events, rec)
    }

    #[test]
    fn trip_tracker_maf_fuel_method_and_fields() {
        let cfg = CanProfileConfig::default_config();
        let mut t = TripTracker::new(cfg, 7);
        t.set_last_parked_fix(Some(fix(449_000_000, -635_000_000)));
        // 4.00 g/s for ~600 s; fuel level readings for start/end too.
        let (first, rec) = run_drive(
            &mut t,
            100_000,
            Some(400),
            Some(150),
            Some(140),
            Some((150_000, 150_012)),
        );
        assert_eq!(first.start_avg_fuel_x2, Some(150));
        assert_eq!(rec.trip_id, 7);
        assert_eq!(t.next_trip_id(), 8);
        assert_eq!(rec.fuel_method, FuelMethod::Maf);
        // 4 g/s * 601 s of coverage (dt from the begin tick is 0): within 1% of 4*600/14.1/0.745.
        let expect = 4.0 * 600.0 / 14.1 / 0.745;
        assert!(
            (rec.fuel_used_ml as f64 - expect).abs() / expect < 0.02,
            "ml {} vs {expect}",
            rec.fuel_used_ml
        );
        assert_eq!(rec.duration_s, 601);
        assert_eq!(rec.max_speed_kmh, 88);
        assert_eq!(rec.odo_start_km, 150_000);
        assert_eq!(rec.odo_end_km, 150_012);
        assert_eq!(rec.fuel_start_pct_x2, 150);
        assert_eq!(rec.fuel_end_pct_x2, 140);
        assert_eq!(rec.start_fix, Some(fix(449_000_000, -635_000_000)));
        assert_eq!(rec.end_fix, Some(fix(449_100_000, -635_000_000)));
        // Odometer delta (12 km), not the straight-line GPS distance.
        assert_eq!(rec.distance_m, 12_000);
        assert_eq!(rec.start_unix, 0);
        assert_eq!(rec.end_unix, 0);
        assert_eq!(t.last_end_avg_fuel_x2(), Some(140));
        // The end fix became the next start point.
        let parked = Some(fix(449_100_000, -635_000_000));
        assert_eq!(t.last_parked_fix(), parked);

        // The engine ran without the car moving: still parked at the same place.
        let mut still = trip_in(true, 2_001_000);
        still.speed_kmh = 0;
        let mut t2 = TripTracker::new(cfg, 0);
        t2.set_last_parked_fix(parked);
        t2.update(2_001_000, &still);
        t2.update(
            2_002_000,
            &TripInputs {
                driving: false,
                ..still
            },
        );
        assert_eq!(t2.last_parked_fix(), parked);

        // A drive that ends without a fix: the start of the next one is unknown, not the
        // park before last.
        t.update(2_000_000, &trip_in(true, 2_000_000));
        t.update(2_001_000, &trip_in(false, 2_001_000));
        let rec = t.on_end_fix(None).expect("record without a fix");
        assert_eq!((rec.start_fix, rec.end_fix), (parked, None));
        assert_eq!(t.last_parked_fix(), None);
    }

    #[test]
    fn trip_tracker_fuel_method_fallbacks_and_wall_clock() {
        let mut cfg = CanProfileConfig::default_config();
        cfg.tank_capacity_l_x10 = 511; // expected figures assume the 51.1 L tank

        // No MAF: level delta (150 -> 140 half-percent = 5% of 51.1 L = 2555 ml).
        let mut t = TripTracker::new(cfg, 0);
        let (_, rec) = run_drive(&mut t, 0, None, Some(150), Some(140), Some((1_000, 1_010)));
        assert_eq!(rec.fuel_method, FuelMethod::LevelDelta);
        assert_eq!(rec.fuel_used_ml, 10 * 51_100 / 200);

        // Sparse MAF coverage (< 70%) falls back to level delta too.
        let mut t = TripTracker::new(cfg, 0);
        let mut now = 0u64;
        for _ in 0..600 {
            let mut inp = trip_in(true, now);
            if now < 100_000 {
                inp.maf = Some((400, now));
            }
            inp.fuel = Some((150, 1_000));
            t.update(now, &inp);
            now += 1_000;
        }
        let mut inp = trip_in(false, now);
        inp.fuel = Some((140, now - 10_000));
        t.update(now, &inp);
        let rec = t.on_end_fix(None).unwrap();
        assert_eq!(rec.fuel_method, FuelMethod::LevelDelta);
        assert_eq!(rec.end_fix, None);

        // No MAF, no fuel readings: distance * learned L/100 km (odometer 12 km * 7.8).
        let mut t = TripTracker::new(cfg, 0);
        let (_, rec) = run_drive(&mut t, 0, None, None, None, Some((1_000, 1_012)));
        assert_eq!(rec.fuel_method, FuelMethod::Estimate);
        assert_eq!(rec.fuel_used_ml, 12 * 78);
        assert_eq!(rec.fuel_start_pct_x2, 0xFF);
        assert_eq!(rec.fuel_end_pct_x2, 0xFF);

        // No odometer either: the integrated-speed distance feeds the estimate.
        let mut t = TripTracker::new(cfg, 0);
        let (_, rec) = run_drive(&mut t, 0, None, None, None, None);
        assert_eq!(rec.fuel_method, FuelMethod::Estimate);
        assert_eq!(rec.fuel_used_ml, rec.distance_m * 78 / 1_000);

        // Nothing usable at all (never moved, no odometer).
        let mut t = TripTracker::new(cfg, 0);
        let mut still = trip_in(true, 0);
        still.speed_kmh = 0;
        t.update(0, &still);
        t.update(5_000, &still);
        let mut off = still;
        off.driving = false;
        t.update(6_000, &off);
        let rec = t.on_end_fix(None).unwrap();
        assert_eq!(rec.fuel_method, FuelMethod::Unknown);
        assert_eq!(rec.fuel_used_ml, 0);

        // Wall clock supplied at start only -> end derived from the duration.
        let mut t = TripTracker::new(cfg, 0);
        let mut inp = trip_in(true, 1_000);
        inp.wall_unix = 1_800_000_000;
        t.update(1_000, &inp);
        let mut inp = trip_in(true, 61_000);
        inp.wall_unix = 0;
        t.update(61_000, &inp);
        t.update(62_000, &trip_in(false, 62_000));
        let rec = t.on_end_fix(None).unwrap();
        assert_eq!(rec.start_unix, 1_800_000_000);
        assert_eq!(rec.duration_s, 61);
        assert_eq!(rec.end_unix, 1_800_000_061);
    }

    #[test]
    fn trip_tracker_distance_from_integrated_speed_without_odometer() {
        let cfg = CanProfileConfig::default_config();
        // No odometer: 88 km/h for 600 s (first tick has dt 0, speed 0) ~ 14.67 km.
        let mut t = TripTracker::new(cfg, 0);
        let (_, rec) = run_drive(&mut t, 0, None, None, None, None);
        assert!(
            (14_600..=14_700).contains(&rec.distance_m),
            "distance {}",
            rec.distance_m
        );
        // Odometer ends that are non-zero but end < start fall back to speed too.
        let mut t = TripTracker::new(cfg, 0);
        let (_, rec) = run_drive(&mut t, 0, None, None, None, Some((2_000, 1_000)));
        assert!((14_600..=14_700).contains(&rec.distance_m));
        // Only the last second is covered.
        let mut t = TripTracker::new(cfg, 0);
        t.update(0, &trip_in(true, 0));
        t.update(10_000, &trip_in(true, 10_000));
        t.update(11_000, &trip_in(false, 11_000));
        let rec = t.on_end_fix(None).unwrap();
        assert_eq!(rec.distance_m, 13);
        assert_eq!(
            rec.distance_quality,
            rstart_proto::DistanceQuality::Incomplete
        );
        assert_eq!(rec.fuel_method, FuelMethod::Unknown);
    }

    #[test]
    fn cluster_reading_keeps_subkilometre_distance_after_restore() {
        let mut can = VehicleCanState::new();
        can.restore_odometer_and_econ(Some(99_995), 78);
        assert!(can.odometer.is_none());
        let mut tracker = TripTracker::new(CanProfileConfig::default_config(), 0);
        // The second reading is four tenths later, within the same whole km.
        for (at, low) in [(0, 0x40), (40_000, 0x44)] {
            can.on_frame(
                CanBusId::Hs,
                CanFrame {
                    id: 0x728,
                    dlc: 8,
                    data: [0x06, 0x62, 0x61, 0x80, 0x0F, 0x42, low, 0],
                },
                at,
            );
            assert_eq!(can.odometer_km, Some(100_000));
            let mut input = trip_in(at == 0, at);
            input.odometer = can.odometer;
            tracker.update(at, &input);
        }
        let record = tracker.on_end_fix(None).unwrap();
        assert_eq!(record.distance_m, 400);
        assert_eq!(
            record.distance_quality,
            rstart_proto::DistanceQuality::Odometer
        );
    }

    #[test]
    fn trip_distance_resolution_and_plausibility() {
        use rstart_proto::DistanceQuality::*;
        let drive = |tenths, raw| {
            let mut t = TripTracker::new(CanProfileConfig::default_config(), 0);
            for at_ms in (0..=20_000).step_by(1_000) {
                let mut input = trip_in(at_ms < 20_000, at_ms);
                input.speed_kmh = 36;
                input.odometer = Some(OdometerSample {
                    raw: if at_ms == 0 { 100 } else { raw },
                    tenths,
                    at_ms,
                });
                t.update(at_ms, &input);
            }
            let rec = t.on_end_fix(None).unwrap();
            (rec.distance_m, rec.distance_quality)
        };
        assert_eq!(drive(true, 100), (200, Estimated));
        assert_eq!(drive(true, 101), (200, Estimated));
        assert_eq!(drive(true, 102), (200, Odometer));
        assert_eq!(drive(false, 101), (200, Estimated));
        assert_eq!(drive(false, 102), (2_000, Odometer));
        assert_eq!(drive(true, 99), (200, Estimated));
        assert_eq!(drive(true, 114), (1_400, Odometer));
        assert_eq!(drive(true, 115), (200, Estimated));
    }

    #[test]
    fn distance_rejects_expired_speed_and_uncertain_short_drives() {
        use rstart_proto::DistanceQuality::*;
        for (step, increments, expected) in [
            (1_000, 0, (1_000, Estimated)),
            (4_000, 0, (0, Unavailable)),
            (4_000, 1, (1_000, Incomplete)),
            (4_000, 2, (2_000, Odometer)),
        ] {
            let mut t = TripTracker::new(CanProfileConfig::default_config(), 0);
            for at_ms in (0..=100_000).step_by(step) {
                let mut input = trip_in(at_ms < 100_000, at_ms);
                input.speed_kmh = 36;
                input.odometer = Some(OdometerSample {
                    raw: 100 + if at_ms == 0 { 0 } else { increments },
                    tenths: false,
                    at_ms,
                });
                t.update(at_ms, &input);
            }
            let rec = t.on_end_fix(None).unwrap();
            assert_eq!((rec.distance_m, rec.distance_quality), expected);
        }
    }

    #[test]
    fn trip_distance_coverage_and_cached_samples() {
        use rstart_proto::DistanceQuality::*;
        for (first, quality) in [(500, Estimated), (501, Incomplete)] {
            let mut t = TripTracker::new(CanProfileConfig::default_config(), 0);
            for now in [0, first]
                .into_iter()
                .chain((1_000..=10_000).step_by(1_000))
            {
                let mut input = trip_in(now < 10_000, now);
                input.speed_updated_ms = (now != 0).then_some(now);
                input.speed_kmh = 36;
                t.update(now, &input);
            }
            let rec = t.on_end_fix(None).unwrap();
            assert_eq!(rec.distance_quality, quality);
            assert_eq!(rec.distance_m, if first == 500 { 95 } else { 94 });
        }
        for (first, last, quality) in [
            (10_000, 20_000, Odometer),
            (10_001, 20_000, Unavailable),
            (10_000, 19_999, Unavailable),
            (10_000, 10_000, Unavailable),
        ] {
            let mut t = TripTracker::new(CanProfileConfig::default_config(), 0);
            let mut input = trip_in(true, 0);
            t.update(0, &input);
            for (at_ms, raw) in [(first, 100), (last, 102)] {
                input.odometer = Some(OdometerSample {
                    raw,
                    tenths: true,
                    at_ms,
                });
                t.update(at_ms, &input);
            }
            input.driving = false;
            t.update(30_000, &input);
            assert_eq!(t.on_end_fix(None).unwrap().distance_quality, quality);
        }
    }

    #[test]
    fn trip_tracker_finalizes_on_fix_timeout_and_new_drive() {
        let cfg = CanProfileConfig::default_config();
        let mut t = TripTracker::new(cfg, 0);
        t.update(0, &trip_in(true, 0));
        t.update(10_000, &trip_in(true, 10_000));
        t.update(11_000, &trip_in(false, 11_000));
        assert!(t.is_awaiting_fix());
        // Before the timeout: still waiting.
        let until = 11_000 + cfg.trip_end_fix_timeout_ms;
        assert!(t
            .update(until - 1, &trip_in(false, until - 1))
            .record
            .is_none());
        // The timeout, counted from the end of the drive, finalizes without an end fix.
        let rec = t
            .update(until, &trip_in(false, until))
            .record
            .expect("timeout record");
        assert_eq!(rec.end_fix, None);
        assert_eq!(rec.duration_s, 11);
        assert!(!t.is_awaiting_fix());
        // A late fix has nothing to finalize.
        assert_eq!(t.on_end_fix(Some(fix(1, 2))), None);

        // Driving again before the fix arrives closes the previous trip without a fix.
        let mut t = TripTracker::new(cfg, 5);
        t.update(0, &trip_in(true, 0));
        t.update(5_000, &trip_in(false, 5_000));
        let ev = t.update(8_000, &trip_in(true, 8_000));
        assert_eq!(ev.record.unwrap().trip_id, 5);
        assert!(t.is_driving());
    }

    #[test]
    fn refuel_detector_threshold() {
        let loc = Some(fix(449_000_000, -635_000_000));
        let mut r = RefuelDetector::new(20, Some(60));
        // +19 half-percent -> not a refuel.
        assert_eq!(r.check_start(79, loc), None);
        assert_eq!(r.prev_end_x2(), Some(79));

        // Exactly the threshold (+20 = 10 points) -> refuel.
        let mut r = RefuelDetector::new(20, Some(60));
        assert_eq!(
            r.check_start(80, loc),
            Some(AlertEvent::RefuelDetected {
                pct_before_x2: 60,
                pct_after_x2: 80,
                location: loc,
            })
        );
        // Decrease or equal -> nothing; no baseline -> nothing.
        let mut r = RefuelDetector::new(20, Some(100));
        assert_eq!(r.check_start(90, loc), None);
        let mut r = RefuelDetector::new(20, None);
        assert_eq!(r.check_start(200, loc), None);
        // Baseline moves with the end-of-drive average; None leaves it alone.
        r.on_trip_end(Some(50));
        assert_eq!(r.prev_end_x2(), Some(50));
        r.on_trip_end(None);
        assert_eq!(r.prev_end_x2(), Some(50));
        assert!(r.check_start(150, None).is_some());
        // Near-full baseline cannot overflow.
        let mut r = RefuelDetector::new(20, Some(250));
        assert_eq!(r.check_start(200, None), None);
    }

    #[test]
    fn refuel_detected_from_tracker_start_average() {
        let cfg = CanProfileConfig::default_config();
        let mut t = TripTracker::new(cfg, 0);
        let mut r = RefuelDetector::new(cfg.refuel_threshold_pct_x2, Some(40));
        let mut alert = None;
        let mut now = 0u64;
        for _ in 0..40 {
            let mut inp = trip_in(true, now);
            // Two raw readings after the refuel (40 -> 150).
            inp.fuel = Some((150, if now >= 10_000 { 10_000 } else { 1_000 }));
            let ev = t.update(now, &inp);
            if let Some(avg) = ev.start_avg_fuel_x2 {
                alert = r.check_start(avg, t.last_parked_fix());
            }
            now += 1_000;
        }
        assert!(matches!(
            alert,
            Some(AlertEvent::RefuelDetected {
                pct_before_x2: 40,
                pct_after_x2: 150,
                ..
            })
        ));
    }

    #[test]
    fn distance_negotiation_preserves_the_queued_record() {
        let legacy = trip(1);
        let mut measured = legacy;
        measured.distance_quality = DistanceQuality::Estimated;
        let mut restored = TripQueue::new();
        restored.push(decode_trip(&encode_trip(&measured)).unwrap());
        let record = *restored.peek_oldest().unwrap();
        let mut session = DistanceSupport::Unknown;
        assert_eq!(session.outbound(0, legacy), Some(Packet::TripPush(legacy)));
        assert_eq!(session.outbound(10, record), Some(Packet::DistanceProbe));
        assert_eq!(session.outbound(3_009, record), None);
        for t in [3_010, 6_010] {
            assert_eq!(session.outbound(t, record), Some(Packet::DistanceProbe));
            assert_eq!(session.outbound(t + 2_999, record), None);
        }
        assert_eq!(
            session.outbound(9_010, record),
            Some(Packet::TripPush(legacy))
        );
        // Not acknowledged; the answer to a probe came late.
        session.confirm();
        assert_eq!(
            session.outbound(33_010, record),
            Some(Packet::TripPush(measured))
        );
        assert_eq!(restored.peek_oldest(), Some(&measured));
        let mut session = DistanceSupport::Unknown;
        assert_eq!(
            session.outbound(40_000, record),
            Some(Packet::DistanceProbe)
        );
        // The first probe is lost; the second one is answered.
        assert_eq!(
            session.outbound(43_000, record),
            Some(Packet::DistanceProbe)
        );
        session.confirm();
        assert_eq!(
            session.outbound(43_501, record),
            Some(Packet::TripPush(measured))
        );
    }

    #[test]
    fn a_trip_goes_again_until_its_ack_and_the_next_one_follows_at_once() {
        let mut sender = TripSender::default();
        assert_eq!(sender.next(0, None), None);
        let (first, second) = (trip(1), trip(2));
        let sent = sender.next(0, Some(&first));
        assert_eq!(sent, Some(Packet::TripPush(first)));
        // The modem did not take it: again at the next pass.
        assert!(!sender.awaiting_ack());
        assert_eq!(sender.next(5, Some(&first)), sent);

        sender.on_sent(5, &sent.unwrap());
        assert!(sender.awaiting_ack());
        assert_eq!(sender.next(30_004, Some(&first)), None);
        assert_eq!(sender.next(30_005, Some(&first)), sent);
        sender.on_sent(30_005, &sent.unwrap());
        sender.on_ack();
        assert!(!sender.awaiting_ack());
        assert_eq!(
            sender.next(30_010, Some(&second)),
            Some(Packet::TripPush(second))
        );
    }

    #[test]
    fn each_session_asks_again_whether_the_relay_knows_the_distance_quality() {
        let mut measured = trip(1);
        measured.distance_quality = DistanceQuality::Estimated;
        let mut sender = TripSender::default();
        for start_ms in [0, 10_000] {
            sender.on_new_session();
            let question = sender.next(start_ms, Some(&measured));
            assert_eq!(question, Some(Packet::DistanceProbe));
            sender.on_sent(start_ms, &question.unwrap());
            assert!(!sender.awaiting_ack(), "the trip itself has not gone yet");

            sender.on_distance_supported();
            let sent = sender.next(start_ms + 100, Some(&measured));
            assert_eq!(sent, Some(Packet::TripPush(measured)));
            sender.on_sent(start_ms + 100, &sent.unwrap());
            assert!(sender.awaiting_ack());
        }
    }
}
