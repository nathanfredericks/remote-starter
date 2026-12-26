//! Everything the relay holds, and what the packets of a car and the passing of time change in it.
//!
//! Each field owns its part of the memory and its files. What is here only joins them: it decides
//! which of them get a packet, and in which order. Nothing here waits: what is left to do once the
//! state is unlocked comes back as a list of [`Effect`]s.

use std::sync::Arc;
use std::time::Duration;

use rstart_proto::{
    AlertEvent, GpsFix, IdleRecord, LogChunk, Packet, TelemetryBatch, TelemetrySnapshot, TripRecord,
};

use crate::alerts::{Alerts, CarAlert, REPLAY_SIDE_EFFECT_MAX_AGE_S};
use crate::cars::Cars;
use crate::climate::{climate_decision, ClimateDecision, ParkPosition};
use crate::clock::Now;
use crate::config::encode_hex;
use crate::device_log::DeviceLog;
use crate::effect::{Answer, Effect};
use crate::fuel::{self, Fuel};
use crate::inventory::{EntryKind, Ledger};
use crate::link::UsedHandshakes;
use crate::local_time::LocalTime;
use crate::lock_screen::LockScreens;
use crate::notify::{climate_push, lock_push, refuel_push};
use crate::ota::UpdateImages;
use crate::parks::{parked_by, parked_fix, Parks, FRESH_FIX_S};
use crate::prices::Prices;
use crate::push_tokens::PushTokens;
use crate::records::{Fix, RefuelView, TripEntry};
use crate::refuels::{FillUp, Refuels};
use crate::runs::{Run, Runs};
use crate::settings::SettingsBook;
use crate::store::Store;
use crate::trips::Trips;
use crate::weather::Forecasts;
use crate::zones::ZoneMap;
use crate::RelayEvent;

pub(crate) struct RelayState {
    pub(crate) cars: Cars,
    pub(crate) used_handshakes: UsedHandshakes,
    pub(crate) images: UpdateImages,
    pub(crate) prices: Prices,
    pub(crate) trips: Trips,
    pub(crate) refuels: Refuels,
    pub(crate) runs: Runs,
    pub(crate) fuel: Fuel,
    pub(crate) settings: SettingsBook,
    pub(crate) weather: Forecasts,
    pub(crate) parks: Parks,
    pub(crate) alerts: Alerts,
    pub(crate) device_log: DeviceLog,
    pub(crate) lock_screens: LockScreens,
    /// Local time for the day and hour of the climate reminder.
    local_time: LocalTime,
}

impl RelayState {
    pub(crate) fn load(
        store: Store,
        zones: Arc<ZoneMap>,
        tokens: PushTokens,
        now: Now,
        tank_ml: u64,
        gauge_full_ml: u64,
        local_time: LocalTime,
    ) -> std::io::Result<Self> {
        Ok(Self {
            local_time,
            prices: Prices::load(store.clone(), zones)?,
            settings: SettingsBook::load(store.clone())?,
            weather: Forecasts::load(store.clone())?,
            trips: Trips::load(store.clone())?,
            refuels: Refuels::load(store.clone(), tank_ml, gauge_full_ml)?,
            runs: Runs::load(store.clone())?,
            fuel: Fuel::load(store.clone(), tank_ml)?,
            alerts: Alerts::load(store.clone())?,
            used_handshakes: UsedHandshakes::load(store.clone())?,
            device_log: DeviceLog::load(store)?,
            parks: Parks::default(),
            cars: Cars::default(),
            images: UpdateImages::default(),
            lock_screens: LockScreens::restore(tokens, now),
        })
    }

    /// Takes in a packet from a car. Returns what is left to do, in order.
    pub(crate) fn packet(&mut self, device_id: [u8; 8], packet: Packet, now: Now) -> Vec<Effect> {
        let mut out = Vec::new();
        if let Err(e) = self.handle(device_id, packet, now, &mut out) {
            // Then there is no answer in `out`, so the car sends the packet again.
            let car = encode_hex(&device_id);
            eprintln!("relay: a packet from {car} is not stored, not acking: {e}");
        }
        // Last, because the packet can be a report of the run that was silent.
        if let Err(e) = self.runs.close_silent(&device_id, now) {
            eprintln!("relay: silent run not stored: {e}");
        }
        let car = self.cars.get(&device_id);
        let snapshot = car.and_then(|c| c.live.shadow.latest_snapshot);
        self.parks.note_key(&device_id, snapshot.as_ref(), now);
        out
    }

    /// Returns what has become due since the last time, without a packet: reminders to lock a car,
    /// and reloads held back.
    pub(crate) fn due(&mut self, now: Now) -> Vec<([u8; 8], Effect)> {
        let mut out = Vec::new();
        for (&device_id, car) in self.cars.iter() {
            let snapshot = car.live.shadow.latest_snapshot.as_ref();
            if let Some(reminder) = self.parks.lock_reminder(&device_id, snapshot, now) {
                out.push((device_id, Effect::Push(lock_push(&device_id, reminder))));
            }
            let reloads = self.lock_screens.due(&device_id, now);
            out.extend(reloads.into_iter().map(|reload| (device_id, reload)));
        }
        out
    }

