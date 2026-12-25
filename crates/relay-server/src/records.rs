//! Persisted record types: trips, fill-ups, fill-up corrections, and the calibration factor.

use std::collections::HashMap;

use rstart_proto::{DistanceQuality, FuelMethod, GpsFix, TripRecord, UNKNOWN_FUEL_X2};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A GNSS fix as stored and served.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Fix {
    /// Latitude in degrees times 1e7.
    pub lat_e7: i32,
    /// Longitude in degrees times 1e7.
    pub lon_e7: i32,
    /// Horizontal accuracy in metres.
    pub accuracy_m: u16,
    /// Age in seconds when the record was produced.
    pub age_s: u16,
}

impl From<GpsFix> for Fix {
    fn from(f: GpsFix) -> Self {
        Self {
            lat_e7: f.lat_e7,
            lon_e7: f.lon_e7,
            accuracy_m: f.accuracy_m,
            age_s: f.age_s,
        }
    }
}

impl From<Fix> for GpsFix {
    fn from(f: Fix) -> Self {
        Self {
            lat_e7: f.lat_e7,
            lon_e7: f.lon_e7,
            accuracy_m: f.accuracy_m,
            age_s: f.age_s,
        }
    }
}

/// Which price a cost was computed from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CostInfo {
    /// Zone of the start (trip) or refuel (fill-up) position, if inside the province.
    pub zone: Option<u8>,
    /// `"zone"` (NSERB minimum) or `"manual"` (settings); `None` when cost is unknown.
    pub price_source: Option<String>,
    /// Price used in tenths of a cent per litre.
    pub price_tenths_cent_per_l: Option<u32>,
    /// NSERB effective date of the zone price used.
    pub price_effective_date: Option<String>,
    /// Cost in millicents (1/1000 cent); `None` when unknown.
    pub cost_millicents: Option<i64>,
}

/// One completed drive with its computed cost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TripEntry {
    #[serde(default)]
    pub inventory_cost_millicents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_price_tenths_cent_per_l: Option<u32>,
    /// Hex device id.
    pub device_id: String,
    /// Per-device trip id.
    pub trip_id: u32,
    /// When the relay received it (Unix seconds).
    pub received_unix: i64,
    /// Trip start (Unix seconds, `0` = unknown).
    pub start_unix: u32,
    /// Trip end (Unix seconds; receipt time when the device did not know it).
    pub end_unix: u32,
    /// Drive duration in seconds.
    pub duration_s: u32,
    /// Fix before the drive.
    pub start_fix: Option<Fix>,
    /// Fix after the drive.
    pub end_fix: Option<Fix>,
    /// Odometer at start in km (`0` = unknown).
    pub odo_start_km: u32,
    /// Odometer at end in km (`0` = unknown).
    pub odo_end_km: u32,
    /// Driven distance in metres: the odometer change when known, else speed integrated over the trip.
    pub distance_m: u32,
    /// legacy, odometer, estimated, incomplete or unavailable.
    #[serde(default = "legacy_quality")]
    pub distance_quality: String,
    /// Fuel used in millilitres.
    pub fuel_used_ml: u32,
    /// `"Unknown"`, `"Maf"`, `"LevelDelta"` or `"Estimate"`.
    pub fuel_method: String,
    /// Fuel level at start in 0.5% units, if known.
    pub fuel_start_pct_x2: Option<u8>,
    /// Fuel level at end in 0.5% units, if known.
    pub fuel_end_pct_x2: Option<u8>,
    /// Maximum speed in km/h.
    pub max_speed_kmh: u8,
    /// Cost information.
    #[serde(flatten)]
    pub cost: CostInfo,
}

fn fuel_method_name(m: FuelMethod) -> &'static str {
    match m {
        FuelMethod::Unknown => "Unknown",
        FuelMethod::Maf => "Maf",
        FuelMethod::LevelDelta => "LevelDelta",
        FuelMethod::Estimate => "Estimate",
    }
}

