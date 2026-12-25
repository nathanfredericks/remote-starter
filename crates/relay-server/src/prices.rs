//! NSERB regulated fuel price page parsing, the price book, and integer cost math.
//!
//! Prices are stored as integer tenths of a cent per litre (`154.0 c/L` is `1540`). Costs are
//! integer millicents (1/1000 of a cent, so `$1.00` is `100_000`). No floating point touches money.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::local_time::{days_from_civil, halifax_midnight};
use crate::records::{CostInfo, Fix};
use crate::settings::Settings;
use crate::store::{Kind, Store};
use crate::zones::ZoneMap;

/// Public NSERB zone price page.
pub(crate) const NSERB_URL: &str =
    "https://nserbt.ca/nseb/mandates/gasoline-diesel-pricing/gasoline-diesel-prices-zone-map";

/// One zone's Regular Unleaded Self-Service minimum and maximum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZonePrice {
    /// Zone number 1..=6.
    pub zone: u8,
    /// Minimum price in tenths of a cent per litre.
    pub min_tenths_cent: u32,
    /// Maximum price in tenths of a cent per litre.
    pub max_tenths_cent: u32,
}

/// Result of parsing the NSERB page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPrices {
    /// Effective date `YYYY-MM-DD`.
    pub effective_date: String,
    /// When they take effect (Unix seconds): 12:01 a.m. in Halifax on that date.
    pub effective_unix: i64,
    /// One entry per zone, 1..=6 in order.
    pub zones: Vec<ZonePrice>,
}

/// The board sets prices a week at a time, so a date further ahead than this is a mistake.
const MAX_AHEAD_SECS: i64 = 14 * 86_400;
/// Once the newest prices are older than this, the page is no longer kept up.
const MAX_AGE_SECS: i64 = 10 * 86_400;

impl ParsedPrices {
    /// These prices, unless their effective date cannot be right at `now_unix`.
    pub(crate) fn with_possible_date(self, now_unix: i64) -> Result<Self, String> {
        if self.effective_unix > now_unix + MAX_AHEAD_SECS {
            return Err(format!(
                "NSERB page: effective date {} is too far ahead",
                self.effective_date
            ));
        }
        Ok(self)
    }

    /// Why these prices are not this week's at `now_unix`, when they are not.
    pub(crate) fn outdated(&self, now_unix: i64) -> Option<String> {
        (now_unix - self.effective_unix > MAX_AGE_SECS)
            .then(|| format!("NSERB page: newest prices are from {}", self.effective_date))
    }
}

/// A stored (effective date, zone) price.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PriceRecord {
    /// Effective date `YYYY-MM-DD`.
    pub effective_date: String,
    /// Effective date as Unix seconds at 00:00 UTC.
    pub effective_unix: i64,
    /// Zone number.
    pub zone: u8,
    /// Minimum Regular Unleaded Self-Service price in tenths of a cent per litre.
    pub min_tenths_cent: u32,
    /// Maximum Regular Unleaded Self-Service price in tenths of a cent per litre.
    pub max_tenths_cent: u32,
    /// When the relay fetched it (Unix seconds).
    pub fetched_unix: i64,
}

/// In-memory price history plus scraper health.
#[derive(Clone, Debug, Default)]
struct PriceBook {
    /// All stored records, in insertion order.
    records: Vec<PriceRecord>,
    /// Unix seconds of the last successful scrape.
    last_success_unix: Option<i64>,
    /// Message of the last failed scrape, cleared on success.
    last_error: Option<String>,
    /// `true` after a failed scrape until the next success.
    stale: bool,
}

impl PriceBook {
    /// Whether this very price is known for its (date, zone).
    fn holds(&self, rec: &PriceRecord) -> bool {
        self.records.iter().any(|r| {
            (r.zone, &r.effective_date) == (rec.zone, &rec.effective_date)
                && (r.min_tenths_cent, r.max_tenths_cent)
                    == (rec.min_tenths_cent, rec.max_tenths_cent)
        })
    }

    /// Takes in `rec` in place of any other price for its (date, zone): the board can correct a
    /// price after publishing it.
    fn insert(&mut self, rec: PriceRecord) {
        let held = self
            .records
            .iter_mut()
            .find(|r| r.zone == rec.zone && r.effective_date == rec.effective_date);
        match held {
            Some(held) => *held = rec,
            None => self.records.push(rec),
        }
    }