    fn handle(
        &mut self,
        device_id: [u8; 8],
        packet: Packet,
        now: Now,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        let Some(car) = self.cars.get_mut(&device_id) else {
            return Ok(());
        };
        match packet {
            Packet::Keepalive { vbat_mv, state } => {
                car.live.keepalive(vbat_mv, state);
                out.push(Effect::Answer(Answer::time_sync(now)));
            }
            Packet::ChallengeResp { req_id, nonce } => {
                car.waiting.challenge_answered(req_id, nonce);
            }
            Packet::CommandResult {
                req_id,
                outcome,
                snapshot,
            } => {
                car.live.set(snapshot, now);
                car.waiting.command_answered(req_id, outcome, snapshot);
                out.push(Effect::Event(RelayEvent::Telemetry {
                    device_id,
                    snapshot,
                }));
                self.observe(device_id, &snapshot, now, out);
            }
            Packet::TelemetryPush(sent) => self.telemetry(device_id, &sent, now, out),
            Packet::AlertPush {
                alert_seq: seq,
                boot_id,
                age_s,
                alert,
                snapshot,
            } => {
                let sent = CarAlert {
                    seq,
                    boot_id,
                    age_s,
                    alert,
                    snapshot,
                };
                self.alert(device_id, &sent, now, out)?;
            }
            Packet::UnreadAlert {
                alert_seq,
                boot_id,
                age_s,
                number,
            } => {
                let car = encode_hex(&device_id);
                eprintln!("relay: alert number {number} from {car} is unknown, stored unread");
                let header = (alert_seq, boot_id, age_s);
                let stored = self.alerts.store_unread(device_id, header, &packet, now)?;
                out.push(Effect::Answer(Answer::alert(stored)));
            }
            Packet::TripPush(sent) => self.trip(device_id, &sent, now, out)?,
            Packet::IdlePush(sent) => self.run(device_id, &sent, now, out)?,
            Packet::LogPush(sent) => self.log_chunk(device_id, &sent, now, out)?,
            Packet::DistanceProbe => out.push(Effect::Answer(Answer::distance())),
            Packet::OtaChunkReq(asked) => {
                let chunk = self.images.chunk(&asked);
                out.extend(chunk.map(|chunk| Effect::Answer(Answer::chunk(chunk))));
            }
            // Only the relay sends these.
            Packet::ChallengeReq { .. }
            | Packet::CommandExec { .. }
            | Packet::BatchAck { .. }
            | Packet::AlertAck { .. }
            | Packet::IdleAck { .. }
            | Packet::TripAck { .. }
            | Packet::LogAck(_)
            | Packet::TimeSync { .. }
            | Packet::DistanceSupported
            | Packet::OtaChunkResp(_) => {}
        }
        Ok(())
    }

    /// Looks at live snapshots once, and answers every copy.
    fn telemetry(
        &mut self,
        device_id: [u8; 8],
        sent: &TelemetryBatch,
        now: Now,
        out: &mut Vec<Effect>,
    ) {
        let car = self.cars.get_mut(&device_id);
        if car.is_some_and(|car| car.take_batch(sent, now)) {
            let snapshots = sent.as_slice();
            if let Some(&snapshot) = snapshots.last() {
                out.push(Effect::Event(RelayEvent::Telemetry {
                    device_id,
                    snapshot,
                }));
            }
            for snapshot in snapshots {
                self.observe(device_id, snapshot, now, out);
            }
        }
        out.push(Effect::Answer(Answer::batch(sent.batch_seq)));
    }

    /// Stores and announces an alert once, also across restarts, and answers every copy.
    fn alert(
        &mut self,
        device_id: [u8; 8],
        sent: &CarAlert,
        now: Now,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        if let Some(stored) = self.alerts.find(&device_id, sent) {
            out.push(Effect::Answer(Answer::alert(stored)));
            return Ok(());
        }
        // The fill-up comes first: a stored alert counts as handled and is not looked at again.
        if let Some(fill_up) = sent.fill_up(now) {
            self.fill_up(device_id, &fill_up, sent.is_late(), out)?;
        }
        let answer = Answer::alert(self.alerts.store(device_id, sent, now)?);
        self.announce(device_id, sent, now, out);
        out.push(Effect::Answer(answer));
        Ok(())
    }

    /// Stores a fill-up that the car reports and announces it if it is news. A late one is not
    /// pushed.
    fn fill_up(
        &mut self,
        device_id: [u8; 8],
        sent: &FillUp,
        is_late: bool,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        let pricing = self.prices.for_car(&self.settings.of(&device_id));
        if let Some(refuel) = self.refuels.detect(device_id, sent, pricing)? {
            if !is_late {
                out.push(Effect::Push(refuel_push(&refuel)));
            }
            out.push(Effect::Event(RelayEvent::RefuelDetected {
                device_id,
                refuel,
            }));
        }
        Ok(())
    }

    /// Takes in what a new alert says about the car. A late one is not pushed.
    fn announce(&mut self, device_id: [u8; 8], sent: &CarAlert, now: Now, out: &mut Vec<Effect>) {
        let (alert, snapshot, is_late) = (sent.alert, sent.snapshot, sent.is_late());
        let raised = sent.raised(now);
        let is_newest = self.cars.get_mut(&device_id).is_some_and(|car| {
            car.live.shadow.alerts_received += 1;
            car.live.offer(snapshot, raised)
        });
        if !is_late {
            out.push(Effect::NotifyAlert(alert, snapshot));
        }
        out.push(Effect::Event(RelayEvent::Alert {
            device_id,
            alert,
            snapshot,
            raised_unix: raised.map(|t| t as u64),
        }));
        if let AlertEvent::Parked { last_fix, .. } = alert {
            if is_late {
                self.late_park(device_id, last_fix, raised);
            } else {
                self.park(device_id, last_fix, raised.unwrap_or(now.unix), now, out);
            }
        }
        // After a park has been taken in, so its own snapshot counts for that park.
        if is_newest && !is_late {
            let taken = now.unix - i64::from(sent.age_s);
            self.update_phone(device_id, &snapshot, Some(alert), taken, now, out);
        }
    }

