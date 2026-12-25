//! Deterministic per-vehicle inventory. Only the underlying events are persisted.
//! An edit or a delayed upload therefore takes effect on every subsequent balance.
use crate::records::raw_refuel_ml;
use serde::Serialize;
use utoipa::ToSchema;

/// What a row of the ledger is about. Of the events of one second, the one named first here counts
/// first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Opening,
    Refuel,
    Idle,
    Trip,
    /// Only in the result: what the gauge or the size of the tank corrects.
    Adjustment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Confidence {
    Unknown,
    /// Nothing but the first gauge reading.
    Initial,
    Estimated,
    Uncertain,
}

#[derive(Clone, Debug)]
pub(crate) struct Input {
    pub kind: EntryKind,
    pub id: u64,
    pub unix: i64,
    pub end_unix: i64,
    pub volume_ml: Option<u32>,
    pub total_millicents: Option<i64>,
    pub price: Option<u32>,
    pub gauge_x2: Option<u8>,
    pub detected: bool,
    pub takeover: bool,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct BalanceEntry {
    #[schema(value_type = String)]
    pub kind: EntryKind,
    pub id: u64,
    pub unix: i64,
    pub delta_ml: Option<i64>,
    pub delta_millicents: Option<i64>,
    pub balance_ml: Option<i64>,
    pub balance_millicents: Option<i64>,
    pub average_price_tenths_cent_per_l: Option<u32>,
}

#[derive(Clone, Debug)]
pub(crate) struct Ledger {
    pub(crate) litres_ml: Option<i64>,
    pub(crate) value_millicents: Option<i64>,
    pub(crate) average_price_tenths_cent_per_l: Option<u32>,
    pub(crate) confidence: Confidence,
    pub(crate) entries: Vec<BalanceEntry>,
}

// Retain six extra decimal places below a millicent, even for short idle sessions.
const SCALE: i128 = 1_000_000;

fn amount(value: i128) -> i64 {
    ((value + value.signum() * (SCALE / 2)) / SCALE) as i64
}

#[derive(Default)]
struct Tank {
    ml: Option<i64>,
    value: Option<i128>,
}

impl Tank {
    fn price(&self) -> Option<u32> {
        let ml = i128::from(self.ml?);
        if ml == 0 {
            return None;
        }
        let divisor = ml * SCALE;
        u32::try_from((self.value? * 10 + divisor / 2) / divisor).ok()
    }

    fn row(
        &self,
        e: &Input,
        kind: EntryKind,
        ml: Option<i64>,
        value: Option<i128>,
    ) -> BalanceEntry {
        BalanceEntry {
            kind,
            id: e.id,
            unix: e.unix,
            delta_ml: ml,
            delta_millicents: value.map(amount),
            balance_ml: self.ml,
            balance_millicents: self.value.map(amount),
            average_price_tenths_cent_per_l: self.price(),
        }
    }