    /// Latest price for `zone` with `effective_unix <= at_unix`.
    fn price_at(&self, zone: u8, at_unix: i64) -> Option<&PriceRecord> {
        self.records
            .iter()
            .filter(|r| r.zone == zone && r.effective_unix <= at_unix)
            .max_by_key(|r| r.effective_unix)
    }

    /// Latest price for `zone` regardless of date.
    fn current(&self, zone: u8) -> Option<&PriceRecord> {
        self.records
            .iter()
            .filter(|r| r.zone == zone)
            .max_by_key(|r| r.effective_unix)
    }
}

/// Current price per zone plus scraper health, as served by the API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PriceSnapshot {
    /// Latest record per zone that has any price, ordered by zone.
    pub(crate) current: Vec<PriceRecord>,
    /// Entire stored history, oldest first.
    pub(crate) history: Vec<PriceRecord>,
    /// `true` after a failed scrape until the next success.
    pub(crate) stale: bool,
    /// Unix seconds of the last successful scrape.
    pub(crate) last_success_unix: Option<i64>,
    /// Message of the last failed scrape.
    pub(crate) last_error: Option<String>,
}

/// The prices of all weeks, and the zones they hold in.
pub(crate) struct Prices {
    store: Store,
    zones: Arc<ZoneMap>,
    book: PriceBook,
}

impl Prices {
    pub(crate) fn load(store: Store, zones: Arc<ZoneMap>) -> std::io::Result<Self> {
        let mut book = PriceBook::default();
        for p in store.load_as::<PriceRecord>(Kind::Prices)? {
            book.insert(p);
        }
        Ok(Self { store, zones, book })
    }

    /// Stores a parsed page. Returns how many (date, zone) prices were new or corrected. One that
    /// cannot be written is not held either, so the next page brings it again.
    pub(crate) fn ingest(&mut self, page: &ParsedPrices, now: i64) -> usize {
        let mut new = 0;
        for z in &page.zones {
            let rec = PriceRecord {
                effective_date: page.effective_date.clone(),
                effective_unix: page.effective_unix,
                zone: z.zone,
                min_tenths_cent: z.min_tenths_cent,
                max_tenths_cent: z.max_tenths_cent,
                fetched_unix: now,
            };
            if !self.book.holds(&rec) && self.store.append_logged(Kind::Prices, &rec).is_ok() {
                self.book.insert(rec);
                new += 1;
            }
        }
        self.book.last_success_unix = Some(now);
        self.book.last_error = None;
        self.book.stale = false;
        new
    }

    /// Keeps the prices, but marks them as stale until the next page.
    pub(crate) fn note_failure(&mut self, message: &str) {
        self.book.stale = true;
        self.book.last_error = Some(message.to_string());
    }

    pub(crate) fn snapshot(&self) -> PriceSnapshot {
        PriceSnapshot {
            current: (1..=6)
                .filter_map(|zone| self.book.current(zone).cloned())
                .collect(),
            history: self.book.records.clone(),
            stale: self.book.stale,
            last_success_unix: self.book.last_success_unix,
            last_error: self.book.last_error.clone(),
        }
    }

    pub(crate) fn for_car(&self, settings: &Settings) -> Pricing<'_> {
        Pricing {
            prices: self,
            manual: settings.manual_price_tenths_cent,
        }
    }

    /// The cost of a stored row at the price known now: the week's price can come, or be
    /// corrected, after the row did.
    pub(crate) fn again(&self, stored: &CostInfo, at_unix: i64, volume_ml: u64) -> CostInfo {
        self.zone_cost(stored.zone, at_unix, volume_ml)
            .unwrap_or_else(|| stored.clone())
    }

    /// Cost of `volume_ml` at the minimum price of `zone` in effect at `at_unix`, if known.
    fn zone_cost(&self, zone: Option<u8>, at_unix: i64, volume_ml: u64) -> Option<CostInfo> {
        let price = self.book.price_at(zone?, at_unix)?;
        Some(CostInfo {
            zone,
            price_source: Some("zone".into()),
            price_tenths_cent_per_l: Some(price.min_tenths_cent),
            price_effective_date: Some(price.effective_date.clone()),
            cost_millicents: cost_of(volume_ml, price.min_tenths_cent),
        })
    }
}

/// What fuel costs one car: the price of the zone it is in, else its manual price.
pub(crate) struct Pricing<'a> {
    pub(crate) prices: &'a Prices,
    manual: Option<u32>,
}