fn fuel_method_from_name(s: &str) -> FuelMethod {
    match s {
        "Maf" => FuelMethod::Maf,
        "LevelDelta" => FuelMethod::LevelDelta,
        "Estimate" => FuelMethod::Estimate,
        _ => FuelMethod::Unknown,
    }
}

fn pct(v: u8) -> Option<u8> {
    (v != UNKNOWN_FUEL_X2).then_some(v)
}

/// Start and end of a trip in Unix seconds.
///
/// The firmware sends `0` for both until its wall clock is set (`TimeSync` or GNSS). A missing
/// end becomes the receipt time, and a missing start becomes end minus the trip duration.
pub(crate) fn trip_times(t: &TripRecord, received_unix: i64) -> (u32, u32) {
    let end_unix = if t.end_unix == 0 {
        u32::try_from(received_unix).unwrap_or(0)
    } else {
        t.end_unix
    };
    let start_unix = if t.start_unix == 0 {
        end_unix.saturating_sub(t.duration_s)
    } else {
        t.start_unix
    };
    (start_unix, end_unix)
}

fn legacy_quality() -> String {
    "legacy".into()
}

impl TripEntry {
    /// Builds an entry from a wire record. `cost` is filled in by the caller.
    pub(crate) fn from_record(
        device_id: String,
        t: &TripRecord,
        received_unix: i64,
        cost: CostInfo,
    ) -> Self {
        let (start_unix, end_unix) = trip_times(t, received_unix);
        Self {
            device_id,
            inventory_cost_millicents: None,
            average_price_tenths_cent_per_l: None,
            trip_id: t.trip_id,
            received_unix,
            start_unix,
            end_unix,
            duration_s: t.duration_s,
            start_fix: t.start_fix.map(Into::into),
            end_fix: t.end_fix.map(Into::into),
            odo_start_km: t.odo_start_km,
            odo_end_km: t.odo_end_km,
            distance_m: t.distance_m,
            distance_quality: match t.distance_quality {
                DistanceQuality::Legacy => "legacy",
                DistanceQuality::Odometer => "odometer",
                DistanceQuality::Estimated => "estimated",
                DistanceQuality::Incomplete => "incomplete",
                DistanceQuality::Unavailable => "unavailable",
            }
            .into(),
            fuel_used_ml: t.fuel_used_ml,
            fuel_method: fuel_method_name(t.fuel_method).to_string(),
            fuel_start_pct_x2: pct(t.fuel_start_pct_x2),
            fuel_end_pct_x2: pct(t.fuel_end_pct_x2),
            max_speed_kmh: t.max_speed_kmh,
            cost,
        }
    }

    /// `true` when `t` is this trip sent again. Its number is not compared, because this trip may
    /// be stored under another one. Nor is the distance quality, because the car leaves it out
    /// until it knows that the relay understands it.
    pub(crate) fn is_repeat(&self, t: &TripRecord) -> bool {
        let again = Self {
            trip_id: self.trip_id,
            distance_quality: self.distance_quality.clone(),
            ..Self::from_record(
                self.device_id.clone(),
                t,
                self.received_unix,
                self.cost.clone(),
            )
        };
        again == *self
    }

    /// Reconstructs the wire record (as originally received).
    pub(crate) fn to_record(&self) -> TripRecord {
        TripRecord {
            trip_id: self.trip_id,
            start_unix: self.start_unix,
            end_unix: self.end_unix,
            duration_s: self.duration_s,
            start_fix: self.start_fix.map(Into::into),
            end_fix: self.end_fix.map(Into::into),
            odo_start_km: self.odo_start_km,
            odo_end_km: self.odo_end_km,
            distance_m: self.distance_m,
            distance_quality: match self.distance_quality.as_str() {
                "odometer" => DistanceQuality::Odometer,
                "estimated" => DistanceQuality::Estimated,
                "incomplete" => DistanceQuality::Incomplete,
                "unavailable" => DistanceQuality::Unavailable,
                _ => DistanceQuality::Legacy,
            },
            fuel_used_ml: self.fuel_used_ml,
            fuel_method: fuel_method_from_name(&self.fuel_method),
            fuel_start_pct_x2: self.fuel_start_pct_x2.unwrap_or(UNKNOWN_FUEL_X2),
            fuel_end_pct_x2: self.fuel_end_pct_x2.unwrap_or(UNKNOWN_FUEL_X2),
            max_speed_kmh: self.max_speed_kmh,
        }
    }

