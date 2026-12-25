//! The fill-ups of each car: seen by the fuel gauge, entered by hand, corrected and removed.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::clock::Now;
use crate::config::{decode_hex_array, encode_hex};
use crate::edit_error::EditError;
use crate::prices::{Prices, Pricing};
use crate::records::{
    apply_factor, calibration_factor, derived_ml, raw_refuel_ml, Fix, RefuelEdit, RefuelEntry,
    RefuelView,
};
use crate::store::{Kind, Store};

/// Within this time the same rise of the gauge is the same fill-up, and a purchase entered by hand
/// can be a detected one.
const SAME_FILL_UP_SECS: u64 = 600;

const LITRES_ML: RangeInclusive<u32> = 1..=300_000;
const TOTAL_MILLICENTS: RangeInclusive<i64> = 1..=100_000_000;

/// A rise of the fuel gauge that the car reports.
pub(crate) struct FillUp {
    pub(crate) alert_seq: u32,
    /// Unix seconds.
    pub(crate) at: i64,
    pub(crate) pct_before_x2: u8,
    pub(crate) pct_after_x2: u8,
    /// `None` when the car does not know it. The last fix that the relay holds is then from an
    /// earlier park.
    pub(crate) place: Option<Fix>,
}

#[derive(Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub(crate) struct ManualRequest {
    pub(crate) detected_unix: i64,
    pub(crate) actual_litres_ml: Option<u32>,
    pub(crate) actual_total_millicents: Option<i64>,
    pub(crate) request_id: String,
}

impl ManualRequest {
    fn is_valid(&self, now: Now) -> bool {
        let is_uuid = self.request_id.len() == 36
            && self.request_id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            });
        is_uuid
            && (1..=now.unix + 300).contains(&self.detected_unix)
            && (self.actual_litres_ml.is_some() || self.actual_total_millicents.is_some())
            && self
                .actual_litres_ml
                .is_none_or(|ml| LITRES_ML.contains(&ml))
            && self
                .actual_total_millicents
                .is_none_or(|total| TOTAL_MILLICENTS.contains(&total))
    }
}

/// Checks a correction: `None` keeps a value, `Some(None)` clears it.
pub(crate) fn check_edit(
    actual_litres_ml: Option<Option<u32>>,
    actual_total_millicents: Option<Option<i64>>,
) -> Result<(), String> {
    if actual_litres_ml.is_none() && actual_total_millicents.is_none() {
        return Err("provide actual_litres_ml and/or actual_total_millicents".into());
    }
    if actual_litres_ml
        .flatten()
        .is_some_and(|ml| !LITRES_ML.contains(&ml))
    {
        return Err("actual_litres_ml must be 1..=300000".into());
    }
    if actual_total_millicents
        .flatten()
        .is_some_and(|total| !TOTAL_MILLICENTS.contains(&total))
    {
        return Err("actual_total_millicents must be 1..=100000000 (up to $1000.00)".into());
    }
    Ok(())
}

/// A row of `refuels.jsonl`.
#[derive(Serialize, Deserialize)]
struct Detection {
    #[serde(flatten)]
    entry: RefuelEntry,
    alert_seq: Option<u32>,
}

/// A row of `manual_refuels.jsonl`. `entry` is the detected fill-up if there was one.
#[derive(Serialize, Deserialize)]
struct Manual {
    device: [u8; 8],
    request: ManualRequest,
    entry: RefuelEntry,
    edit: RefuelEdit,
}

pub(crate) struct Refuels {
    store: Store,
    cars: HashMap<[u8; 8], Vec<RefuelEntry>>,
    /// The latest correction of each fill-up.
    edits: HashMap<[u8; 8], HashMap<u64, RefuelEdit>>,
    /// Each purchase entered by hand, and the number of its fill-up. By car and request id, because
    /// the app can send a request again.
    requests: HashMap<([u8; 8], String), (ManualRequest, u64)>,
    removed: HashSet<([u8; 8], u64)>,
    /// Alerts whose fill-up is stored: car, alert number, and the gauge before and after, because
    /// the car can use a number again.
    alerts: HashSet<([u8; 8], u32, u8, u8)>,
    next_id: u64,
    tank_ml: u64,
    gauge_full_ml: u64,
}