impl Pricing<'_> {
    /// Cost of `volume_ml` at `fix` and time `at_unix`: the zone minimum in effect, else the
    /// manual price, else unknown.
    pub(crate) fn cost(&self, fix: Option<&Fix>, at_unix: i64, volume_ml: u64) -> CostInfo {
        let zone = fix.and_then(|f| self.prices.zones.zone_for_e7(f.lat_e7, f.lon_e7));
        self.prices
            .zone_cost(zone, at_unix, volume_ml)
            .unwrap_or_else(|| CostInfo {
                zone,
                price_source: self.manual.map(|_| "manual".into()),
                price_tenths_cent_per_l: self.manual,
                price_effective_date: None,
                cost_millicents: self.manual.and_then(|m| cost_of(volume_ml, m)),
            })
    }
}

/// Cost of `volume_ml`, or `None` when there is no volume to cost.
fn cost_of(volume_ml: u64, tenths_cent_per_l: u32) -> Option<i64> {
    (volume_ml > 0).then(|| cost_millicents(volume_ml, tenths_cent_per_l))
}

/// Parses `YYYY-MM-DD` (extra trailing text such as a time is ignored) to Unix seconds at 00:00 UTC.
pub fn date_to_unix(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1970..=2200).contains(&y) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400)
}

/// Unix seconds when an NSERB price for `YYYY-MM-DD` takes effect: 12:01 a.m. Halifax time on that
/// date.
fn nserb_effective_unix(s: &str) -> Option<i64> {
    let day = date_to_unix(s)? / 86_400;
    Some(halifax_midnight(day) + 60)
}

/// Parses a decimal such as `154.0` into tenths (`1540`) without floating point.
fn parse_tenths(s: &str) -> Option<u32> {
    let s = s.trim();
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !frac.bytes().all(|b| b.is_ascii_digit()) || frac.len() > 3 {
        return None;
    }
    let w: u32 = whole.parse().ok()?;
    let tenth: u32 = frac
        .as_bytes()
        .first()
        .map(|b| u32::from(b - b'0'))
        .unwrap_or(0);
    // Any digits beyond the first decimal would be sub-tenth; require them to be zero.
    if frac.bytes().skip(1).any(|b| b != b'0') {
        return None;
    }
    w.checked_mul(10)?.checked_add(tenth)
}

/// Text of the first `field__item">VALUE<` after `from`, and the index just after it.
fn next_field_item(s: &str, from: usize) -> Option<(&str, usize)> {
    const MARK: &str = "field__item\">";
    let start = s[from..].find(MARK)? + from + MARK.len();
    let end = s[start..].find('<')? + start;
    Some((s[start..end].trim(), end))
}

