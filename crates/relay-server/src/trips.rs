//! The trips of each car.

use std::collections::HashMap;

use rstart_proto::{FuelMethod, TripRecord};

use crate::clock::Now;
use crate::config::{decode_hex_array, encode_hex};
use crate::prices::{Prices, Pricing};
use crate::records::{trip_times, CostInfo, Fix, TripEntry};
use crate::store::{Kind, Saved, Store};

pub(crate) struct Trips {
    store: Store,
    /// In the order they arrived. No two trips of a car have the same number.
    cars: HashMap<[u8; 8], Vec<Saved<TripEntry>>>,
}

impl Trips {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let mut cars: HashMap<_, Vec<Saved<TripEntry>>> = HashMap::new();
        for trip in store.load_saved::<TripEntry>(Kind::Trips)? {
            if let Ok(device_id) = decode_hex_array::<8>(&trip.device_id) {
                let trips = cars.entry(device_id).or_default();
                if !trips.iter().any(|t| t.trip_id == trip.trip_id) {
                    trips.push(trip);
                }
            }
        }
        Ok(Self { store, cars })
    }

    /// The trips of a car, in the order they arrived.
    pub(crate) fn of(&self, device_id: &[u8; 8]) -> &[Saved<TripEntry>] {
        self.cars.get(device_id).map_or(&[], Vec::as_slice)
    }

    /// The trips of a car that started from `from` to `to` (Unix seconds), oldest first.
    pub(crate) fn between(
        &self,
        device_id: &[u8; 8],
        from: Option<i64>,
        to: Option<i64>,
    ) -> Vec<&TripEntry> {
        let (from, to) = (from.unwrap_or(i64::MIN), to.unwrap_or(i64::MAX));
        let trips = self.of(device_id).iter().map(|t| &**t);
        let mut trips: Vec<_> = trips
            .filter(|t| (from..=to).contains(&t.sort_key()))
            .collect();
        trips.sort_by_key(|t| (t.sort_key(), t.trip_id));
        trips
    }

    /// Stores and costs a trip once, however often it is sent. Returns the stored trip, and `true`
    /// when it is new.
    pub(crate) fn record(
        &mut self,
        device_id: [u8; 8],
        sent: &TripRecord,
        now: Now,
        pricing: Pricing,
    ) -> std::io::Result<(&Saved<TripEntry>, bool)> {
        let trips = self.cars.entry(device_id).or_default();
        let (trip_id, held) = number_of(sent, trips);
        if let Some(held) = held {
            return Ok((&trips[held], false));
        }
        let trip = TripRecord { trip_id, ..*sent };
        let (started, _) = trip_times(&trip, now.unix);
        let start_fix: Option<Fix> = trip.start_fix.map(Into::into);
        let volume_ml = match trip.fuel_method {
            FuelMethod::Unknown => 0,
            _ => trip.fuel_used_ml,
        };
        let cost = pricing.cost(start_fix.as_ref(), started.into(), volume_ml.into());
        let entry = TripEntry::from_record(encode_hex(&device_id), &trip, now.unix, cost);
        trips.push(self.store.save(Kind::Trips, entry)?);
        Ok((&trips[trips.len() - 1], true))
    }
}

/// What a stored trip costs at the prices known now.
pub(crate) fn cost_now(trip: &TripEntry, prices: &Prices) -> CostInfo {
    let volume_ml = trip.known_fuel_ml().unwrap_or(0).into();
    prices.again(&trip.cost, trip.sort_key(), volume_ml)
}