impl Refuels {
    pub(crate) fn load(store: Store, tank_ml: u64, gauge_full_ml: u64) -> std::io::Result<Self> {
        let mut refuels = Self {
            store: store.clone(),
            cars: HashMap::new(),
            edits: HashMap::new(),
            requests: HashMap::new(),
            removed: HashSet::new(),
            alerts: HashSet::new(),
            next_id: 1,
            tank_ml,
            gauge_full_ml,
        };
        // The order matters. A detected fill-up counts instead of the copy kept with a purchase
        // entered by hand, and a later correction instead of the values entered then.
        for Detection { entry, alert_seq } in store.load_as(Kind::Refuels)? {
            let Ok(device_id) = decode_hex_array::<8>(&entry.device_id) else {
                continue;
            };
            if let Some(seq) = alert_seq {
                let (before, after) = (entry.pct_before_x2, entry.pct_after_x2);
                refuels.alerts.insert((device_id, seq, before, after));
            }
            if refuels.find(&device_id, entry.refuel_id).is_none() {
                refuels.hold(device_id, entry);
            }
        }
        for manual in store.load_as(Kind::Manual)? {
            refuels.hold_manual(manual);
        }
        for (device_id, id) in store.load_as(Kind::RemovedRefuels)? {
            refuels.drop_removed(device_id, id);
        }
        for edit in store.load_as::<RefuelEdit>(Kind::RefuelEdits)? {
            if let Ok(device_id) = decode_hex_array::<8>(&edit.device_id) {
                refuels.hold_edit(device_id, edit);
            }
        }
        Ok(refuels)
    }