    /// Fuel used in millilitres, unless it could not be measured.
    pub(crate) fn known_fuel_ml(&self) -> Option<u32> {
        (self.fuel_method != "Unknown").then_some(self.fuel_used_ml)
    }

    /// Time used for range filters and ordering: start when known, else end.
    pub(crate) fn sort_key(&self) -> i64 {
        if self.start_unix != 0 {
            i64::from(self.start_unix)
        } else {
            i64::from(self.end_unix)
        }
    }
}

/// A detected fill-up (estimated from the fuel gauge until the user corrects it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefuelEntry {
    /// Hex device id.
    pub device_id: String,
    /// Relay-assigned fill-up id, unique per relay.
    pub refuel_id: u64,
    /// When the relay received the detection (Unix seconds).
    pub detected_unix: i64,
    /// Fuel level before in 0.5% units.
    pub pct_before_x2: u8,
    /// Fuel level after in 0.5% units.
    pub pct_after_x2: u8,
    /// Last parked fix, if known.
    pub location: Option<Fix>,
    /// Litres estimate with factor 1.0, in millilitres (what calibration compares against).
    pub raw_litres_ml: u32,
    /// Litres estimate with the calibration factor in effect at detection, in millilitres.
    pub est_litres_ml: u32,
    /// Cost information from the estimated litres.
    #[serde(flatten)]
    pub cost: CostInfo,
}

/// A user correction to a fill-up. Last write per `refuel_id` wins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RefuelEdit {
    /// Hex device id.
    pub(crate) device_id: String,
    /// Fill-up being corrected.
    pub(crate) refuel_id: u64,
    /// Actual litres in millilitres.
    pub(crate) actual_litres_ml: Option<u32>,
    /// Actual total paid in millicents.
    pub(crate) actual_total_millicents: Option<i64>,
    /// When the correction was made (Unix seconds).
    pub(crate) edited_unix: i64,
}

/// Fill-up as served by the API: estimate merged with any correction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefuelView {
    #[serde(default)]
    pub inventory_cost_millicents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_price_tenths_cent_per_l: Option<u32>,
    /// The stored estimate.
    #[serde(flatten)]
    pub entry: RefuelEntry,
    /// Actual litres from a correction, if any.
    pub actual_litres_ml: Option<u32>,
    /// Actual total from a correction, if any.
    pub actual_total_millicents: Option<i64>,
    /// When the correction was made.
    pub edited_unix: Option<i64>,
    /// `true` when neither actual value has been entered.
    pub estimated: bool,
    /// Best litres: actual when entered, else the estimate.
    pub litres_ml: u32,
    /// Best total: actual when entered, else the estimated cost.
    pub total_millicents: Option<i64>,
}

pub(crate) fn derived_ml(total: i64, price: u32) -> Option<u32> {
    let p = i64::from(price);
    u32::try_from(total.checked_mul(10)?.checked_add(p / 2)?.checked_div(p)?)
        .ok()
        .filter(|v| *v > 0)
}

impl RefuelView {
    /// Merges an entry with its optional correction.
    pub(crate) fn new(entry: RefuelEntry, edit: Option<&RefuelEdit>) -> Self {
        let actual_litres_ml = edit.and_then(|e| e.actual_litres_ml);
        let actual_total_millicents = edit.and_then(|e| e.actual_total_millicents);
        Self {
            inventory_cost_millicents: None,
            average_price_tenths_cent_per_l: None,
            litres_ml: actual_litres_ml
                .or_else(|| {
                    derived_ml(
                        actual_total_millicents?,
                        entry.cost.price_tenths_cent_per_l?,
                    )
                })
                .unwrap_or(entry.est_litres_ml),
            total_millicents: actual_total_millicents
                .or_else(|| {
                    // Litres corrected but no total entered: cost the corrected litres, so
                    // the two values describe the same fill-up.
                    let litres = actual_litres_ml?;
                    let price = entry.cost.price_tenths_cent_per_l?;
                    Some(crate::prices::cost_millicents(u64::from(litres), price))
                })
                .or(entry.cost.cost_millicents),
            estimated: actual_litres_ml.is_none() && actual_total_millicents.is_none(),
            edited_unix: edit.map(|e| e.edited_unix),
            actual_litres_ml,
            actual_total_millicents,
            entry,
        }
    }
}