    fn seed(&mut self, ml: i64, price: Option<u32>) {
        self.ml = Some(ml);
        self.value = if ml == 0 {
            Some(0)
        } else {
            price.map(|p| i128::from(ml) * i128::from(p) * SCALE / 10)
        };
    }
}

// The detector compares the parked level with the first 30 s of a key drive.
// Move its purchase ahead of that drive and any preceding warm-up at this stop.
// Manual entries have an explicit purchase time and are never moved.
fn order(events: &mut [Input]) {
    events.sort_by_key(|e| (e.unix, e.id));
    let mut previous_stop = i64::MIN;
    let mut warmup = None;
    let mut drive = None;
    for e in events.iter_mut() {
        match e.kind {
            EntryKind::Idle => {
                warmup = e.takeover.then_some((e.unix, e.end_unix));
                drive = None;
            }
            EntryKind::Trip => {
                drive = Some((
                    e.unix,
                    warmup
                        .take()
                        .filter(|(_, end)| e.unix.abs_diff(*end) <= 15)
                        .map_or(e.unix, |(start, _)| start)
                        .max(previous_stop),
                ));
                previous_stop = e.end_unix;
            }
            EntryKind::Refuel if e.detected => {
                if let Some((start, parked)) =
                    drive.filter(|(start, _)| (0..=60).contains(&(e.unix - start)))
                {
                    e.unix = parked.min(start);
                } else if let Some((start, _)) =
                    warmup.take().filter(|(_, end)| e.unix.abs_diff(*end) <= 75)
                {
                    // The trip may still be in progress and not uploaded yet.
                    e.unix = start;
                }
            }
            _ => {}
        }
    }
    events.sort_by_key(|e| (e.unix, e.kind, e.id));
}

pub(crate) fn replay(mut events: Vec<Input>, tank_ml: u64) -> Ledger {
    let capacity = tank_ml as i64;
    order(&mut events);
    let mut tank = Tank::default();
    let mut entries = Vec::new();
    let mut opened = false;
    let mut uncertain = false;
    let mut last_basis = None;
    let mut gap = false;
    let mut pending_value = None;
    for e in events {
        let reading = e
            .gauge_x2
            .filter(|g| *g <= 200)
            .map(|g| i64::from(raw_refuel_ml(tank_ml, 0, g)));
        // A noisy gauge must never reprice the tank. A new observation can
        // anchor a missing balance after a gap, but cannot recreate lost spend.
        if tank.ml.is_none() || gap {
            if let Some(ml) = reading {
                let opening = !opened;
                opened = true;
                let prior = tank.ml;
                let prior_value = tank.value;
                if let Some(value) = pending_value.take() {
                    tank.ml = Some(ml);
                    tank.value = if ml == 0 { Some(0) } else { Some(value) };
                } else {
                    tank.seed(ml, if opening { e.price } else { last_basis });
                }
                gap = false;
                entries.push(tank.row(
                    &e,
                    if opening {
                        EntryKind::Opening
                    } else {
                        EntryKind::Adjustment
                    },
                    if opening {
                        Some(ml)
                    } else {
                        prior.map(|v| ml - v)
                    },
                    if opening {
                        tank.value
                    } else {
                        tank.value.zip(prior_value).map(|(v, p)| v - p)
                    },
                ));
            }
        }
        if e.kind == EntryKind::Opening {
            continue;
        }
        let volume = e.volume_ml.map(i64::from);
        let price_before = tank.price();
        if e.kind == EntryKind::Refuel {
            let cost = e.total_millicents.map(|v| i128::from(v) * SCALE);
            if volume.is_none() {
                // Keep the last reliable balance. This purchase still belongs in cash spending.
                entries.push(tank.row(&e, EntryKind::Refuel, None, cost));
                uncertain = true;
                gap = true;
                last_basis = None;
                pending_value = pending_value.or(tank.value).zip(cost).map(|(a, b)| a + b);
                tank.value = None;
                continue;
            }
            pending_value = pending_value.zip(cost).map(|(a, b)| a + b);
            if let (Some(before), Some(added), Some(cost)) = (tank.ml, volume, cost) {
                // Most of the tank is known now, so an older doubt no longer matters.
                if added > before && !gap {
                    uncertain = false;
                }
                // Nothing else ever gives a price to fuel that has none, so it takes the
                // price of the next fill-up that has one.
                if tank.value.is_none() {
                    tank.value = (cost * i128::from(before)).checked_div(i128::from(added));
                    uncertain = true;
                }
            }
            let after = tank.ml.zip(volume).map(|(a, b)| a + b);
            tank.ml = after;
            tank.value = tank.value.zip(cost).map(|(a, b)| a + b);
            entries.push(tank.row(&e, EntryKind::Refuel, volume, cost));
            if let Some(excess) = after.filter(|v| *v > capacity).map(|v| v - capacity) {
                // A physically impossible overfill is a quantity discrepancy,
                // never a reduction in the amount paid at the pump.
                let correction = tank
                    .value
                    .map(|v| v * i128::from(excess) / i128::from(capacity + excess));
                tank.ml = Some(capacity);
                tank.value = tank.value.zip(correction).map(|(v, c)| v - c);
                entries.push(tank.row(
                    &e,
                    EntryKind::Adjustment,
                    Some(-excess),
                    correction.map(|v| -v),
                ));
                uncertain = true;
            }
            if tank.ml.is_some() {
                last_basis = tank.price();
            }
        } else {
            // Without a measured volume, intervening consumption cannot be priced.
            pending_value = None;
            if volume.is_none() {
                // Missing airflow does not imply a zero cost or an empty tank.
                last_basis = price_before.or(last_basis);
                uncertain = true;
                gap = true;
                entries.push(tank.row(&e, e.kind, None, None));
                continue;
            }
            let mut cost = None;
            if let Some((before, used)) = tank.ml.zip(volume).filter(|(b, u)| *b > 0 && *u <= *b) {
                cost = tank
                    .value
                    .map(|v| (v * i128::from(used) + i128::from(before) / 2) / i128::from(before));
                tank.ml = Some(before - used);
                tank.value = if before == used {
                    Some(0)
                } else {
                    tank.value.zip(cost).map(|(a, b)| a - b)
                };
            } else {
                uncertain = true;
                tank = Tank::default();
            }
            last_basis = price_before.or(last_basis);
            let mut row = tank.row(&e, e.kind, volume.map(|v| -v), cost.map(|v| -v));
            row.average_price_tenths_cent_per_l = price_before;
            entries.push(row);
        }
    }
    let confidence = if entries.is_empty() {
        Confidence::Unknown
    } else if uncertain || tank.value.is_none() {
        Confidence::Uncertain
    } else if entries.len() == 1 && entries[0].kind == EntryKind::Opening {
        Confidence::Initial
    } else {
        Confidence::Estimated
    };
    Ledger {
        litres_ml: tank.ml,
        value_millicents: tank.value.map(amount),
        average_price_tenths_cent_per_l: tank.price(),
        confidence,
        entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPACITY: i64 = 51_100;

    fn replay(events: Vec<Input>) -> Ledger {
        super::replay(events, CAPACITY as u64)
    }

    fn event(kind: EntryKind, id: u64, unix: i64, ml: u32) -> Input {
        Input {
            kind,
            id,
            unix,
            end_unix: unix + 20,
            volume_ml: Some(ml),
            total_millicents: None,
            price: Some(2100),
            gauge_x2: None,
            detected: false,
            takeover: kind == EntryKind::Idle,
        }
    }
    fn opening() -> Input {
        Input {
            gauge_x2: Some(40),
            price: Some(1500),
            ..event(EntryKind::Opening, 0, 1, 0)
        }
    }
    fn fill() -> Input {
        Input {
            total_millicents: Some(2_000_000),
            price: Some(2000),
            ..event(EntryKind::Refuel, 1, 2, 10000)
        }
    }

    #[test]
    fn the_app_gets_the_names_it_knows() {
        let kinds = [
            EntryKind::Opening,
            EntryKind::Refuel,
            EntryKind::Idle,
            EntryKind::Trip,
            EntryKind::Adjustment,
        ];
        let names = ["opening", "refuel", "idle", "trip", "adjustment"];
        assert_eq!(serde_json::json!(kinds), serde_json::json!(names));
        let confidences = [
            Confidence::Unknown,
            Confidence::Initial,
            Confidence::Estimated,
            Confidence::Uncertain,
        ];
        let names = ["unknown", "initial", "estimated", "uncertain"];
        assert_eq!(serde_json::json!(confidences), serde_json::json!(names));
    }

    #[test]
    fn events_of_one_second_count_in_the_order_of_their_kinds() {
        let kinds = [
            EntryKind::Opening,
            EntryKind::Refuel,
            EntryKind::Idle,
            EntryKind::Trip,
        ];
        let mut events = kinds.map(|kind| Input {
            gauge_x2: Some(40),
            ..event(kind, 1, 1, 100)
        });
        events.reverse();
        let ledger = replay(events.to_vec());
        let order: Vec<_> = ledger.entries.iter().map(|e| e.kind).collect();
        assert_eq!(order, kinds);
    }

    #[test]
    fn more_consumed_than_last_purchase_and_no_repricing() {
        // 10.22 L at $1.50, then $20 at $2.00. Pump price later rises to $2.10.
        let l = replay(vec![
            event(EntryKind::Trip, 1, 4, 14000),
            fill(),
            opening(),
            event(EntryKind::Idle, 4, 3, 200),
        ]);
        assert_eq!(l.litres_ml, Some(6020));
        assert_eq!(l.average_price_tenths_cent_per_l, Some(1747));
        assert_eq!(l.entries[2].delta_millicents, Some(-34946));
        assert_eq!(
            l.value_millicents,
            Some(amount(3_533_000 * SCALE * 6020 / 20220))
        );
        assert!(l.entries[3].delta_millicents.unwrap() < -2_000_000);
    }

    #[test]
    fn changing_or_removing_purchase_replays_later_consumption() {
        let run = event(EntryKind::Idle, 2, 3, 1000);
        let changed = Input {
            total_millicents: Some(1_000_000),
            ..fill()
        };
        let a = replay(vec![opening(), fill(), run.clone()]);
        let b = replay(vec![run.clone(), changed, opening()]);
        let c = replay(vec![opening(), run]);
        assert_ne!(a.entries[2].delta_millicents, b.entries[2].delta_millicents);
        assert_eq!(c.entries[1].delta_millicents, Some(-150000));
        assert_eq!(b.litres_ml, Some(19220));
    }

    #[test]
    fn short_runs_retain_fractional_value_until_empty() {
        let mut events = vec![opening(), fill()];
        for i in 0..2022 {
            events.push(event(EntryKind::Idle, i, i as i64 + 3, 10));
        }
        let l = replay(events);
        assert_eq!(
            (
                l.litres_ml,
                l.value_millicents,
                l.average_price_tenths_cent_per_l
            ),
            (Some(0), Some(0), None)
        );
        assert_eq!(
            l.entries[l.entries.len() - 2].balance_millicents,
            Some(1747)
        );
    }

    #[test]
    fn delayed_fill_precedes_warmup_but_manual_time_is_preserved() {
        let purchase = Input {
            unix: 140,
            detected: true,
            ..fill()
        };
        let mut events = vec![
            event(EntryKind::Idle, 1, 80, 100),
            event(EntryKind::Trip, 2, 110, 500),
            opening(),
            purchase,
        ];
        let l = replay(events.clone());
        assert_eq!(l.entries[1].kind, EntryKind::Refuel);
        assert_eq!(l.entries[1].unix, 80);
        assert_eq!(l.entries[2].delta_millicents, Some(-17473));
        events[3].detected = false;
        let m = replay(events);
        assert_eq!(m.entries[1].delta_millicents, Some(-15000));
    }

    #[test]
    fn a_priced_fill_values_a_tank_with_no_price() {
        let no_price = |e| Input {
            price: None,
            total_millicents: None,
            ..e
        };
        let drive = event(EntryKind::Trip, 2, 5, 100);
        // The opening gauge reading, or an earlier fill-up, came when no price was known.
        for before in [
            vec![no_price(opening())],
            vec![opening(), no_price(event(EntryKind::Refuel, 9, 1, 5000))],
        ] {
            let unpriced = replay([before.clone(), vec![drive.clone()]].concat());
            assert_eq!(unpriced.entries.last().unwrap().delta_millicents, None);

            let l = replay([before, vec![fill(), drive.clone()]].concat());
            assert_eq!(l.average_price_tenths_cent_per_l, Some(2000));
            assert_eq!(l.entries.last().unwrap().delta_millicents, Some(-20_000));
            let paid = l
                .entries
                .iter()
                .find(|e| e.kind == EntryKind::Refuel && e.id == 1);
            assert_eq!(paid.unwrap().delta_millicents, Some(2_000_000));
            assert_eq!(l.confidence, Confidence::Uncertain);
        }
    }

    #[test]
    fn the_first_reading_keeps_its_price_after_an_older_fill_up() {
        let first = Input {
            unix: 10,
            ..opening()
        };
        let l = replay(vec![fill(), first, event(EntryKind::Trip, 9, 20, 1000)]);
        assert_eq!(l.entries[2].delta_millicents, Some(-150_000));
        assert_eq!(l.entries[1].kind, EntryKind::Opening);
        assert_eq!(l.entries[1].delta_ml, Some(10_220));
    }

    #[test]
    fn a_fill_up_after_an_overdraw_keeps_the_last_known_price() {
        let overdraw = event(EntryKind::Trip, 1, 2, 12_000);
        let later_fill = Input { unix: 3, ..fill() };
        let reading = Input {
            gauge_x2: Some(80),
            ..event(EntryKind::Trip, 2, 4, 100)
        };
        let l = replay(vec![opening(), overdraw, later_fill, reading]);
        assert_eq!(l.entries[3].kind, EntryKind::Adjustment);
        assert_eq!(l.entries[3].balance_millicents, Some(3_066_000));
    }

    #[test]
    fn unknowns_never_become_free_driving() {
        let unknown = Input {
            volume_ml: None,
            ..event(EntryKind::Idle, 3, 5, 0)
        };
        let l = replay(vec![opening(), unknown, event(EntryKind::Trip, 4, 10, 500)]);
        assert_eq!(l.litres_ml, Some(9720));
        assert_eq!(l.entries[1].delta_millicents, None);
        assert_eq!(l.entries[2].delta_millicents, Some(-75000));
        assert_eq!(l.confidence, Confidence::Uncertain);
    }

    #[test]
    fn doubt_ends_when_a_known_fill_up_outweighs_the_old_fuel() {
        let confidence = |events: &[Input]| replay(events.to_vec()).confidence;
        let fill_of = |id, unix, ml| Input {
            id,
            unix,
            volume_ml: Some(ml),
            ..fill()
        };
        let unmeasured = Input {
            volume_ml: None,
            ..event(EntryKind::Trip, 1, 2, 0)
        };
        let reading = Input {
            gauge_x2: Some(40),
            ..event(EntryKind::Trip, 2, 5, 220)
        };
        let overfilled = Input {
            gauge_x2: Some(190),
            ..opening()
        };

        // Not before a gauge reading has set the litres again.
        let no_reading = [opening(), unmeasured.clone(), fill_of(1, 3, 20_000)];
        assert_eq!(confidence(&no_reading), Confidence::Uncertain);
        // 10 L are left after the reading.
        let mut events = vec![opening(), unmeasured, reading, fill_of(1, 6, 9_000)];
        assert_eq!(confidence(&events), Confidence::Uncertain);
        events[3].volume_ml = Some(11_000);
        assert_eq!(confidence(&events), Confidence::Estimated);
        events[3].total_millicents = None;
        assert_eq!(confidence(&events), Confidence::Uncertain);

        let mut events = vec![overfilled, fill(), event(EntryKind::Trip, 3, 4, 41_100)];
        assert_eq!(confidence(&events), Confidence::Uncertain);
        events.push(fill_of(2, 5, 30_000));
        assert_eq!(confidence(&events), Confidence::Estimated);
    }

    #[test]
    fn noisy_readings_do_not_replace_balance_and_overdraw_is_unknown() {
        let drive = Input {
            gauge_x2: Some(44),
            ..event(EntryKind::Trip, 1, 2, 100)
        };
        let l = replay(vec![opening(), drive.clone()]);
        assert_eq!(l.litres_ml, Some(10120));
        let l = replay(vec![opening(), drive, event(EntryKind::Trip, 2, 5, 12000)]);
        assert_eq!(l.litres_ml, None);
        assert_eq!(l.entries.last().unwrap().delta_millicents, None);
    }

    #[test]
    fn capacity_correction_does_not_reduce_cash_spent() {
        let l = replay(vec![
            Input {
                gauge_x2: Some(190),
                ..opening()
            },
            fill(),
        ]);
        assert_eq!(l.litres_ml, Some(CAPACITY));
        assert_eq!(l.entries[1].delta_millicents, Some(2_000_000));
        assert_eq!(l.entries[2].kind, EntryKind::Adjustment);
        assert_eq!(
            l.entries[1].average_price_tenths_cent_per_l,
            l.entries[2].average_price_tenths_cent_per_l
        );
    }

    #[test]
    fn unrelated_remote_start_keeps_its_original_price() {
        for (handoff, at) in [(false, 105), (true, 5000)] {
            let run = Input {
                takeover: handoff,
                ..event(EntryKind::Idle, 1, 80, 100)
            };
            let purchase = Input {
                unix: at + 30,
                detected: true,
                ..fill()
            };
            let l = replay(vec![
                opening(),
                run,
                purchase,
                event(EntryKind::Trip, 2, at, 1000),
            ]);
            assert_eq!(l.entries[1].delta_millicents, Some(-15000));
        }
    }

    #[test]
    fn unresolved_volume_preserves_known_quantity_and_cash() {
        let purchase = Input {
            volume_ml: None,
            price: None,
            ..fill()
        };
        let resolved = replay(vec![
            opening(),
            purchase.clone(),
            Input {
                gauge_x2: Some(80),
                ..event(EntryKind::Trip, 3, 4, 100)
            },
        ]);
        assert_eq!(resolved.entries[2].balance_millicents, Some(3_533_000));
        let l = replay(vec![opening(), purchase]);
        assert_eq!(l.litres_ml, Some(10220));
        assert_eq!(l.entries[1].delta_millicents, Some(2000000));
        assert!(l.average_price_tenths_cent_per_l.is_none());
        assert_eq!(l.confidence, Confidence::Uncertain);
    }
}