    /// The fill-ups of a car with their corrections, at the prices known now, oldest first.
    pub(crate) fn views<'a>(
        &'a self,
        device_id: &'a [u8; 8],
        prices: &'a Prices,
    ) -> impl Iterator<Item = RefuelView> + 'a {
        self.of(device_id)
            .iter()
            .map(|entry| self.view(device_id, entry, prices))
    }

    /// How much more fuel a rise of the gauge is than the tank's nominal volume says, and from how
    /// many corrected fill-ups that is known.
    pub(crate) fn calibration(&self, device_id: &[u8; 8]) -> (f64, usize) {
        if let Some(edits) = self.edits.get(device_id) {
            let sample = calibration_factor(self.of(device_id), edits);
            if sample.1 > 0 {
                return sample;
            }
        }
        // The gauge's full range need not be the tank's nominal size. Keep nominal raw volumes
        // for compatibility with existing receipt calibration ratios.
        (self.gauge_full_ml as f64 / self.tank_ml as f64, 0)
    }

    /// Stores a fill-up that the car reports, once. Returns it when it is news: not a copy, and not
    /// a purchase that was already entered by hand.
    pub(crate) fn detect(
        &mut self,
        device_id: [u8; 8],
        sent: &FillUp,
        pricing: Pricing,
    ) -> std::io::Result<Option<RefuelEntry>> {
        let (before, after) = (sent.pct_before_x2, sent.pct_after_x2);
        let alert = (device_id, sent.alert_seq, before, after);
        let is_copy = |held: &RefuelEntry| {
            (held.pct_before_x2, held.pct_after_x2) == (before, after)
                && held.detected_unix.abs_diff(sent.at) < SAME_FILL_UP_SECS
        };
        if self.alerts.contains(&alert) || self.of(&device_id).iter().any(is_copy) {
            return Ok(None);
        }
        let raw_litres_ml = raw_refuel_ml(self.tank_ml, before, after);
        let est_litres_ml = apply_factor(raw_litres_ml, self.calibration(&device_id).0);
        let entered = self.entered_by_hand(&device_id, sent.at, est_litres_ml, pricing.prices);
        let entry = RefuelEntry {
            device_id: encode_hex(&device_id),
            refuel_id: entered.unwrap_or(self.next_id),
            detected_unix: sent.at,
            pct_before_x2: before,
            pct_after_x2: after,
            location: sent.place,
            raw_litres_ml,
            est_litres_ml,
            cost: pricing.cost(sent.place.as_ref(), sent.at, est_litres_ml.into()),
        };
        let row = Detection {
            entry: entry.clone(),
            alert_seq: Some(sent.alert_seq),
        };
        self.store.save(Kind::Refuels, row)?;
        self.alerts.insert(alert);
        self.hold(device_id, entry.clone());
        Ok(entered.is_none().then_some(entry))
    }

    /// Stores a purchase entered by hand, once per request. `place` is where the car stood.
    pub(crate) fn add_manual(
        &mut self,
        device_id: [u8; 8],
        mut request: ManualRequest,
        place: Option<Fix>,
        now: Now,
        pricing: Pricing,
    ) -> Result<RefuelView, EditError> {
        request.request_id.make_ascii_lowercase();
        if !request.is_valid(now) {
            return Err(invalid(
                "Invalid request UUID, purchase time or fill-up amount",
            ));
        }
        if let Some(entry) = self.entry_of_repeat(&device_id, &request)? {
            return Ok(self.view(&device_id, entry, pricing.prices));
        }
        let entry = self.entry_of_new(&device_id, &request, place, &pricing)?;
        let edit = RefuelEdit {
            device_id: entry.device_id.clone(),
            refuel_id: entry.refuel_id,
            actual_litres_ml: request.actual_litres_ml,
            actual_total_millicents: request.actual_total_millicents,
            edited_unix: now.unix,
        };
        let manual = Manual {
            device: device_id,
            request,
            entry: entry.clone(),
            edit,
        };
        self.store.append_logged(Kind::Manual, &manual)?;
        self.hold_manual(manual);
        Ok(self.view(&device_id, &entry, pricing.prices))
    }

    /// The fill-up that `request` led to when it came before.
    fn entry_of_repeat(
        &self,
        device_id: &[u8; 8],
        request: &ManualRequest,
    ) -> Result<Option<&RefuelEntry>, EditError> {
        let key = (*device_id, request.request_id.clone());
        let Some((known, id)) = self.requests.get(&key) else {
            return Ok(None);
        };
        if known != request {
            return Err(invalid("Request ID already used"));
        }
        let entry = self
            .find(device_id, *id)
            .ok_or_else(|| invalid("Purchase previously removed"))?;
        Ok(Some(entry))
    }

    /// The detected fill-up that a new `request` is about, else a new one.
    fn entry_of_new(
        &self,
        device_id: &[u8; 8],
        request: &ManualRequest,
        place: Option<Fix>,
        pricing: &Pricing,
    ) -> Result<RefuelEntry, EditError> {
        let at = request.detected_unix;
        let price = pricing.cost(place.as_ref(), at, 0).price_tenths_cent_per_l;
        let litres_ml = request
            .actual_litres_ml
            .or_else(|| derived_ml(request.actual_total_millicents?, price?))
            .unwrap_or(0);
        let detected = self.detected(device_id, at, litres_ml);
        if detected.is_some_and(|r| self.edit_of(device_id, r.refuel_id).is_some()) {
            return Err(invalid("Matching fill-up already edited. Update it by ID."));
        }
        Ok(detected.cloned().unwrap_or_else(|| RefuelEntry {
            device_id: encode_hex(device_id),
            refuel_id: self.next_id,
            detected_unix: at,
            pct_before_x2: 0,
            pct_after_x2: 0,
            location: place,
            raw_litres_ml: 0,
            est_litres_ml: litres_ml,
            cost: pricing.cost(place.as_ref(), at, litres_ml.into()),
        }))
    }

    /// Stores a correction that [`check_edit`] has passed.
    pub(crate) fn edit(
        &mut self,
        device_id: [u8; 8],
        refuel_id: u64,
        actual_litres_ml: Option<Option<u32>>,
        actual_total_millicents: Option<Option<i64>>,
        now: Now,
        prices: &Prices,
    ) -> Result<RefuelView, EditError> {
        let entry = self
            .find(&device_id, refuel_id)
            .cloned()
            .ok_or(EditError::UnknownRefuel)?;
        let held = self.edit_of(&device_id, refuel_id);
        let edit = RefuelEdit {
            device_id: encode_hex(&device_id),
            refuel_id,
            actual_litres_ml: actual_litres_ml.unwrap_or(held.and_then(|e| e.actual_litres_ml)),
            actual_total_millicents: actual_total_millicents
                .unwrap_or(held.and_then(|e| e.actual_total_millicents)),
            edited_unix: now.unix,
        };
        self.store.append_logged(Kind::RefuelEdits, &edit)?;
        self.hold_edit(device_id, edit);
        Ok(self.view(&device_id, &entry, prices))
    }

    /// Removes a fill-up for good. The app may ask again.
    pub(crate) fn remove(&mut self, device_id: [u8; 8], refuel_id: u64) -> Result<(), EditError> {
        if self.removed.contains(&(device_id, refuel_id)) {
            return Ok(());
        }
        if self.find(&device_id, refuel_id).is_none() {
            return Err(EditError::UnknownRefuel);
        }
        self.store
            .append_logged(Kind::RemovedRefuels, &(device_id, refuel_id))?;
        self.drop_removed(device_id, refuel_id);
        Ok(())
    }

    fn of(&self, device_id: &[u8; 8]) -> &[RefuelEntry] {
        self.cars.get(device_id).map_or(&[], Vec::as_slice)
    }

    fn find(&self, device_id: &[u8; 8], refuel_id: u64) -> Option<&RefuelEntry> {
        self.of(device_id).iter().find(|r| r.refuel_id == refuel_id)
    }

    fn edit_of(&self, device_id: &[u8; 8], refuel_id: u64) -> Option<&RefuelEdit> {
        self.edits.get(device_id)?.get(&refuel_id)
    }

    fn view(&self, device_id: &[u8; 8], entry: &RefuelEntry, prices: &Prices) -> RefuelView {
        let volume_ml = entry.est_litres_ml.into();
        let entry = RefuelEntry {
            cost: prices.again(&entry.cost, entry.detected_unix, volume_ml),
            ..entry.clone()
        };
        let edit = self.edit_of(device_id, entry.refuel_id);
        RefuelView::new(entry, edit)
    }

    /// The number of the purchase entered by hand that a fill-up detected at `at` is.
    fn entered_by_hand(
        &self,
        device_id: &[u8; 8],
        at: i64,
        litres_ml: u32,
        prices: &Prices,
    ) -> Option<u64> {
        let entered = self.views(device_id, prices);
        let entered = entered.filter(|v| v.entry.raw_litres_ml == 0);
        closest(
            at,
            litres_ml,
            entered.map(|v| (v.entry.refuel_id, v.entry.detected_unix, v.litres_ml)),
        )
    }

    /// The detected fill-up that a purchase entered by hand is. One that has a purchase is taken, and
    /// every fill-up entered by hand has one.
    fn detected(&self, device_id: &[u8; 8], at: i64, litres_ml: u32) -> Option<&RefuelEntry> {
        let is_free = |r: &&RefuelEntry| {
            let mut requests = self.requests.iter();
            !requests.any(|((car, _), (_, id))| car == device_id && *id == r.refuel_id)
        };
        let free = self.of(device_id).iter().filter(is_free);
        let id = closest(
            at,
            litres_ml,
            free.map(|r| (r.refuel_id, r.detected_unix, r.est_litres_ml)),
        )?;
        self.find(device_id, id)
    }

    /// Takes in a stored fill-up, in place of what was entered by hand under the same number.
    fn hold(&mut self, device_id: [u8; 8], entry: RefuelEntry) {
        self.next_id = self.next_id.max(entry.refuel_id + 1);
        let held = self.cars.entry(device_id).or_default();
        held.retain(|r| r.refuel_id != entry.refuel_id);
        held.push(entry);
        held.sort_by_key(|r| r.detected_unix);
    }

    fn hold_manual(&mut self, manual: Manual) {
        let (device_id, id) = (manual.device, manual.entry.refuel_id);
        if self.find(&device_id, id).is_none() {
            self.hold(device_id, manual.entry);
        }
        self.hold_edit(device_id, manual.edit);
        let key = (device_id, manual.request.request_id.clone());
        self.requests.insert(key, (manual.request, id));
    }

    fn hold_edit(&mut self, device_id: [u8; 8], edit: RefuelEdit) {
        let edits = self.edits.entry(device_id).or_default();
        edits.insert(edit.refuel_id, edit);
    }

    fn drop_removed(&mut self, device_id: [u8; 8], refuel_id: u64) {
        self.removed.insert((device_id, refuel_id));
        if let Some(held) = self.cars.get_mut(&device_id) {
            held.retain(|r| r.refuel_id != refuel_id);
        }
    }
}

