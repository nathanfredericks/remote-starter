//! Nova Scotia fuel price zones: hand-written point-in-polygon over `ns-price-zones.geojson`.
//!
//! Rules (see `data/README.md`): find every polygon containing the point (inside the outer ring
//! and outside every hole). If one of them has `"overlay": true` (area C), its zone wins;
//! otherwise any containing polygon's zone is used. A point just off a shoreline takes the nearest
//! zone. Any other point in no polygon is out of province.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde_json::Value;

const EMBEDDED_GEOJSON: &str = include_str!("../data/ns-price-zones.geojson");

/// Default repo-relative path of the zone file.
pub(crate) const DEFAULT_ZONES_PATH: &str = "crates/relay-server/data/ns-price-zones.geojson";

/// The polygons follow the shoreline to 65 to 90 m, so a waterfront can lie just outside them.
const SHORE_M: f64 = 150.0;

type Ring = Vec<(f64, f64)>;

struct ZonePolygon {
    zone: u8,
    overlay: bool,
    /// `[min_lon, min_lat, max_lon, max_lat]`
    bbox: [f64; 4],
    /// `rings[0]` is the outer ring, the rest are holes.
    rings: Vec<Ring>,
}

/// Parsed zone polygons with point lookup.
pub(crate) struct ZoneMap {
    polygons: Vec<ZonePolygon>,
}