/// Parses the NSERB zone price page.
///
/// Keyed on `id="zone_N"` sections (N 1..=6): inside each, the first list item whose heading
/// starts with "Regular" (Unleaded, Self-Service) supplies the Min and Max values. The effective
/// date is the `<time datetime="...">` after the "As at" label.
pub fn parse_nserb(html: &str) -> Result<ParsedPrices, String> {
    let as_at = html
        .find("As at")
        .ok_or("NSERB page: 'As at' label not found")?;
    let time_idx = html[as_at..]
        .find("<time")
        .ok_or("NSERB page: <time> after 'As at' not found")?
        + as_at;
    let dt_key = "datetime=\"";
    let dt_start = html[time_idx..]
        .find(dt_key)
        .ok_or("NSERB page: datetime attribute not found")?
        + time_idx
        + dt_key.len();
    let dt_end = html[dt_start..]
        .find('"')
        .ok_or("NSERB page: unterminated datetime attribute")?
        + dt_start;
    let datetime = &html[dt_start..dt_end];
    let effective_unix = nserb_effective_unix(datetime)
        .ok_or_else(|| format!("NSERB page: cannot parse effective date {datetime:?}"))?;
    let effective_date = datetime[..10].to_string();

    let mut zones = Vec::with_capacity(6);
    for n in 1u8..=6 {
        let key = format!("id=\"zone_{n}\"");
        let start = html
            .find(&key)
            .ok_or_else(|| format!("NSERB page: section {key} not found"))?;
        let next_key = format!("id=\"zone_{}\"", n + 1);
        let end = html[start + key.len()..]
            .find(&next_key)
            .map(|i| i + start + key.len())
            .unwrap_or(html.len());
        let section = &html[start..end];

        let h4 = section
            .find("<h4>Regular")
            .ok_or_else(|| format!("NSERB page: zone {n} Regular heading not found"))?;
        let li_end = section[h4..]
            .find("</li>")
            .map(|i| i + h4)
            .unwrap_or(section.len());
        let li = &section[h4..li_end];
        if !li.contains("Unleaded") || !li.contains("Self-Service") {
            return Err(format!(
                "NSERB page: zone {n} first Regular item is not Unleaded Self-Service"
            ));
        }
        let min_label = li
            .find("<span>Min</span>")
            .ok_or_else(|| format!("NSERB page: zone {n} Min label not found"))?;
        let (min_txt, after_min) = next_field_item(li, min_label)
            .ok_or_else(|| format!("NSERB page: zone {n} Min value not found"))?;
        let max_label = li[after_min..]
            .find("<span>Max</span>")
            .ok_or_else(|| format!("NSERB page: zone {n} Max label not found"))?
            + after_min;
        let (max_txt, _) = next_field_item(li, max_label)
            .ok_or_else(|| format!("NSERB page: zone {n} Max value not found"))?;
        let min = parse_tenths(min_txt)
            .ok_or_else(|| format!("NSERB page: zone {n} bad Min {min_txt:?}"))?;
        let max = parse_tenths(max_txt)
            .ok_or_else(|| format!("NSERB page: zone {n} bad Max {max_txt:?}"))?;
        // Plausibility: 50.0 to 500.0 cents per litre, and min <= max.
        if !(500..=5000).contains(&min) || !(500..=5000).contains(&max) || min > max {
            return Err(format!(
                "NSERB page: zone {n} implausible prices {min_txt}/{max_txt}"
            ));
        }
        zones.push(ZonePrice {
            zone: n,
            min_tenths_cent: min,
            max_tenths_cent: max,
        });
    }
    Ok(ParsedPrices {
        effective_date,
        effective_unix,
        zones,
    })
}

/// Cost in millicents of `volume_ml` millilitres at `tenths_cent_per_l`, rounded to nearest.
///
/// `cost_millicents = ml / 1000 L * (tenths / 10) cents/L * 1000 = ml * tenths / 10`.
pub fn cost_millicents(volume_ml: u64, tenths_cent_per_l: u32) -> i64 {
    ((u128::from(volume_ml) * u128::from(tenths_cent_per_l) + 5) / 10) as i64
}