    /// Begins the park that the car reports, and its reminders.
    fn park(
        &mut self,
        device_id: [u8; 8],
        last_fix: Option<GpsFix>,
        parked_unix: i64,
        now: Now,
        out: &mut Vec<Effect>,
    ) {
        // The car repeats the report until it is answered, so a newer place can come first.
        let known = self.parks.place_held(&device_id, parked_unix);
        let own = last_fix.map(Fix::from);
        let place = known.or(own);
        if let Some(car) = self.cars.get_mut(&device_id) {
            car.live.fix = place.or(car.live.fix);
        }
        let settings = self.settings.of(&device_id);
        let climate = &settings.climate;
        let new_fix = known.or(own.filter(|fix| fix.age_s <= 60));
        let climate_waits = climate.enabled && climate.home.is_some() && new_fix.is_none();
        let climate_waiting_since = climate_waits.then_some(now.unix);
        let minutes = settings.unlocked_reminder_min;
        let unlocked_reminder = minutes.map(|min| Duration::from_secs(60 * u64::from(min)));
        self.parks.begin(
            device_id,
            parked_unix,
            climate_waiting_since,
            unlocked_reminder,
        );

        if self.parks.wants_position(&device_id, place) {
            out.push(Effect::WakeApp);
        }
        out.extend(new_fix.and_then(|fix| self.climate_reminder(&device_id, fix, now)));
        let forecast = self.weather.get(&device_id);
        if climate.enabled && forecast.is_none_or(|w| now.unix - w.fetched_unix > 3600) {
            out.push(Effect::RefreshWeather);
        }
    }

    /// Takes in a park that is reported late. It gets no reminder decided "now", only its position
    /// is kept, when the time is known and newer than the fix held.
    fn late_park(&mut self, device_id: [u8; 8], last_fix: Option<GpsFix>, raised: Option<i64>) {
        // The car sends its alerts oldest first, so the park held here is an earlier one.
        self.parks.end_reminders(&device_id);
        let car = self.cars.get_mut(&device_id);
        if let (Some(car), Some(fix), Some(raised)) = (car, last_fix, raised) {
            // This alert's own snapshot, just as old, may already be held.
            car.live.offer_fix(fix.into(), raised, true);
        }
    }

    /// Stores a trip and settles what waited for its end.
    fn trip(
        &mut self,
        device_id: [u8; 8],
        sent: &TripRecord,
        now: Now,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        let pricing = self.prices.for_car(&self.settings.of(&device_id));
        let (stored, is_new) = self.trips.record(device_id, sent, now, pricing)?;
        let answer = Answer::trip(sent, stored);
        if is_new {
            let trip = TripEntry::clone(stored);
            self.place_park(device_id, sent, now, out);
            out.push(Effect::Event(RelayEvent::TripRecorded { device_id, trip }));
        }
        out.push(Effect::Answer(answer));
        Ok(())
    }

    /// The end of a new trip is where the car is parked now, unless the trip was uploaded late and
    /// ended at an older park.
    fn place_park(
        &mut self,
        device_id: [u8; 8],
        trip: &TripRecord,
        now: Now,
        out: &mut Vec<Effect>,
    ) {
        let Some(place) = trip.end_fix.map(Fix::from) else {
            return;
        };
        // A park that begins after the trip has arrived is another one.
        let parked_by = parked_by(trip.end_unix).min(now.unix);
        self.parks.hold_place(device_id, place, parked_by);
        let park = self.parks.of(&device_id);
        if !park.is_some_and(|p| p.is_end_of_trip(trip.end_unix)) {
            return;
        }
        let end_unix = i64::from(trip.end_unix);
        out.extend(self.deferred_climate_reminder(&device_id, place, end_unix, now));
        let is_live = now.unix - end_unix <= i64::from(REPLAY_SIDE_EFFECT_MAX_AGE_S);
        if is_live && self.parks.wants_position(&device_id, Some(place)) {
            out.push(Effect::WakeApp);
        }
    }

    /// Takes in what the car says about a run. Only one that has ended gets an answer.
    fn run(
        &mut self,
        device_id: [u8; 8],
        sent: &IdleRecord,
        now: Now,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        let pricing = self.prices.for_car(&self.settings.of(&device_id));
        let ended = self
            .runs
            .report(device_id, sent, now, pricing, &mut self.fuel)?;
        out.extend(ended.map(|run| Effect::Answer(Answer::run(run))));
        Ok(())
    }

    /// Stores a part of the drive log and takes in what its newest records say about the car.
    fn log_chunk(
        &mut self,
        device_id: [u8; 8],
        sent: &LogChunk,
        now: Now,
        out: &mut Vec<Effect>,
    ) -> std::io::Result<()> {
        let Some(car) = self.cars.get_mut(&device_id) else {
            return Ok(());
        };
        let newest = self.device_log.ingest(device_id, sent, now)?;
        let snapshot = newest
            .snapshot
            .filter(|&(taken, snapshot)| car.live.offer_logged(snapshot, taken));
        if let Some((taken, fix)) = newest.fix {
            car.live.offer_fix(fix.into(), taken, false);
        }
        if let Some((taken, snapshot)) = snapshot {
            out.push(Effect::Event(RelayEvent::Telemetry {
                device_id,
                snapshot,
            }));
            // This is how the car's telemetry normally arrives; a backlog is not live.
            if now.unix.saturating_sub(taken) <= i64::from(REPLAY_SIDE_EFFECT_MAX_AGE_S) {
                self.update_phone(device_id, &snapshot, None, taken.min(now.unix), now, out);
            }
        }
        let cursor = self.device_log.cursor(&device_id);
        out.push(Effect::Answer(Answer::log(cursor, newest.gap)));
        Ok(())
    }

