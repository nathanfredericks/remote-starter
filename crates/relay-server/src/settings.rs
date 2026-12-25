//! Per-device user settings (climate reminder, walk-away reminder, manual price) and oil changes.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::config::{decode_hex_array, encode_hex};
use crate::edit_error::EditError;
use crate::store::{Kind, Store};

/// Home point for the park-time climate reminder.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Home {
    /// Latitude in degrees.
    pub lat: f64,
    /// Longitude in degrees.
    pub lon: f64,
}

/// Park-time climate reminder settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ClimateSettings {
    /// Master switch.
    #[serde(default)]
    pub enabled: bool,
    /// Notify with heat advice when tomorrow's low is below this (whole degrees Celsius).
    #[serde(default = "default_heat_below_c")]
    pub heat_below_c: i16,
    /// Notify with A/C advice when tomorrow's high is above this (whole degrees Celsius).
    #[serde(default = "default_ac_above_c")]
    pub ac_above_c: i16,
    /// Also notify on days that need neither.
    #[serde(default)]
    pub notify_mild_days: bool,
    /// Home point; reminders are sent only when parking near it.
    #[serde(default)]
    pub home: Option<Home>,
    /// Home radius in metres (50..=1000).
    #[serde(default = "default_home_radius_m")]
    pub home_radius_m: u16,
}

fn default_heat_below_c() -> i16 {
    -5
}
fn default_ac_above_c() -> i16 {
    25
}
fn default_home_radius_m() -> u16 {
    150
}
fn default_unlocked_reminder_min() -> Option<u8> {
    Some(5)
}

impl Default for ClimateSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            heat_below_c: default_heat_below_c(),
            ac_above_c: default_ac_above_c(),
            notify_mild_days: false,
            home: None,
            home_radius_m: default_home_radius_m(),
        }
    }
}

/// All per-device settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Settings {
    /// Park-time climate reminder.
    #[serde(default)]
    pub climate: ClimateSettings,
    /// Minutes after parking to remind about an unlocked car: `3`, `5`, `10`, or `null` for off. Omitted in a
    /// PUT body it is off too, because clients that leave out empty values could not send off otherwise; a device
    /// that never saved still reads the default of 5.
    #[serde(default)]
    pub unlocked_reminder_min: Option<u8>,
    /// Manual price in tenths of a cent per litre, used out of province or without a zone price.
    #[serde(default)]
    pub manual_price_tenths_cent: Option<u32>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            climate: ClimateSettings::default(),
            unlocked_reminder_min: default_unlocked_reminder_min(),
            manual_price_tenths_cent: None,
        }
    }
}

impl Settings {
    /// Validates every bound; the error text is returned to the API client.
    pub(crate) fn validate(&self) -> Result<(), String> {
        let c = &self.climate;
        if !(-40..=20).contains(&c.heat_below_c) {
            return Err("climate.heat_below_c must be -40..=20".into());
        }
        if !(10..=45).contains(&c.ac_above_c) {
            return Err("climate.ac_above_c must be 10..=45".into());
        }
        if c.heat_below_c >= c.ac_above_c {
            return Err("climate.heat_below_c must be below climate.ac_above_c".into());
        }
        if !(50..=1000).contains(&c.home_radius_m) {
            return Err("climate.home_radius_m must be 50..=1000".into());
        }
        if let Some(h) = c.home {
            if !(h.lat.is_finite() && h.lon.is_finite())
                || !(-90.0..=90.0).contains(&h.lat)
                || !(-180.0..=180.0).contains(&h.lon)
            {
                return Err(
                    "climate.home must be a valid lat (-90..90) and lon (-180..180)".into(),
                );
            }
        }
        if let Some(m) = self.unlocked_reminder_min {
            if !matches!(m, 3 | 5 | 10) {
                return Err("unlocked_reminder_min must be 3, 5, 10 or null".into());
            }
        }
        if let Some(p) = self.manual_price_tenths_cent {
            if !(500..=5000).contains(&p) {
                return Err(
                    "manual_price_tenths_cent must be 500..=5000 (50.0 to 500.0 cents per litre)"
                        .into(),
                );
            }
        }
        Ok(())
    }
}

/// Per-device maintenance / oil-change service tracking record.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceRecord {
    /// Odometer reading in kilometers at the most recent logged oil change.
    pub last_oil_change_km: Option<u32>,
    /// Configured oil-change service interval in kilometers.
    pub oil_interval_km: u32,
}