/// Of `fill_ups` (number, time and volume), the one nearest to `at` and then to `litres_ml`, if any
/// is near enough to be the same purchase.
fn closest(
    at: i64,
    litres_ml: u32,
    fill_ups: impl Iterator<Item = (u64, i64, u32)>,
) -> Option<u64> {
    fill_ups
        .filter_map(|(id, held_at, held_ml)| {
            let (secs, ml) = (at.abs_diff(held_at), litres_ml.abs_diff(held_ml));
            let is_same = secs <= SAME_FILL_UP_SECS
                && litres_ml > 0
                && held_ml > 0
                && ml <= 1500.max(litres_ml.min(held_ml) / 5);
            is_same.then_some((secs, ml, id))
        })
        .min()
        .map(|(_, _, id)| id)
}

fn invalid(reason: &str) -> EditError {
    EditError::Invalid(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::zones::ZoneMap;
    use std::path::{Path, PathBuf};

    const CAR: [u8; 8] = [1; 8];
    const TIME: i64 = 1_700_000_000;

    fn data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("relay-refuels-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn request(id: u8, actual_litres_ml: Option<u32>) -> ManualRequest {
        ManualRequest {
            detected_unix: TIME,
            actual_litres_ml,
            actual_total_millicents: Some(2_000_000),
            request_id: format!("671fb0dd-477d-4459-b0f2-{id:012}"),
        }
    }

    /// The fill-ups of one car that pays the same price everywhere.
    struct Purchases {
        refuels: Refuels,
        prices: Prices,
        settings: Settings,
    }

    impl Purchases {
        fn open(dir: &Path, price: Option<u32>) -> Self {
            Self {
                refuels: Refuels::load(Store::open(dir).unwrap(), 51_100, 53_300).unwrap(),
                prices: Prices::load(Store::memory(), ZoneMap::embedded()).unwrap(),
                settings: Settings {
                    manual_price_tenths_cent: price,
                    ..Default::default()
                },
            }
        }

        fn detect(&mut self, before: u8, after: u8, at: i64) -> Option<RefuelEntry> {
            let sent = FillUp {
                alert_seq: at as u32,
                at,
                pct_before_x2: before,
                pct_after_x2: after,
                place: None,
            };
            let pricing = self.prices.for_car(&self.settings);
            self.refuels.detect(CAR, &sent, pricing).unwrap()
        }

        fn enter(&mut self, request: ManualRequest) -> Result<RefuelView, EditError> {
            let now = Now {
                unix: TIME,
                mono: tokio::time::Instant::now(),
            };
            let pricing = self.prices.for_car(&self.settings);
            self.refuels.add_manual(CAR, request, None, now, pricing)
        }

        fn count(&self) -> usize {
            self.refuels.views(&CAR, &self.prices).count()
        }
    }

    #[test]
    fn manual_matching_is_one_to_one_in_both_orders() {
        for manual_first in [false, true] {
            let dir = data_dir("merge");
            let mut held = Purchases::open(&dir, None);
            let entered = request(1, Some(10_300));
            if manual_first {
                held.enter(entered.clone()).unwrap();
            }
            let auto = held.detect(40, 80, TIME);
            assert_eq!(auto.is_none(), manual_first);
            let merged = held.enter(entered.clone()).unwrap();
            if let Some(auto) = auto {
                assert_eq!(merged.entry.refuel_id, auto.refuel_id);
            }
            assert_eq!(merged.entry.raw_litres_ml, 10_220);
            assert_eq!(held.count(), 1);
            let mut restored = Purchases::open(&dir, None);
            let view = restored.enter(entered).unwrap();
            assert_eq!(
                (view.entry.pct_before_x2, view.entry.pct_after_x2),
                (40, 80)
            );
            assert_eq!(view.entry.est_litres_ml, merged.entry.est_litres_ml);
            assert_eq!(view.litres_ml, 10_300);
            assert_eq!(view.actual_total_millicents, Some(2_000_000));
            if manual_first {
                restored.detect(80, 120, TIME + 1).unwrap();
            } else {
                restored.enter(request(2, Some(10_300))).unwrap();
            }
            assert_eq!(restored.count(), 2);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn unpriced_dollar_only_purchase_never_matches_by_time_alone() {
        for (manual_first, after) in [(true, 80), (false, 80), (true, 44), (false, 44)] {
            let dir = data_dir("unknown");
            let mut held = Purchases::open(&dir, None);
            if manual_first {
                held.enter(request(1, None)).unwrap();
            }
            held.detect(40, after, TIME).unwrap();
            held.enter(request(1, None)).unwrap();
            assert_eq!(Purchases::open(&dir, None).count(), 2);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_large_purchase_can_differ_from_the_gauge_by_a_fifth() {
        for (litres_ml, count) in [(32_000, 1), (30_000, 2)] {
            let dir = data_dir("large");
            let mut held = Purchases::open(&dir, None);
            let detected = held.detect(40, 180, TIME).unwrap();
            assert_eq!(detected.est_litres_ml, 37_310);
            held.enter(request(1, Some(litres_ml))).unwrap();
            assert_eq!(held.count(), count, "{litres_ml} ml");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The owner can enter the purchases of a day in the evening.
    #[test]
    fn each_of_two_purchases_finds_its_own_detected_fill_up() {
        let dir = data_dir("two");
        let mut held = Purchases::open(&dir, None);
        held.detect(40, 80, TIME - 3600).unwrap();
        held.detect(60, 100, TIME).unwrap();
        for (id, detected_unix) in [(1, TIME - 3600), (2, TIME)] {
            let bought = ManualRequest {
                detected_unix,
                ..request(id, Some(10_300))
            };
            let view = held.enter(bought).unwrap();
            assert_eq!(view.entry.detected_unix, detected_unix);
        }
        assert_eq!(held.count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_same_rise_of_the_gauge_is_another_fill_up_after_ten_minutes() {
        let dir = data_dir("rise");
        let mut held = Purchases::open(&dir, None);
        assert!(held.detect(40, 80, TIME).is_some());
        assert!(held.detect(40, 80, TIME + 599).is_none());
        assert!(held.detect(40, 80, TIME + 600).is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_purchase_that_the_gauge_did_not_see_does_not_calibrate_it() {
        let dir = data_dir("calibration");
        let mut held = Purchases::open(&dir, None);
        let before = held.refuels.calibration(&CAR);
        held.enter(request(1, Some(30_000))).unwrap();
        assert_eq!(held.refuels.calibration(&CAR), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_purchase_needs_a_uuid_and_a_time_that_has_come() {
        let dir = data_dir("invalid");
        let mut held = Purchases::open(&dir, None);
        let valid = request(1, Some(10_300));
        for request_id in ["671fb0dd", &"-".repeat(36), &"a".repeat(36)] {
            let request_id = request_id.to_string();
            let bad = ManualRequest {
                request_id,
                ..valid.clone()
            };
            assert!(held.enter(bad.clone()).is_err(), "{}", bad.request_id);
        }
        // The clock of the phone can be a little ahead.
        for (ahead_s, is_accepted) in [(301, false), (300, true)] {
            let early = ManualRequest {
                detected_unix: TIME + ahead_s,
                ..valid.clone()
            };
            assert_eq!(held.enter(early).is_ok(), is_accepted, "{ahead_s} s");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn priced_dollars_match_by_volume_and_time_only() {
        for manual_first in [false, true] {
            let dir = data_dir("priced");
            let mut held = Purchases::open(&dir, Some(2000));
            if manual_first {
                held.enter(request(1, None)).unwrap();
            }
            held.detect(20, 60, TIME - 601).unwrap();
            held.detect(20, 100, TIME).unwrap();
            let auto = held.detect(40, 80, TIME - 5);
            assert_eq!(auto.is_none(), manual_first);
            let merged = held.enter(request(1, None)).unwrap();
            if let Some(auto) = auto {
                assert_eq!(merged.entry.refuel_id, auto.refuel_id);
            }
            assert_eq!(merged.entry.raw_litres_ml, 10_220);
            assert_eq!(merged.actual_litres_ml, None);
            assert_eq!(merged.litres_ml, 10_000);
            assert_eq!(Purchases::open(&dir, Some(2000)).count(), 3);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The app sends a request again when it got no answer.
    #[test]
    fn a_request_id_stands_for_one_purchase() {
        let dir = data_dir("request");
        let mut held = Purchases::open(&dir, None);
        let first = held.enter(request(1, Some(10_300))).unwrap();
        for mut held in [held, Purchases::open(&dir, None)] {
            let mut again = request(1, Some(10_300));
            again.request_id.make_ascii_uppercase();
            assert_eq!(held.enter(again), Ok(first.clone()));
            assert!(held.enter(request(1, Some(10_400))).is_err());
            assert_eq!(held.count(), 1);

            held.refuels.remove(CAR, first.entry.refuel_id).unwrap();
            assert!(held.enter(request(1, Some(10_300))).is_err());
            assert_eq!(held.count(), 0);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