/// Litres in millilitres for a gauge rise, with factor 1.0: `delta_x2 / 200 * tank_ml`.
pub(crate) fn raw_refuel_ml(tank_ml: u64, pct_before_x2: u8, pct_after_x2: u8) -> u32 {
    let delta = u64::from(pct_after_x2.saturating_sub(pct_before_x2));
    ((delta * tank_ml + 100) / 200) as u32
}

/// Applies a calibration factor to a raw litres estimate.
pub(crate) fn apply_factor(raw_ml: u32, factor: f64) -> u32 {
    (f64::from(raw_ml) * factor)
        .round()
        .clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Median of `actual / raw` over corrected fill-ups, clamped to 0.5..=2.0, and the sample count.
/// Returns `(1.0, 0)` with no usable corrections.
pub(crate) fn calibration_factor(
    entries: &[RefuelEntry],
    edits: &HashMap<u64, RefuelEdit>,
) -> (f64, usize) {
    let mut ratios: Vec<f64> = entries
        .iter()
        .filter(|e| e.raw_litres_ml > 0)
        .filter_map(|e| {
            let actual = edits.get(&e.refuel_id)?.actual_litres_ml?;
            Some(f64::from(actual) / f64::from(e.raw_litres_ml))
        })
        .collect();
    if ratios.is_empty() {
        return (1.0, 0);
    }
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = ratios.len();
    let median = if n % 2 == 1 {
        ratios[n / 2]
    } else {
        (ratios[n / 2 - 1] + ratios[n / 2]) / 2.0
    };
    (median.clamp(0.5, 2.0), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, before: u8, after: u8) -> RefuelEntry {
        let raw = raw_refuel_ml(51_100, before, after);
        RefuelEntry {
            device_id: "00".into(),
            refuel_id: id,
            detected_unix: 0,
            pct_before_x2: before,
            pct_after_x2: after,
            location: None,
            raw_litres_ml: raw,
            est_litres_ml: raw,
            cost: CostInfo::default(),
        }
    }

    fn edit(id: u64, litres: u32) -> RefuelEdit {
        RefuelEdit {
            device_id: "00".into(),
            refuel_id: id,
            actual_litres_ml: Some(litres),
            actual_total_millicents: None,
            edited_unix: 1,
        }
    }

    #[test]
    fn corrected_litres_without_a_total_are_costed_at_the_stored_price() {
        let mut e = entry(1, 40, 160);
        e.cost.price_tenths_cent_per_l = Some(1546);
        e.cost.cost_millicents = Some(4_740_036);
        let v = RefuelView::new(e.clone(), Some(&edit(1, 33_000)));
        assert_eq!(v.litres_ml, 33_000);
        // 33.000 L at 154.6 c/L.
        assert_eq!(v.total_millicents, Some(5_101_800));
        // No price known: the estimate's cost (none here) is all there is.
        e.cost = CostInfo::default();
        assert_eq!(
            RefuelView::new(e, Some(&edit(1, 33_000))).total_millicents,
            None
        );
    }

    #[test]
    fn a_corrected_total_tells_the_litres_to_the_nearest_millilitre() {
        let mut e = entry(1, 40, 160);
        e.cost.price_tenths_cent_per_l = Some(1546);
        let litres_for = |total| {
            let paid = RefuelEdit {
                actual_litres_ml: None,
                actual_total_millicents: Some(total),
                ..edit(1, 0)
            };
            RefuelView::new(e.clone(), Some(&paid)).litres_ml
        };
        // $20.00 at 154.6 c/L is 12.9366 L.
        assert_eq!(litres_for(2_000_000), 12_937);
        // Too little for any fuel, so the estimate stays.
        assert_eq!(litres_for(1), e.est_litres_ml);
    }

    #[test]
    fn litres_math() {
        // 20% to 80% is 60% of 51.1 L = 30.66 L.
        assert_eq!(raw_refuel_ml(51_100, 40, 160), 30_660);
        assert_eq!(raw_refuel_ml(51_100, 100, 100), 0);
        assert_eq!(raw_refuel_ml(51_100, 100, 50), 0);
        assert_eq!(apply_factor(30_660, 1.1), 33_726);
    }

    #[test]
    fn calibration_is_median_of_ratios() {
        let entries = vec![entry(1, 40, 160), entry(2, 20, 120), entry(3, 10, 100)];
        assert_eq!(calibration_factor(&entries, &HashMap::new()), (1.0, 0));
        let mut edits = HashMap::new();
        edits.insert(1, edit(1, 33_726)); // ratio 1.1
        assert_eq!(calibration_factor(&entries, &edits).1, 1);
        assert!((calibration_factor(&entries, &edits).0 - 1.1).abs() < 1e-9);
        edits.insert(2, edit(2, raw_refuel_ml(51_100, 20, 120) * 12 / 10)); // 1.2
        let (f, n) = calibration_factor(&entries, &edits);
        assert_eq!(n, 2);
        assert!((f - 1.15).abs() < 1e-9, "between 1.1 and 1.2, got {f}");
        edits.insert(3, edit(3, raw_refuel_ml(51_100, 10, 100) * 9 / 10)); // 0.9
        let (f, n) = calibration_factor(&entries, &edits);
        assert_eq!(n, 3);
        assert!(
            (f - 1.1).abs() < 0.001,
            "median of 0.9, 1.1, 1.2 is 1.1, got {f}"
        );
    }

    #[test]
    fn trip_roundtrip_through_json() {
        let rec = TripRecord {
            trip_id: 7,
            start_unix: 1_800_000_000,
            end_unix: 0,
            duration_s: 600,
            start_fix: Some(GpsFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                accuracy_m: 5,
                age_s: 2,
            }),
            end_fix: None,
            odo_start_km: 100,
            odo_end_km: 108,
            distance_m: 8000,
            distance_quality: rstart_proto::DistanceQuality::Odometer,
            fuel_used_ml: 650,
            fuel_method: FuelMethod::Maf,
            fuel_start_pct_x2: 150,
            fuel_end_pct_x2: UNKNOWN_FUEL_X2,
            max_speed_kmh: 90,
        };
        let e = TripEntry::from_record("0102".into(), &rec, 1_800_000_700, CostInfo::default());
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["cost_millicents"], serde_json::Value::Null);
        let back: TripEntry = serde_json::from_value(json).unwrap();
        assert_eq!(back, e);
        let mut expect = rec;
        expect.end_unix = 1_800_000_700;
        assert_eq!(back.to_record(), expect);
    }

    #[test]
    fn a_stored_trip_keeps_how_its_distance_and_fuel_were_measured() {
        use {DistanceQuality as Distance, FuelMethod as Fuel};
        for (distance_quality, fuel_method) in [
            (Distance::Legacy, Fuel::Unknown),
            (Distance::Odometer, Fuel::Maf),
            (Distance::Estimated, Fuel::LevelDelta),
            (Distance::Incomplete, Fuel::Estimate),
            (Distance::Unavailable, Fuel::Maf),
        ] {
            let sent = TripRecord {
                trip_id: 7,
                start_unix: 1_800_000_000,
                end_unix: 1_800_000_600,
                duration_s: 600,
                start_fix: None,
                end_fix: None,
                odo_start_km: 100,
                odo_end_km: 108,
                distance_m: 8000,
                distance_quality,
                fuel_used_ml: 650,
                fuel_method,
                fuel_start_pct_x2: 150,
                fuel_end_pct_x2: 140,
                max_speed_kmh: 90,
            };
            let stored = TripEntry::from_record("0102".into(), &sent, 0, CostInfo::default());
            assert_eq!(stored.to_record(), sent);
        }
    }
}