/// The number that `trip` gets, and the index of its stored copy if there is one. The car starts at
/// a random number after its storage is erased, so a used number can come with a new trip. That
/// trip takes the next free number: the app and the fuel ledger need one trip per number.
fn number_of(trip: &TripRecord, trips: &[Saved<TripEntry>]) -> (u32, Option<usize>) {
    let mut number = trip.trip_id;
    loop {
        let held = trips.iter().position(|t| t.trip_id == number);
        if held.is_none_or(|i| trips[i].is_repeat(trip)) {
            return (number, held);
        }
        number = number.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::Answer;
    use crate::settings::Settings;
    use crate::zones::ZoneMap;
    use rstart_proto::{DistanceQuality, Packet};

    const CAR: [u8; 8] = [7; 8];

    fn trip(trip_id: u32, start_unix: u32, fuel_used_ml: u32) -> TripRecord {
        TripRecord {
            trip_id,
            start_unix,
            end_unix: start_unix + 600,
            duration_s: 600,
            start_fix: None,
            end_fix: None,
            odo_start_km: 100,
            odo_end_km: 108,
            distance_m: 8_000,
            distance_quality: DistanceQuality::Legacy,
            fuel_used_ml,
            fuel_method: FuelMethod::Maf,
            fuel_start_pct_x2: 150,
            fuel_end_pct_x2: 140,
            max_speed_kmh: 90,
        }
    }

    #[test]
    fn fuel_that_could_not_be_measured_costs_nothing() {
        let prices = Prices::load(Store::memory(), ZoneMap::embedded()).unwrap();
        let settings = Settings {
            manual_price_tenths_cent: Some(1500),
            ..Default::default()
        };
        let now = Now {
            unix: 1_700_001_000,
            mono: tokio::time::Instant::now(),
        };
        let mut trips = Trips::load(Store::memory()).unwrap();
        let measured = trip(1, 1_700_000_000, 500);
        let unknown = TripRecord {
            trip_id: 2,
            fuel_method: FuelMethod::Unknown,
            ..measured
        };
        for (sent, cost) in [(measured, Some(75_000)), (unknown, None)] {
            let pricing = prices.for_car(&settings);
            let (stored, _) = trips.record(CAR, &sent, now, pricing).unwrap();
            assert_eq!(cost_now(stored, &prices).cost_millicents, cost);
        }
    }

    /// The car starts its trips at a random number after its storage is erased.
    #[test]
    fn a_new_trip_under_a_used_number_is_stored_and_a_repeat_is_not() {
        let dir = std::env::temp_dir().join(format!("relay-trips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let prices = Prices::load(Store::memory(), ZoneMap::embedded()).unwrap();
        let day = 1_700_000_000;
        let now = Now {
            unix: i64::from(day) + 86_400,
            mono: tokio::time::Instant::now(),
        };

        let first = trip(0, day, 500);
        let second = trip(1, day + 3600, 600);
        let mut after_erase = trip(0, day + 7200, 700);
        after_erase.distance_quality = DistanceQuality::Estimated;
        // The car leaves the quality out when it has not heard that the relay knows it.
        let mut without_quality = after_erase;
        without_quality.distance_quality = DistanceQuality::Legacy;
        let mut no_clock = trip(1, 0, 800);
        no_clock.end_unix = 0;

        let mut trips = Trips::load(store.clone()).unwrap();
        let record = |trips: &mut Trips, sent: TripRecord| {
            let pricing = prices.for_car(&Settings::default());
            let (stored, is_new) = trips.record(CAR, &sent, now, pricing).unwrap();
            // Whatever number it is stored under, the car waits for its own.
            let trip_id = sent.trip_id;
            assert_eq!(
                Answer::trip(&sent, stored).packet(),
                &Packet::TripAck { trip_id }
            );
            (stored.trip_id, is_new)
        };
        for (sent, number, is_new) in [
            (first, 0, true),
            (second, 1, true),
            (first, 0, false),
            (after_erase, 2, true),
            (without_quality, 2, false),
            (no_clock, 3, true),
            (no_clock, 3, false),
        ] {
            assert_eq!(record(&mut trips, sent), (number, is_new));
        }

        let mut restarted = Trips::load(store).unwrap();
        for (number, sent) in (0..).zip([first, second, after_erase, no_clock]) {
            assert_eq!(record(&mut restarted, sent), (number, false));
        }
        for trips in [trips, restarted] {
            let stored = trips.of(&CAR).iter().map(|t| (t.trip_id, t.fuel_used_ml));
            let stored: Vec<_> = stored.collect();
            assert_eq!(stored, [(0, 500), (1, 600), (2, 700), (3, 800)]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