    /// Looks at a snapshot that the car took just now: its parked position, its gauge, and what
    /// the phone shows of it.
    fn observe(
        &mut self,
        device_id: [u8; 8],
        snapshot: &TelemetrySnapshot,
        now: Now,
        out: &mut Vec<Effect>,
    ) {
        let place = parked_fix(snapshot);
        let Some(car) = self.cars.get_mut(&device_id) else {
            return;
        };
        car.live.fix = place.or(car.live.fix);
        let price = self.price_now(&device_id, now);
        self.fuel
            .seed(device_id, snapshot.fuel_pct_x2, now.unix, price);
        self.update_phone(device_id, snapshot, None, now.unix, now, out);
        // An older fix may predate the park, so it doesn't settle the decision.
        if let Some(fix) = place.filter(|fix| fix.age_s <= FRESH_FIX_S) {
            // The car takes this fix once per park, just after the key-off.
            let key_off_unix = now.unix - i64::from(fix.age_s);
            out.extend(self.deferred_climate_reminder(&device_id, fix, key_off_unix, now));
            // It takes the fix after it has parked, so a park of the same second is a later one.
            self.parks.hold_place(device_id, fix, key_off_unix - 1);
        }
    }

    /// Lets the phone follow the newest snapshot of the car, `taken` then (Unix seconds), with the
    /// alert it came with if any. Only for live ones: old records uploaded late must not move the
    /// Lock Screen.
    fn update_phone(
        &mut self,
        device_id: [u8; 8],
        snapshot: &TelemetrySnapshot,
        alert: Option<AlertEvent>,
        taken: i64,
        now: Now,
        out: &mut Vec<Effect>,
    ) {
        out.extend(
            self.lock_screens
                .observe(device_id, snapshot, alert, taken, now),
        );
        if self.parks.wants_position(&device_id, parked_fix(snapshot)) {
            out.push(Effect::WakeApp);
        }
    }

    /// Completes a climate decision deferred by a park without a fresh fix, once its position is
    /// known. Settles it either way.
    fn deferred_climate_reminder(
        &mut self,
        device_id: &[u8; 8],
        place: Fix,
        key_off_unix: i64,
        now: Now,
    ) -> Option<Effect> {
        if !self.parks.settle_climate(device_id, key_off_unix, now) {
            return None;
        }
        self.climate_reminder(device_id, place, now)
    }

    /// The climate reminder for a park at `place`, at most once per local calendar day.
    fn climate_reminder(&self, device_id: &[u8; 8], place: Fix, now: Now) -> Option<Effect> {
        let (day, _) = self.local_time.day_and_hour(now.unix);
        if self.parks.is_reminded(device_id, day) {
            return None;
        }
        let pos = ParkPosition {
            lat_e7: place.lat_e7,
            lon_e7: place.lon_e7,
            accuracy_m: place.accuracy_m,
        };
        let (settings, forecast) = (self.settings.of(device_id), self.weather.get(device_id));
        match climate_decision(&settings, pos, forecast, now.unix, self.local_time) {
            ClimateDecision::Notify {
                title,
                body,
                need,
                forecast_c,
            } => {
                let push = climate_push(device_id, title, body, need, forecast_c);
                Some(Effect::ClimatePush { push, day })
            }
            _ => None,
        }
    }

    /// The price of fuel where the car is, as far as that is known.
    pub(crate) fn price_now(&self, device_id: &[u8; 8], now: Now) -> Option<u32> {
        let pricing = self.prices.for_car(&self.settings.of(device_id));
        let car = self.cars.get(device_id);
        let fix = car.and_then(|c| c.live.fix.as_ref());
        let cost = pricing.cost(fix, now.unix, 0);
        cost.price_tenths_cent_per_l
    }

    /// The fuel ledger of a car, which ends with its run in progress if `live` is that.
    pub(crate) fn ledger(&self, device_id: &[u8; 8], live: Option<&Run>) -> Ledger {
        let (trips, refuels, runs) = (&self.trips, &self.refuels, &self.runs);
        self.fuel
            .ledger(device_id, trips, refuels, runs, live, &self.prices)
    }

    /// Adds to fill-ups of one car what its fuel ledger says about them.
    pub(crate) fn add_ledger_costs(&self, device_id: &[u8; 8], refuels: &mut [RefuelView]) {
        let costs = fuel::costs(&self.ledger(device_id, None), EntryKind::Refuel);
        for r in refuels {
            if let Some(&(cost, price)) = costs.get(&r.entry.refuel_id) {
                r.inventory_cost_millicents = cost;
                r.average_price_tenths_cent_per_l = price;
            }
        }
    }