/// Formats millicents as dollars with two decimals, e.g. `4_810_000` is `"$48.10"`.
pub(crate) fn format_dollars(millicents: i64) -> String {
    let cents = (millicents.abs() + 500) / 1000;
    format!(
        "{}${}.{:02}",
        if millicents < 0 { "-" } else { "" },
        cents / 100,
        cents % 100
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{load_prices, relay_with, temp_dir, NSERB_HTML};
    use crate::RelayConfig;

    const FIXTURE: &str = include_str!("../tests/fixtures/nserb-sample.html");

    #[test]
    fn parses_fixture() {
        let p = parse_nserb(FIXTURE).unwrap();
        assert_eq!(p.effective_date, "2026-12-04");
        assert_eq!(
            p.effective_unix,
            nserb_effective_unix("2026-12-04").unwrap()
        );
        let mins: Vec<u32> = p.zones.iter().map(|z| z.min_tenths_cent).collect();
        assert_eq!(mins, vec![1624, 1631, 1637, 1642, 1648, 1655]);
        assert_eq!(p.zones[0].max_tenths_cent, 1645);
        assert_eq!(p.zones.len(), 6);
    }

    #[test]
    fn parse_failures_are_errors() {
        assert!(parse_nserb("<html></html>").is_err());
        let broken = FIXTURE.replace("id=\"zone_3\"", "id=\"zone_x\"");
        assert!(parse_nserb(&broken).is_err());
        let bad_price = FIXTURE.replace(">162.4<", ">abc<");
        assert!(parse_nserb(&bad_price).is_err());
    }

    #[test]
    fn tenths_and_dates() {
        assert_eq!(parse_tenths("154.0"), Some(1540));
        assert_eq!(parse_tenths("154.65"), None);
        assert_eq!(parse_tenths("154.60"), Some(1546));
        assert_eq!(parse_tenths("x"), None);
        assert_eq!(date_to_unix("1970-01-02"), Some(86_400));
        // 2026-12-04 00:01 AST = 04:01 UTC.
        assert_eq!(
            nserb_effective_unix("2026-12-04"),
            Some(date_to_unix("2026-12-04").unwrap() + 4 * 3600 + 60)
        );
        // 2026-07-03 00:01 ADT = 03:01 UTC.
        assert_eq!(
            nserb_effective_unix("2026-07-03"),
            Some(date_to_unix("2026-07-03").unwrap() + 3 * 3600 + 60)
        );
        // 2026 DST: starts Sun 8 March, ends Sun 1 November. Both Sundays at 00:01 keep the old offset.
        assert_eq!(
            nserb_effective_unix("2026-03-08"),
            Some(date_to_unix("2026-03-08").unwrap() + 4 * 3600 + 60)
        );
        assert_eq!(
            nserb_effective_unix("2026-03-09"),
            Some(date_to_unix("2026-03-09").unwrap() + 3 * 3600 + 60)
        );
        assert_eq!(
            nserb_effective_unix("2026-11-01"),
            Some(date_to_unix("2026-11-01").unwrap() + 3 * 3600 + 60)
        );
        assert_eq!(
            nserb_effective_unix("2026-11-02"),
            Some(date_to_unix("2026-11-02").unwrap() + 4 * 3600 + 60)
        );
        assert_eq!(
            date_to_unix("2026-12-04T12:00:00Z"),
            date_to_unix("2026-12-04")
        );
    }

    #[test]
    fn price_in_effect_and_cost_math() {
        let mut book = PriceBook::default();
        let mk = |d: &str, min: u32| PriceRecord {
            effective_date: d.into(),
            effective_unix: date_to_unix(d).unwrap(),
            zone: 2,
            min_tenths_cent: min,
            max_tenths_cent: min + 30,
            fetched_unix: 0,
        };
        let mut is_news = |rec: PriceRecord| {
            let held = book.holds(&rec);
            book.insert(rec);
            !held
        };
        assert!(is_news(mk("2026-11-27", 1500)));
        assert!(is_news(mk("2026-12-04", 1546)));
        assert!(!is_news(mk("2026-12-04", 1546)), "scraped again");
        assert!(is_news(mk("2026-12-04", 1600)), "corrected by the board");
        assert!(is_news(mk("2026-12-04", 1546)), "and corrected back");
        assert_eq!(book.records.len(), 2, "one price per zone and date");
        let t = date_to_unix("2026-12-01").unwrap() + 3600;
        assert_eq!(book.price_at(2, t).unwrap().min_tenths_cent, 1500);
        assert_eq!(
            book.price_at(2, date_to_unix("2026-12-04").unwrap())
                .unwrap()
                .min_tenths_cent,
            1546
        );
        assert!(book.price_at(2, 0).is_none());
        assert!(book.price_at(3, t).is_none());
        // 31 L at 154.6 c/L = $47.926 -> 4_792_600 millicents.
        assert_eq!(cost_millicents(31_000, 1546), 4_792_600);
        assert_eq!(format_dollars(4_792_600), "$47.93");
        assert_eq!(cost_millicents(0, 1546), 0);
    }

    #[test]
    fn a_price_that_could_not_be_stored_is_stored_from_the_next_page() {
        let dir = temp_dir("unstored-price");
        let store = Store::open(&dir).unwrap();
        let open = || Prices::load(store.clone(), ZoneMap::embedded()).unwrap();
        let page = parse_nserb(FIXTURE).unwrap();
        let mut prices = open();
        // A directory in the file's place makes every append fail.
        let file = dir.join("prices.jsonl");
        std::fs::create_dir(&file).unwrap();
        assert_eq!(prices.ingest(&page, 1), 0);
        std::fs::remove_dir(&file).unwrap();
        assert_eq!(prices.ingest(&page, 2), 6);
        assert_eq!(open().snapshot().history, prices.snapshot().history);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_corrected_price_replaces_the_first_one_for_good() {
        let dir = temp_dir("corrected-price");
        let cfg = RelayConfig::new([0x11; 32]).with_data_dir(&dir);
        let relay = relay_with(cfg.clone()).await;
        load_prices(&relay).await;
        let corrected = NSERB_HTML.replace(">163.1<", ">164.5<");
        let page = parse_nserb(&corrected).unwrap();
        assert_eq!(relay.ingest_prices(page).await, 1);
        for relay in [relay, relay_with(cfg).await] {
            let snap = relay.price_snapshot().await;
            assert_eq!(snap.current[1].min_tenths_cent, 1645);
            assert_eq!(snap.history.len(), 6);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
