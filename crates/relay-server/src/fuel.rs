//! The fuel in the tank of each car and what it is worth, from its trips, fill-ups and runs.

use std::collections::HashMap;

use rstart_proto::IdleOutcome;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::inventory::{self, Confidence, EntryKind, Input, Ledger};
use crate::prices::Prices;
use crate::records::{RefuelView, TripEntry};
use crate::refuels::Refuels;
use crate::runs::{IdleSession, Run, Runs};
use crate::store::{Kind, Store};
use crate::trips::{cost_now, Trips};

#[derive(Serialize, ToSchema)]
pub(crate) struct InventoryResponse {
    /// Size of the fuel tank in litres.
    pub(crate) tank_litres: f64,
    pub(crate) litres_ml: Option<i64>,
    pub(crate) value_millicents: Option<i64>,
    pub(crate) average_price_tenths_cent_per_l: Option<u32>,
    pub(crate) current_price_tenths_cent_per_l: Option<u32>,
    #[schema(value_type = String)]
    pub(crate) confidence: Confidence,
    pub(crate) active: Option<IdleSession>,
}

/// The first gauge reading of a car, and the price of fuel then.
#[derive(Serialize, Deserialize)]
struct Opening {
    device: [u8; 8],
    unix: i64,
    gauge: u8,
    price: Option<u32>,
}

pub(crate) struct Fuel {
    store: Store,
    openings: HashMap<[u8; 8], Opening>,
    tank_ml: u64,
}

impl Fuel {
    pub(crate) fn load(store: Store, tank_ml: u64) -> std::io::Result<Self> {
        let mut openings = HashMap::new();
        for opening in store.load_as::<Opening>(Kind::Opening)? {
            openings.entry(opening.device).or_insert(opening);
        }
        Ok(Self {
            store,
            openings,
            tank_ml,
        })
    }

    /// Starts the ledger of a car at its first gauge reading. Later ones change nothing.
    pub(crate) fn seed(&mut self, device: [u8; 8], gauge: u8, unix: i64, price: Option<u32>) {
        if gauge > 200 || self.openings.contains_key(&device) {
            return;
        }
        let opening = Opening {
            device,
            unix,
            gauge,
            price,
        };
        if self.store.append_logged(Kind::Opening, &opening).is_ok() {
            self.openings.insert(device, opening);
        }
    }

    /// Balance and cost after each event of a car. With `live`, its run in progress, the ledger
    /// ends there.
    pub(crate) fn ledger(
        &self,
        device_id: &[u8; 8],
        trips: &Trips,
        refuels: &Refuels,
        runs: &Runs,
        live: Option<&Run>,
        prices: &Prices,
    ) -> Ledger {
        let trips = trips.of(device_id).iter().map(|t| of_trip(t, prices));
        let refuels = refuels.views(device_id, prices).map(of_refuel);
        let has_unplaced = runs.ended(device_id).any(|r| r.session.timestamp_estimated);
        let runs = runs.ended(device_id).chain(live).filter_map(of_run);
        let opening = self.openings.get(device_id).map(of_opening);
        let mut events: Vec<_> = trips.chain(refuels).chain(runs).chain(opening).collect();
        if let Some(live) = live {
            events.retain(|e| e.unix <= live.session.start_unix);
        }
        let mut ledger = inventory::replay(events, self.tank_ml);
        if has_unplaced {
            ledger.confidence = Confidence::Uncertain;
        }
        ledger
    }
}

fn of_trip(trip: &TripEntry, prices: &Prices) -> Input {
    Input {
        kind: EntryKind::Trip,
        id: trip.trip_id.into(),
        unix: trip.sort_key(),
        end_unix: trip.end_unix.into(),
        volume_ml: trip.known_fuel_ml(),
        total_millicents: None,
        price: cost_now(trip, prices).price_tenths_cent_per_l,
        gauge_x2: trip.fuel_start_pct_x2,
        detected: false,
        takeover: false,
    }
}

fn of_refuel(refuel: RefuelView) -> Input {
    let detected = refuel.entry.raw_litres_ml != 0;
    Input {
        kind: EntryKind::Refuel,
        id: refuel.entry.refuel_id,
        unix: refuel.entry.detected_unix,
        end_unix: refuel.entry.detected_unix,
        volume_ml: (refuel.litres_ml > 0).then_some(refuel.litres_ml),
        total_millicents: refuel.total_millicents,
        price: refuel.entry.cost.price_tenths_cent_per_l,
        gauge_x2: detected.then_some(refuel.entry.pct_before_x2),
        detected,
        takeover: false,
    }
}

/// `None` for a run that has no place in the ledger, because nobody knows when it was.
fn of_run(run: &Run) -> Option<Input> {
    let session = &run.session;
    if session.start_unix == 0 {
        return None;
    }
    Some(Input {
        kind: EntryKind::Idle,
        id: session.session_id,
        unix: session.start_unix,
        end_unix: session.start_unix + i64::from(session.duration_ms.div_ceil(1000)),
        volume_ml: session.fuel_used_ml,
        total_millicents: None,
        price: run.price,
        gauge_x2: run.gauge,
        detected: false,
        takeover: session.outcome == IdleOutcome::Takeover,
    })
}

fn of_opening(opening: &Opening) -> Input {
    Input {
        kind: EntryKind::Opening,
        id: 0,
        unix: opening.unix,
        end_unix: opening.unix,
        volume_ml: None,
        total_millicents: None,
        price: opening.price,
        gauge_x2: Some(opening.gauge),
        detected: false,
        takeover: false,
    }
}