fn ring_contains(ring: &Ring, lon: f64, lat: f64) -> bool {
    let mut inside = false;
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Metres from a point to the line from `a` to `b`, on a flat projection around the point.
fn metres_to_line(lon: f64, lat: f64, a: (f64, f64), b: (f64, f64)) -> f64 {
    const METRES_PER_DEGREE: f64 = 111_195.0;
    let flat = |(x, y): (f64, f64)| {
        let east = (x - lon) * lat.to_radians().cos();
        (east * METRES_PER_DEGREE, (y - lat) * METRES_PER_DEGREE)
    };
    let (a, b) = (flat(a), flat(b));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let along = (-(a.0 * dx + a.1 * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (a.0 + along * dx).hypot(a.1 + along * dy)
}

/// `true` around the land border, where a point in no polygon is in New Brunswick.
fn near_new_brunswick(lat: f64, lon: f64) -> bool {
    lat > 45.82 && lon < -64.02
}

fn parse_ring(v: &Value) -> Result<Ring, String> {
    v.as_array()
        .ok_or("ring is not an array")?
        .iter()
        .map(|p| {
            let a = p.as_array().ok_or("position is not an array")?;
            let lon = a.first().and_then(Value::as_f64).ok_or("bad longitude")?;
            let lat = a.get(1).and_then(Value::as_f64).ok_or("bad latitude")?;
            Ok((lon, lat))
        })
        .collect()
}

fn parse_polygon(
    coords: &Value,
    zone: u8,
    overlay: bool,
    out: &mut Vec<ZonePolygon>,
) -> Result<(), String> {
    let rings: Vec<Ring> = coords
        .as_array()
        .ok_or("polygon coordinates are not an array")?
        .iter()
        .map(parse_ring)
        .collect::<Result<_, _>>()?;
    let Some(outer) = rings.first() else {
        return Ok(());
    };
    let mut bbox = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for &(lon, lat) in outer {
        bbox[0] = bbox[0].min(lon);
        bbox[1] = bbox[1].min(lat);
        bbox[2] = bbox[2].max(lon);
        bbox[3] = bbox[3].max(lat);
    }
    out.push(ZonePolygon {
        zone,
        overlay,
        bbox,
        rings,
    });
    Ok(())
}

impl ZoneMap {
    /// Parses a GeoJSON `FeatureCollection` of `Polygon`/`MultiPolygon` zone features.
    fn from_geojson_str(s: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(s).map_err(|e| format!("zones geojson: {e}"))?;
        let features = v
            .get("features")
            .and_then(Value::as_array)
            .ok_or("zones geojson: missing features")?;
        let mut polygons = Vec::new();
        for f in features {
            let props = f.get("properties").ok_or("feature without properties")?;
            let zone = props
                .get("zone")
                .and_then(Value::as_u64)
                .filter(|z| (1..=6).contains(z))
                .ok_or("feature without zone 1..=6")? as u8;
            let overlay = props
                .get("overlay")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let geom = f.get("geometry").ok_or("feature without geometry")?;
            let coords = geom
                .get("coordinates")
                .ok_or("geometry without coordinates")?;
            match geom.get("type").and_then(Value::as_str) {
                Some("Polygon") => parse_polygon(coords, zone, overlay, &mut polygons)?,
                Some("MultiPolygon") => {
                    for poly in coords.as_array().ok_or("multipolygon is not an array")? {
                        parse_polygon(poly, zone, overlay, &mut polygons)?;
                    }
                }
                other => return Err(format!("unsupported geometry {other:?}")),
            }
        }
        if polygons.is_empty() {
            return Err("zones geojson has no polygons".into());
        }
        Ok(Self { polygons })
    }

    /// The zone map compiled into the binary.
    pub(crate) fn embedded() -> Arc<ZoneMap> {
        static CELL: OnceLock<Arc<ZoneMap>> = OnceLock::new();
        CELL.get_or_init(|| {
            Arc::new(
                Self::from_geojson_str(EMBEDDED_GEOJSON).expect("embedded zones geojson is valid"),
            )
        })
        .clone()
    }

    /// Loads zones from `path`, falling back to the embedded copy (with a log line) on failure.
    pub(crate) fn load_or_embedded(path: Option<&Path>) -> Arc<ZoneMap> {
        if let Some(p) = path {
            match std::fs::read_to_string(p)
                .map_err(|e| e.to_string())
                .and_then(|s| Self::from_geojson_str(&s))
            {
                Ok(z) => return Arc::new(z),
                Err(e) => eprintln!(
                    "relay zones: cannot use {} ({e}); using embedded copy",
                    p.display()
                ),
            }
        }
        Self::embedded()
    }

    /// Price zone (1..=6) for a WGS84 point, or `None` when out of province.
    fn zone_for(&self, lat: f64, lon: f64) -> Option<u8> {
        self.zone_containing(lat, lon).or_else(|| {
            let (metres, zone) = self.nearest_zone(lat, lon)?;
            (metres <= SHORE_M && !near_new_brunswick(lat, lon)).then_some(zone)
        })
    }

    /// Distance in metres to the nearest polygon edge, and that polygon's zone.
    fn nearest_zone(&self, lat: f64, lon: f64) -> Option<(f64, u8)> {
        let to_polygon = |p: &ZonePolygon| {
            let edges = p.rings.iter().flat_map(|r| r.windows(2));
            edges
                .map(|e| metres_to_line(lon, lat, e[0], e[1]))
                .fold(f64::MAX, f64::min)
        };
        self.polygons
            .iter()
            .map(|p| (to_polygon(p), p.zone))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn zone_containing(&self, lat: f64, lon: f64) -> Option<u8> {
        let mut found: Option<u8> = None;
        for p in &self.polygons {
            if lon < p.bbox[0] || lon > p.bbox[2] || lat < p.bbox[1] || lat > p.bbox[3] {
                continue;
            }
            if !ring_contains(&p.rings[0], lon, lat) {
                continue;
            }
            if p.rings[1..].iter().any(|h| ring_contains(h, lon, lat)) {
                continue;
            }
            if p.overlay {
                return Some(p.zone);
            }
            found.get_or_insert(p.zone);
        }
        found
    }

    /// Zone for a fix in degrees-times-1e7 units.
    pub(crate) fn zone_for_e7(&self, lat_e7: i32, lon_e7: i32) -> Option<u8> {
        self.zone_for(f64::from(lat_e7) / 1e7, f64::from(lon_e7) / 1e7)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_test_towns() {
        let z = ZoneMap::embedded();
        let towns: &[(&str, f64, f64, Option<u8>)] = &[
            ("Halifax", -63.575, 44.649, Some(1)),
            ("Windsor", -64.137, 44.990, Some(1)),
            ("Stewiacke", -63.348, 45.141, Some(1)),
            ("Wolfville", -64.364, 45.091, Some(2)),
            ("Kentville", -64.496, 45.077, Some(2)),
            ("Bridgewater", -64.519, 44.378, Some(2)),
            ("Middleton", -65.067, 44.942, Some(2)),
            ("Annapolis Royal", -65.517, 44.742, Some(3)),
            ("Digby", -65.759, 44.620, Some(3)),
            ("Yarmouth", -66.117, 43.837, Some(3)),
            ("Liverpool", -64.716, 44.039, Some(3)),
            ("Amherst", -64.212, 45.830, Some(4)),
            ("Truro", -63.279, 45.365, Some(5)),
            ("Tatamagouche", -63.306, 45.712, Some(5)),
            ("New Glasgow", -62.648, 45.586, Some(5)),
            ("Antigonish", -61.994, 45.623, Some(5)),
            ("Port Hawkesbury", -61.355, 45.617, Some(5)),
            ("Port Hastings", -61.403, 45.650, Some(5)),
            ("Sydney", -60.195, 46.136, Some(6)),
            ("Baddeck", -60.754, 46.100, Some(6)),
            ("Inverness", -61.293, 46.198, Some(6)),
            ("Arichat", -61.032, 45.511, Some(6)),
            ("Moncton", -64.778, 46.088, None),
        ];
        for (name, lon, lat, want) in towns {
            assert_eq!(z.zone_for(*lat, *lon), *want, "{name}");
        }
    }

    #[test]
    fn a_waterfront_just_outside_the_polygons_keeps_its_zone() {
        let z = ZoneMap::embedded();
        for (place, lat, lon, zone) in [
            ("Lunenburg waterfront", 44.3760, -64.3100, Some(2)),
            ("Halifax waterfront", 44.6476, -63.5680, Some(1)),
            ("Lunenburg harbour, 290 m out", 44.3730, -64.3100, None),
            (
                "New Brunswick, 120 m from the border",
                45.9083,
                -64.2215,
                None,
            ),
        ] {
            assert_eq!(z.zone_for(lat, lon), zone, "{place}");
        }
    }

    #[test]
    fn holes_and_overlay_rules() {
        let gj = r#"{"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"zone":1},"geometry":{"type":"Polygon","coordinates":
            [[[0,0],[10,0],[10,10],[0,10],[0,0]],[[4,4],[6,4],[6,6],[4,6],[4,4]]]}},
          {"type":"Feature","properties":{"zone":2,"overlay":true},"geometry":{"type":"MultiPolygon","coordinates":
            [[[[8,8],[9,8],[9,9],[8,9],[8,8]]]]}}]}"#;
        let z = ZoneMap::from_geojson_str(gj).unwrap();
        assert_eq!(z.zone_for(2.0, 2.0), Some(1));
        assert_eq!(z.zone_for(5.0, 5.0), None, "inside the hole");
        assert_eq!(z.zone_for(8.5, 8.5), Some(2), "overlay wins");
        assert_eq!(z.zone_for(20.0, 20.0), None);
    }
}