/// Refuses numbers that would leave the oil change reminder always on, or silent for years. The
/// fixed limits are those of the app's form; `car_km` is the car's last odometer reading.
fn check_oil_change(
    odometer_km: u32,
    interval_km: Option<u32>,
    car_km: Option<u32>,
) -> Result<(), String> {
    if interval_km.is_some_and(|km| !(1..=100_000).contains(&km)) {
        return Err("interval_km must be 1..=100000".to_string());
    }
    // The car may have been driven since.
    let highest = car_km.map_or(2_000_000, |km| km.saturating_add(1_000).min(2_000_000));
    if odometer_km > highest {
        return Err(format!("odometer_km must be at most {highest}"));
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct SettingsRecord {
    device_id: String,
    settings: Settings,
    updated_unix: i64,
}

#[derive(Serialize, Deserialize)]
struct MaintenanceStored {
    device_id: String,
    #[serde(flatten)]
    record: MaintenanceRecord,
    updated_unix: i64,
}

/// The settings and the last oil change of each car.
pub(crate) struct SettingsBook {
    store: Store,
    settings: HashMap<[u8; 8], Settings>,
    maintenance: HashMap<[u8; 8], MaintenanceRecord>,
}

impl SettingsBook {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let mut settings = HashMap::new();
        for s in store.load_as::<SettingsRecord>(Kind::Settings)? {
            if let (Ok(id), Ok(())) = (decode_hex_array::<8>(&s.device_id), s.settings.validate()) {
                settings.insert(id, s.settings);
            }
        }
        let mut maintenance = HashMap::new();
        for m in store.load_as::<MaintenanceStored>(Kind::Maintenance)? {
            if let Ok(id) = decode_hex_array::<8>(&m.device_id) {
                maintenance.insert(id, m.record);
            }
        }
        Ok(Self {
            store,
            settings,
            maintenance,
        })
    }

    /// The settings of a car, the defaults when it never saved any.
    pub(crate) fn of(&self, device_id: &[u8; 8]) -> Settings {
        self.settings.get(device_id).cloned().unwrap_or_default()
    }

    pub(crate) fn put(
        &mut self,
        device_id: [u8; 8],
        settings: Settings,
        now: i64,
    ) -> std::io::Result<()> {
        self.store.append_logged(
            Kind::Settings,
            &SettingsRecord {
                device_id: encode_hex(&device_id),
                settings: settings.clone(),
                updated_unix: now,
            },
        )?;
        self.settings.insert(device_id, settings);
        Ok(())
    }

    /// Gives a car without a logged oil change its service interval.
    pub(crate) fn register(&mut self, device_id: [u8; 8], oil_interval_km: u32) {
        self.maintenance
            .entry(device_id)
            .or_insert(MaintenanceRecord {
                last_oil_change_km: None,
                oil_interval_km,
            });
    }

    pub(crate) fn maintenance(&self, device_id: &[u8; 8]) -> Option<MaintenanceRecord> {
        self.maintenance.get(device_id).copied()
    }

    /// Logs an oil change at `odometer_km`. Without `interval_km` the service interval stays.
    pub(crate) fn log_oil_change(
        &mut self,
        device_id: [u8; 8],
        odometer_km: u32,
        interval_km: Option<u32>,
        car_km: Option<u32>,
        now: i64,
    ) -> Result<(), EditError> {
        let held = self
            .maintenance
            .get_mut(&device_id)
            .ok_or(EditError::UnknownDevice)?;
        check_oil_change(odometer_km, interval_km, car_km).map_err(EditError::Invalid)?;
        let record = MaintenanceRecord {
            last_oil_change_km: Some(odometer_km),
            oil_interval_km: interval_km.unwrap_or(held.oil_interval_km),
        };
        self.store.append_logged(
            Kind::Maintenance,
            &MaintenanceStored {
                device_id: encode_hex(&device_id),
                record,
                updated_unix: now,
            },
        )?;
        *held = record;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_bounds() {
        let s = Settings::default();
        assert_eq!(s.unlocked_reminder_min, Some(5));
        assert_eq!(s.climate.home_radius_m, 150);
        assert!(s.validate().is_ok());

        // An omitted reminder is off, like an explicit null; every other field takes its default.
        let parsed: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(
            parsed,
            Settings {
                unlocked_reminder_min: None,
                ..s.clone()
            }
        );
        let off: Settings = serde_json::from_str(r#"{"unlocked_reminder_min":null}"#).unwrap();
        assert_eq!(off.unlocked_reminder_min, None);

        // Settings with a field that is not known still load.
        let old: Settings =
            serde_json::from_str(r#"{"run_minutes":20,"unlocked_reminder_min":5}"#).unwrap();
        assert_eq!(old, s);
        let mut bad = s.clone();
        bad.climate.home_radius_m = 49;
        assert!(bad.validate().is_err());
        bad.climate.home_radius_m = 1001;
        assert!(bad.validate().is_err());
        let mut bad = s.clone();
        bad.unlocked_reminder_min = Some(4);
        assert!(bad.validate().is_err());
        let mut bad = s.clone();
        bad.manual_price_tenths_cent = Some(10);
        assert!(bad.validate().is_err());
        let mut bad = s.clone();
        bad.climate.heat_below_c = 30;
        assert!(bad.validate().is_err());
        let mut bad = s;
        bad.climate.home = Some(Home {
            lat: 91.0,
            lon: 0.0,
        });
        assert!(bad.validate().is_err());
    }
}