/// What the fuel of an event cost, and its average price per litre, by event id.
pub(crate) type Costs = HashMap<u64, (Option<i64>, Option<u32>)>;

/// The costs of all events of one `kind`.
pub(crate) fn costs(ledger: &Ledger, kind: EntryKind) -> Costs {
    let rows = ledger.entries.iter().filter(|e| e.kind == kind);
    rows.map(|e| {
        let cost = e.delta_millicents.map(i64::abs);
        (e.id, (cost, e.average_price_tenths_cent_per_l))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refuels::ManualRequest;
    use crate::{spawn_relay, RelayConfig, RelayHandle};
    use rstart_proto::{
        AlertEvent, DistanceQuality, FuelMethod, IdleRecord, Packet, TelemetrySnapshot, TripRecord,
    };

    const CAR: [u8; 8] = [1; 8];
    const START: u32 = 1_700_000_000;
    const NOW: u32 = START + 3600;

    /// A remote run of five minutes that begins with 10.22 L in the tank and uses 0.1 L.
    const RUN: IdleRecord = IdleRecord {
        session_id: 1,
        start_unix: START,
        duration_ms: 300_000,
        fuel_used_ml: Some(100),
        coverage_pct: 100,
        fuel_start_pct_x2: Some(40),
        start_fix: None,
        outcome: IdleOutcome::Stopped,
    };

    async fn relay_with_a_car() -> RelayHandle {
        let cfg = RelayConfig::new([11; 32]).with_clock(|| NOW.into());
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [2; 32]).await;
        relay
    }

    /// A purchase of $20.00 entered by hand, ten minutes after `START`.
    fn purchase(actual_litres_ml: Option<u32>) -> ManualRequest {
        ManualRequest {
            detected_unix: i64::from(START) + 600,
            actual_litres_ml,
            actual_total_millicents: Some(2_000_000),
            request_id: "671fb0dd-477d-4459-b0f2-000000000001".into(),
        }
    }

    #[test]
    fn a_ledger_opens_at_the_first_known_gauge_reading() {
        let mut fuel = Fuel::load(Store::memory(), 51_100).unwrap();
        fuel.seed(CAR, rstart_proto::UNKNOWN_FUEL_X2, 1, Some(1700));
        fuel.seed(CAR, 40, 2, Some(1800));
        fuel.seed(CAR, 90, 3, Some(1900));
        let opening = &fuel.openings[&CAR];
        assert_eq!(
            (opening.unix, opening.gauge, opening.price),
            (2, 40, Some(1800))
        );
    }
    #[test]
    fn a_ledger_can_open_with_a_full_tank() {
        let mut fuel = Fuel::load(Store::memory(), 51_100).unwrap();
        fuel.seed(CAR, 200, 1, None);
        assert_eq!(fuel.openings[&CAR].gauge, 200);
    }

    /// The gauge shows the new fuel only once the car drives, but it was in the tank before.
    #[tokio::test]
    async fn a_fill_up_seen_after_a_warm_up_counts_before_it() {
        let relay = relay_with_a_car().await;
        let warm_up = IdleRecord {
            outcome: IdleOutcome::Takeover,
            ..RUN
        };
        let drive = TripRecord {
            trip_id: 2,
            start_unix: START + 300,
            end_unix: START + 900,
            duration_s: 600,
            start_fix: None,
            end_fix: None,
            odo_start_km: 100,
            odo_end_km: 108,
            distance_m: 8_000,
            distance_quality: DistanceQuality::Odometer,
            fuel_used_ml: 650,
            fuel_method: FuelMethod::Maf,
            fuel_start_pct_x2: 80,
            fuel_end_pct_x2: 78,
            max_speed_kmh: 90,
        };
        let fill_up = Packet::AlertPush {
            alert_seq: 3,
            boot_id: 0,
            age_s: NOW - (START + 320),
            alert: AlertEvent::RefuelDetected {
                pct_before_x2: 40,
                pct_after_x2: 80,
                location: None,
            },
            snapshot: TelemetrySnapshot::default(),
        };
        relay.receive(CAR, Packet::IdlePush(warm_up)).await;
        relay.receive(CAR, Packet::TripPush(drive)).await;
        relay.receive(CAR, fill_up).await;

        let history = relay.fuel_history(CAR).await;
        let kinds: Vec<_> = history.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                EntryKind::Opening,
                EntryKind::Refuel,
                EntryKind::Idle,
                EntryKind::Trip
            ]
        );
    }

    #[tokio::test]
    async fn a_purchase_entered_by_hand_does_not_say_how_full_the_tank_was() {
        let relay = relay_with_a_car().await;
        relay.add_refuel(CAR, purchase(Some(10_000))).await.unwrap();
        assert_eq!(relay.fuel_inventory(CAR).await.litres_ml, None);
    }

    #[tokio::test]
    async fn after_a_purchase_of_unknown_litres_the_gauge_tells_the_level() {
        let relay = relay_with_a_car().await;
        relay.receive(CAR, Packet::IdlePush(RUN)).await;
        relay.add_refuel(CAR, purchase(None)).await.unwrap();
        assert_eq!(relay.fuel_inventory(CAR).await.litres_ml, Some(10_120));

        let next = IdleRecord {
            session_id: 2,
            start_unix: START + 1200,
            fuel_start_pct_x2: Some(120),
            ..RUN
        };
        relay.receive(CAR, Packet::IdlePush(next)).await;
        assert_eq!(relay.fuel_inventory(CAR).await.litres_ml, Some(30_560));
    }
}