    /// Where the car stood at `time`, from the drives before and after. Without a fix from those the
    /// place is unknown: the last fix held here can be from another park, in a different pricing
    /// zone.
    pub(crate) fn place_at(&self, device_id: &[u8; 8], time: i64) -> Option<Fix> {
        let trips = self.trips.of(device_id).iter();
        let previous = trips
            .clone()
            .filter(|t| i64::from(t.end_unix) <= time)
            .max_by_key(|t| t.end_unix)
            // The drive to this park may not have arrived yet. The one before ended elsewhere.
            .filter(|t| {
                self.parks
                    .of(device_id)
                    .is_none_or(|p| p.parked_unix > time || p.is_end_of_trip(t.end_unix))
            });
        let next = trips
            .filter(|t| i64::from(t.start_unix) >= time)
            .min_by_key(|t| t.start_unix);
        next.and_then(|t| t.start_fix)
            .or_else(|| previous.and_then(|t| t.end_fix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::parse_nserb;
    use crate::settings::{Home, Settings};
    use crate::weather::Weather;
    use rstart_proto::{
        CommandOutcome, DistanceQuality, FuelMethod, LocationReport, LockState, LogBody, LogRecord,
        ParkSource, VehicleState, UNKNOWN_FUEL_X2,
    };
    use std::sync::LazyLock;
    use tokio::time::Instant;

    const CAR: [u8; 8] = [7; 8];
    const TRIP_END: u32 = 1_700_000_600;
    const PLACE: GpsFix = GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s: 0,
    };
    /// In another price zone than [`PLACE`], and far from the home there.
    const ELSEWHERE: GpsFix = GpsFix {
        lat_e7: 443_780_000,
        lon_e7: -645_190_000,
        ..PLACE
    };

    fn relay_with_a_car() -> RelayState {
        let (store, tokens) = (Store::memory(), PushTokens::memory());
        let mut st = RelayState::load(
            store,
            ZoneMap::embedded(),
            tokens,
            after_trip(0),
            51_100,
            53_300,
            LocalTime::default(),
        )
        .unwrap();
        st.cars.register(CAR, [9; 32], 1);
        st
    }

    /// Both clocks, `seconds` after the end of the trip.
    fn after_trip(seconds: i64) -> Now {
        static DAY_BEFORE: LazyLock<Instant> = LazyLock::new(Instant::now);
        Now {
            unix: i64::from(TRIP_END) + seconds,
            mono: *DAY_BEFORE + Duration::from_secs((86_400 + seconds) as u64),
        }
    }

    /// The climate reminder on, for a home at [`PLACE`], with a cold forecast fetched at that time.
    fn expect_a_cold_night(st: &mut RelayState, fetched_unix: i64) {
        let (city_lat, city_lon) = (44.6476, -63.5806);
        let mut settings = Settings::default();
        settings.climate.enabled = true;
        settings.climate.home = Some(Home {
            lat: city_lat,
            lon: city_lon,
        });
        st.settings.put(CAR, settings, fetched_unix).unwrap();
        let cold = Weather {
            city: "Halifax".into(),
            city_lat,
            city_lon,
            target_lat_e7: PLACE.lat_e7,
            target_lon_e7: PLACE.lon_e7,
            low_c: Some(-12),
            high_c: Some(3),
            issued: None,
            fetched_unix,
        };
        st.weather.set(CAR, cold);
    }

    fn trip() -> Packet {
        trip_to(PLACE, TRIP_END)
    }

    fn trip_to(place: GpsFix, end_unix: u32) -> Packet {
        Packet::TripPush(TripRecord {
            trip_id: 1,
            start_unix: TRIP_END - 600,
            end_unix,
            duration_s: 600,
            start_fix: None,
            end_fix: Some(place),
            odo_start_km: 100,
            odo_end_km: 108,
            distance_m: 8_000,
            distance_quality: DistanceQuality::Odometer,
            fuel_used_ml: 500,
            fuel_method: FuelMethod::Maf,
            fuel_start_pct_x2: UNKNOWN_FUEL_X2,
            fuel_end_pct_x2: UNKNOWN_FUEL_X2,
            max_speed_kmh: 90,
        })
    }

    fn alert(alert_seq: u32, age_s: u32, alert: AlertEvent) -> Packet {
        Packet::AlertPush {
            alert_seq,
            boot_id: 0,
            age_s,
            alert,
            snapshot: TelemetrySnapshot::default(),
        }
    }

    fn parked(last_fix: Option<GpsFix>) -> AlertEvent {
        AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix,
            fuel_pct_x2: UNKNOWN_FUEL_X2,
            odometer_km: 0,
        }
    }

    /// A snapshot with a new position at [`PLACE`].
    fn at_place() -> TelemetrySnapshot {
        at_place_since(0)
    }

    fn at_place_since(age_min: u32) -> TelemetrySnapshot {
        TelemetrySnapshot {
            location: LocationReport::ParkedFix {
                lat_e7: PLACE.lat_e7,
                lon_e7: PLACE.lon_e7,
                acc_m: 5,
                age_min,
            },
            ..Default::default()
        }
    }

    fn live(snapshots: &[TelemetrySnapshot]) -> Packet {
        let mut batch = TelemetryBatch::new(1);
        for snapshot in snapshots {
            batch.push(*snapshot);
        }
        Packet::TelemetryPush(batch)
    }

    fn unlocked() -> TelemetrySnapshot {
        TelemetrySnapshot {
            lock_state: LockState::Unlocked,
            ..Default::default()
        }
    }

    fn result(snapshot: TelemetrySnapshot) -> Packet {
        Packet::CommandResult {
            req_id: 1,
            outcome: CommandOutcome::Confirmed,
            snapshot,
        }
    }

    fn wakes_the_app(effects: &[Effect]) -> bool {
        effects.iter().any(|e| matches!(e, Effect::WakeApp))
    }

    fn reminds_of_the_cold(effects: &[Effect]) -> bool {
        let is_reminder = |e: &Effect| matches!(e, Effect::ClimatePush { .. });
        effects.iter().any(is_reminder)
    }

    /// The latitude of the place held, which tells the places of these tests apart.
    fn place_held(st: &RelayState) -> Option<i32> {
        st.cars.get(&CAR).unwrap().live.fix.map(|fix| fix.lat_e7)
    }

    fn name(effect: &Effect) -> &'static str {
        match effect {
            Effect::Event(RelayEvent::TripRecorded { .. }) => "trip event",
            Effect::Event(RelayEvent::RefuelDetected { .. }) => "fill-up event",
            Effect::Event(RelayEvent::Alert { .. }) => "alert event",
            Effect::Event(RelayEvent::Telemetry { .. }) => "telemetry event",
            Effect::Answer(_) => "answer",
            other => panic!("{other:?}"),
        }
    }

    /// The tests with a car notice an answer that is too early only when a push comes after it,
    /// and these five have none.
    #[test]
    fn the_answer_comes_last_when_nothing_is_pushed_too() {
        let fill_up = AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 160,
            location: None,
        };
        let mut log = LogChunk::new(1, 100, 0);
        log.push(&LogRecord {
            seq: 1,
            boot_id: 1,
            mono_s: 100,
            body: LogBody::Telem(TelemetrySnapshot::default()),
        })
        .unwrap();
        let mut st = relay_with_a_car();
        for (packet, expected) in [
            (Packet::LogPush(log), &["telemetry event", "answer"][..]),
            (live(&[at_place()]), &["telemetry event", "answer"]),
            (trip(), &["trip event", "answer"]),
            (alert(1, 3600, parked(None)), &["alert event", "answer"]),
            (
                alert(2, 3600, fill_up),
                &["fill-up event", "alert event", "answer"],
            ),
        ] {
            let effects = st.packet(CAR, packet, after_trip(100));
            assert_eq!(effects.iter().map(name).collect::<Vec<_>>(), expected);
            let copy = st.packet(CAR, packet, after_trip(100));
            assert_eq!(copy.iter().map(name).collect::<Vec<_>>(), ["answer"]);
        }
    }

    /// Here the place of a park is news that only one of the snapshots has.
    #[test]
    fn the_newest_live_snapshot_is_announced_and_then_all_are_looked_at() {
        let without_place = TelemetrySnapshot::default();
        for (packet, newest) in [
            (live(&[at_place(), without_place]), without_place),
            (live(&[without_place, at_place()]), at_place()),
            (result(at_place()), at_place()),
        ] {
            let mut st = relay_with_a_car();
            st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
            let effects = st.packet(CAR, packet, after_trip(1));
            let announced = RelayEvent::Telemetry {
                device_id: CAR,
                snapshot: newest,
            };
            assert!(
                matches!(&effects[..], [Effect::Event(event), Effect::WakeApp, ..] if *event == announced),
                "{packet:?}: {effects:?}"
            );
        }
    }

    #[test]
    fn a_trip_wakes_the_app_only_while_its_end_is_news() {
        for (age_s, is_news) in [(600, true), (601, false)] {
            let mut st = relay_with_a_car();
            st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
            let effects = st.packet(CAR, trip(), after_trip(age_s));
            assert_eq!(wakes_the_app(&effects), is_news, "{age_s} s after its end");
            // Each park wakes it once, and an old trip does not use that up.
            let mut later = Vec::new();
            st.observe(CAR, &at_place(), after_trip(age_s), &mut later);
            assert_eq!(wakes_the_app(&later), !is_news, "{age_s} s after its end");
        }
    }

    #[test]
    fn a_trip_led_to_a_park_that_began_within_two_minutes_of_its_end() {
        for (parked_s, is_its_end) in [(120, true), (121, false)] {
            let mut st = relay_with_a_car();
            st.packet(CAR, alert(1, 0, parked(None)), after_trip(parked_s));
            let effects = st.packet(CAR, trip(), after_trip(parked_s));
            assert_eq!(wakes_the_app(&effects), is_its_end, "{parked_s} s after it");

            // The same when the trip comes first.
            let mut st = relay_with_a_car();
            let park = alert(1, 130 - parked_s as u32, parked(None));
            st.packet(CAR, trip(), after_trip(130));
            let effects = st.packet(CAR, park, after_trip(130));
            assert_eq!(wakes_the_app(&effects), is_its_end, "{parked_s} s after it");
        }
    }

    /// The car repeats the report of a park until it is answered, so the place can come first. Here
    /// it shifts into Park 5 s before its key goes off.
    #[test]
    fn a_park_gets_one_reminder_and_one_wake_up_whatever_comes_first() {
        for order in [
            "park trip",
            "trip park",
            "park snapshot",
            "snapshot park",
            "park trip snapshot",
            "trip park snapshot",
            "trip snapshot park",
            "park snapshot trip",
            "snapshot park trip",
            "snapshot trip park",
        ] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            let mut effects = Vec::new();
            for (what, arrival) in order.split(' ').zip([20, 22, 28]) {
                let now = after_trip(arrival);
                match what {
                    "park" => {
                        let park = alert(1, 5 + arrival as u32, parked(None));
                        effects.extend(st.packet(CAR, park, now));
                    }
                    "trip" => effects.extend(st.packet(CAR, trip(), now)),
                    _ => st.observe(CAR, &at_place(), now, &mut effects),
                }
            }
            let reminders = effects
                .iter()
                .filter(|e| matches!(e, Effect::ClimatePush { .. }));
            let wake_ups = effects.iter().filter(|e| matches!(e, Effect::WakeApp));
            assert_eq!((reminders.count(), wake_ups.count()), (1, 1), "{order}");
        }
    }

    #[test]
    fn a_park_does_not_use_the_place_of_the_one_before() {
        // Seconds since the end of the trip at which its place arrived and the car parked again.
        for (arrival, parked_again) in [(40, 60), (200, 150)] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            st.packet(CAR, trip(), after_trip(arrival));
            let park = alert(1, 210 - parked_again, parked(None));
            let mut effects = st.packet(CAR, park, after_trip(210));
            effects.extend(st.packet(CAR, trip(), after_trip(211)));
            let is_used = wakes_the_app(&effects) || reminds_of_the_cold(&effects);
            assert!(!is_used, "trip after {arrival} s: {effects:?}");
        }

        for (arrival, age_min, parked_again) in [(40, 0, 60), (200, 2, 150)] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            let seen = at_place_since(age_min);
            st.observe(CAR, &seen, after_trip(arrival), &mut Vec::new());
            let park = alert(1, 210 - parked_again, parked(None));
            let effects = st.packet(CAR, park, after_trip(210));
            let is_used = wakes_the_app(&effects) || reminds_of_the_cold(&effects);
            assert!(!is_used, "snapshot after {arrival} s: {effects:?}");
        }
    }

    /// The car can hand over a trip from the days before in between.
    #[test]
    fn an_old_trip_does_not_replace_the_place_of_the_park_that_is_still_to_come() {
        let mut st = relay_with_a_car();
        st.observe(CAR, &at_place(), after_trip(20), &mut Vec::new());
        st.packet(CAR, trip_to(ELSEWHERE, TRIP_END - 7_200), after_trip(22));
        let effects = st.packet(CAR, alert(1, 28, parked(None)), after_trip(28));
        assert!(wakes_the_app(&effects), "{effects:?}");
        assert_eq!(place_held(&st), Some(PLACE.lat_e7));
    }

    #[test]
    fn a_place_that_comes_before_its_park_settles_the_climate_decision() {
        let mut st = relay_with_a_car();
        expect_a_cold_night(&mut st, after_trip(0).unix);
        st.packet(CAR, trip_to(ELSEWHERE, TRIP_END), after_trip(20));
        let mut effects = st.packet(CAR, alert(1, 25, parked(None)), after_trip(25));
        st.observe(CAR, &at_place(), after_trip(30), &mut effects);
        assert!(!reminds_of_the_cold(&effects), "{effects:?}");
    }

    #[test]
    fn a_park_does_not_put_its_own_older_place_over_a_newer_one() {
        let mut st = relay_with_a_car();
        expect_a_cold_night(&mut st, after_trip(0).unix);
        st.observe(CAR, &at_place(), after_trip(20), &mut Vec::new());
        let effects = st.packet(CAR, alert(1, 25, parked(Some(ELSEWHERE))), after_trip(25));
        assert_eq!(place_held(&st), Some(PLACE.lat_e7));
        assert!(reminds_of_the_cold(&effects), "{effects:?}");
    }

    /// A position from further back can be one from before the park.
    #[test]
    fn a_park_uses_its_position_only_while_that_is_new_enough() {
        for (age_s, reminds, wakes) in [
            (60, true, true),
            (61, false, true),
            (180, false, true),
            (181, false, false),
        ] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            let place = GpsFix { age_s, ..PLACE };
            let effects = st.packet(CAR, alert(1, 0, parked(Some(place))), after_trip(0));
            assert_eq!(reminds_of_the_cold(&effects), reminds, "{age_s} s old");
            assert_eq!(wakes_the_app(&effects), wakes, "{age_s} s old");
        }
    }

    #[test]
    fn a_report_without_a_position_keeps_the_last_one() {
        let mut st = relay_with_a_car();
        st.packet(CAR, alert(1, 0, parked(Some(PLACE))), after_trip(0));
        st.packet(CAR, alert(2, 0, parked(None)), after_trip(1));
        assert_eq!(place_held(&st), Some(PLACE.lat_e7), "after a park");
        let snapshot = TelemetrySnapshot::default();
        st.observe(CAR, &snapshot, after_trip(2), &mut Vec::new());
        assert_eq!(place_held(&st), Some(PLACE.lat_e7), "after a snapshot");
    }

    /// The place decides the price of fuel.
    #[test]
    fn a_late_park_that_is_older_or_of_unknown_age_does_not_move_the_car() {
        for age_s in [3600, u32::MAX] {
            let mut st = relay_with_a_car();
            st.packet(CAR, alert(1, 0, parked(Some(PLACE))), after_trip(0));
            let late = alert(2, age_s, parked(Some(ELSEWHERE)));
            st.packet(CAR, late, after_trip(1));
            assert_eq!(place_held(&st), Some(PLACE.lat_e7), "{age_s} s old");
        }
    }

    #[test]
    fn a_late_park_ends_the_reminders_of_the_one_before() {
        for age_s in [601, u32::MAX] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
            st.packet(CAR, live(&[unlocked()]), after_trip(0));
            st.packet(CAR, alert(2, age_s, parked(None)), after_trip(1));
            assert!(st.due(after_trip(301)).is_empty(), "{age_s} s old");
            let mut effects = Vec::new();
            st.observe(CAR, &at_place(), after_trip(2), &mut effects);
            assert!(!reminds_of_the_cold(&effects), "{age_s} s old");
        }
    }

    /// The relay asks what is due only once a second.
    #[test]
    fn a_key_off_of_less_than_a_second_is_not_missed() {
        let key_on = TelemetrySnapshot {
            vehicle_state: VehicleState::DrivingHidden,
            ..unlocked()
        };
        let mut park = alert(1, 0, parked(None));
        if let Packet::AlertPush { snapshot, .. } = &mut park {
            *snapshot = key_on;
        }
        let mut st = relay_with_a_car();
        st.packet(CAR, park, after_trip(0));
        assert!(st.due(after_trip(600)).is_empty(), "the key is on");
        for snapshot in [unlocked(), key_on] {
            st.packet(CAR, result(snapshot), after_trip(600));
        }
        st.packet(CAR, result(unlocked()), after_trip(800));
        assert!(st.due(after_trip(899)).is_empty(), "too early");
        let due = st.due(after_trip(900));
        assert!(
            matches!(&due[..], [(CAR, Effect::Push(push))] if push.kind == "walkAwayUnlocked"),
            "{due:?}"
        );
        assert!(st.due(after_trip(901)).is_empty(), "once");
    }

    /// The app still wants to know where the car stands, once.
    #[test]
    fn a_late_park_leaves_the_wake_up_as_it_is() {
        for own_fix in [None, Some(PLACE)] {
            let mut st = relay_with_a_car();
            st.packet(CAR, alert(1, 0, parked(own_fix)), after_trip(0));
            st.packet(CAR, alert(2, 601, parked(None)), after_trip(1));
            let mut effects = Vec::new();
            st.observe(CAR, &at_place(), after_trip(2), &mut effects);
            assert_eq!(wakes_the_app(&effects), own_fix.is_none(), "{own_fix:?}");
        }
    }

    /// Its end is estimated, so nobody knows which park it led to.
    #[test]
    fn a_trip_without_a_time_does_not_settle_a_park() {
        let mut st = relay_with_a_car();
        expect_a_cold_night(&mut st, after_trip(0).unix);
        st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
        let effects = st.packet(CAR, trip_to(PLACE, 0), after_trip(5));
        assert!(!wakes_the_app(&effects) && !reminds_of_the_cold(&effects));
        let mut effects = Vec::new();
        st.observe(CAR, &at_place(), after_trip(10), &mut effects);
        assert!(wakes_the_app(&effects) && reminds_of_the_cold(&effects));
    }

    #[test]
    fn a_snapshot_settles_the_climate_decision_with_a_fix_of_up_to_three_minutes() {
        for (age_min, is_new) in [(3, true), (4, false)] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
            for (snapshot, reminds) in [(at_place_since(age_min), is_new), (at_place(), !is_new)] {
                let mut effects = Vec::new();
                st.observe(CAR, &snapshot, after_trip(5), &mut effects);
                assert_eq!(reminds_of_the_cold(&effects), reminds, "{age_min} min");
            }

            // The same when the snapshot comes first.
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(0).unix);
            let snapshot = at_place_since(age_min);
            st.observe(CAR, &snapshot, after_trip(300), &mut Vec::new());
            let effects = st.packet(CAR, alert(1, 300, parked(None)), after_trip(300));
            assert_eq!(reminds_of_the_cold(&effects), is_new, "{age_min} min");
        }
    }

    /// The car can use a number again after its storage was erased.
    #[test]
    fn the_event_of_a_trip_has_the_number_it_is_stored_under() {
        let mut st = relay_with_a_car();
        for (end_unix, stored_as) in [(TRIP_END, 1), (TRIP_END + 900, 2)] {
            let effects = st.packet(CAR, trip_to(PLACE, end_unix), after_trip(900));
            let event = effects.iter().find_map(|e| match e {
                Effect::Event(RelayEvent::TripRecorded { trip, .. }) => Some(trip.trip_id),
                _ => None,
            });
            assert_eq!(event, Some(stored_as));
        }
    }

    /// It is too old for a reminder, but the car still stands there.
    #[test]
    fn an_old_position_still_says_where_the_car_is() {
        let mut st = relay_with_a_car();
        let old = GpsFix {
            age_s: 4_000,
            ..ELSEWHERE
        };
        st.packet(CAR, alert(1, 0, parked(Some(old))), after_trip(0));
        assert_eq!(place_held(&st), Some(ELSEWHERE.lat_e7), "from a park");
        st.observe(CAR, &at_place_since(30), after_trip(1), &mut Vec::new());
        assert_eq!(place_held(&st), Some(PLACE.lat_e7), "from a snapshot");
    }

    /// Telemetry normally comes some time after it was taken, and Apple limits the reloads.
    #[test]
    fn a_snapshot_that_took_long_to_arrive_does_not_move_the_end_of_the_run() {
        let running = |remaining_s| TelemetrySnapshot {
            vehicle_state: VehicleState::RemoteRunning { remaining_s },
            ..Default::default()
        };
        let mut st = relay_with_a_car();
        let mut out = Vec::new();
        for (remaining_s, taken_s, arrived_s) in [(900, 0, 0), (840, 60, 180)] {
            let (taken, now) = (after_trip(taken_s).unix, after_trip(arrived_s));
            st.update_phone(CAR, &running(remaining_s), None, taken, now, &mut out);
        }
        assert!(out.is_empty(), "{out:?}");
    }

    /// The place decides the price of a fill-up that is entered by hand.
    #[test]
    fn the_last_trip_says_where_the_car_stood_until_it_parked_elsewhere() {
        const PARKED_AGAIN_S: i64 = 1_000;
        let mut st = relay_with_a_car();
        st.packet(CAR, trip(), after_trip(0));
        // The drive to this park has not arrived.
        let park = alert(1, 0, parked(None));
        st.packet(CAR, park, after_trip(PARKED_AGAIN_S));
        for (time_s, place) in [
            (PARKED_AGAIN_S - 1, Some(PLACE.lat_e7)),
            (PARKED_AGAIN_S, None),
            (PARKED_AGAIN_S + 1, None),
        ] {
            let stood_at = st.place_at(&CAR, after_trip(time_s).unix);
            assert_eq!(stood_at.map(|fix| fix.lat_e7), place, "{time_s} s after it");
        }
    }

    #[test]
    fn every_alert_is_counted_once() {
        let mut st = relay_with_a_car();
        for (alert_seq, age_s) in [(1, 0), (1, 0), (2, 3600)] {
            st.packet(CAR, alert(alert_seq, age_s, parked(None)), after_trip(0));
        }
        assert_eq!(st.cars.get(&CAR).unwrap().live.shadow.alerts_received, 2);
    }

    /// The opening balance is written once, so a price that is missing then is missing for good.
    #[test]
    fn the_first_gauge_reading_is_priced_where_the_car_stands() {
        let mut st = relay_with_a_car();
        let page = parse_nserb(include_str!("../tests/fixtures/nserb-sample.html")).unwrap();
        let now = Now {
            unix: page.effective_unix,
            mono: Instant::now(),
        };
        st.prices.ingest(&page, now.unix);
        let snapshot = TelemetrySnapshot {
            fuel_pct_x2: 90,
            ..at_place()
        };
        st.observe(CAR, &snapshot, now, &mut Vec::new());
        let opening = &st.ledger(&CAR, None).entries[0];
        assert_eq!(opening.average_price_tenths_cent_per_l, Some(1624));
    }

    #[test]
    fn the_wait_for_a_position_counts_from_the_arrival_of_the_park_report() {
        let mut st = relay_with_a_car();
        expect_a_cold_night(&mut st, after_trip(0).unix);
        st.packet(CAR, alert(1, 300, parked(None)), after_trip(300));
        let effects = st.packet(CAR, trip(), after_trip(300 + 180));
        assert!(reminds_of_the_cold(&effects), "{effects:?}");
    }

    /// Each request tells the weather service where the home is.
    #[test]
    fn a_park_asks_for_a_forecast_only_when_the_held_one_is_over_an_hour_old() {
        for (age_s, is_old) in [(3600, false), (3601, true)] {
            let mut st = relay_with_a_car();
            expect_a_cold_night(&mut st, after_trip(-age_s).unix);
            let effects = st.packet(CAR, alert(1, 0, parked(None)), after_trip(0));
            let asks = effects.iter().any(|e| matches!(e, Effect::RefreshWeather));
            assert_eq!(asks, is_old, "{age_s} s old");
        }
    }
}
