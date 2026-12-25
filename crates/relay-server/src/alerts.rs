//! The alerts of each car (`AlertPush`): stored once, then announced.
//!
//! `alert_seq` is unique across restarts of the car, but starts at a random number after the car's
//! storage is erased, which may have been used before: a known number with other content is a new
//! alert. Every copy is answered, because the car sends an alert until it hears that it is stored.

use std::collections::{HashMap, VecDeque};

use rstart_proto::{AlertEvent, Packet, TelemetrySnapshot};
use serde::{Deserialize, Serialize};

use crate::clock::Now;
use crate::config::{decode_hex, decode_hex_array, encode_hex};
use crate::refuels::FillUp;
use crate::store::{Kind, Saved, Store};
use crate::RelayHandle;

/// Alerts kept per car. A copy of an older one would count as new. The file is rewritten once it has
/// as many rows to spare.
const KEPT_PER_CAR: usize = 10_000;
/// `AlertPush::age_s` value meaning "age unknown".
const AGE_UNKNOWN: u32 = u32::MAX;
/// An alert older than this (or of unknown age) is late, too old to act on: it is stored
/// and sent on the WebSocket but not pushed through APNs, and for a `Parked` alert its
/// position is kept but no climate reminder or walk-away timer is started.
pub(crate) const REPLAY_SIDE_EFFECT_MAX_AGE_S: u32 = 10 * 60;

/// The fields of an `AlertPush`.
pub(crate) struct CarAlert {
    pub(crate) seq: u32,
    pub(crate) boot_id: u16,
    pub(crate) age_s: u32,
    pub(crate) alert: AlertEvent,
    pub(crate) snapshot: TelemetrySnapshot,
}

/// When an alert of this age was raised, in Unix seconds. `None` when the relay cannot place it.
fn raised_at(age_s: u32, now: Now) -> Option<i64> {
    let known = age_s != AGE_UNKNOWN;
    let raised = now.unix - i64::from(age_s);
    (known && raised >= 0).then_some(raised)
}

impl CarAlert {
    /// When the car raised it, in Unix seconds. `None` when the relay cannot place it.
    pub(crate) fn raised(&self, now: Now) -> Option<i64> {
        raised_at(self.age_s, now)
    }

    /// The fill-up that it reports, if it is about one.
    pub(crate) fn fill_up(&self, now: Now) -> Option<FillUp> {
        let AlertEvent::RefuelDetected {
            pct_before_x2,
            pct_after_x2,
            location,
        } = self.alert
        else {
            return None;
        };
        Some(FillUp {
            alert_seq: self.seq,
            at: self.raised(now).unwrap_or(now.unix),
            pct_before_x2,
            pct_after_x2,
            place: location.map(Into::into),
        })
    }

    /// Too old to act on (see [`REPLAY_SIDE_EFFECT_MAX_AGE_S`]).
    pub(crate) fn is_late(&self) -> bool {
        self.age_s == AGE_UNKNOWN || self.age_s > REPLAY_SIDE_EFFECT_MAX_AGE_S
    }
}

/// One stored alert (`log_alerts.jsonl`), written once per new alert (by `alert_seq` and content).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertEntry {
    /// Hex device id.
    pub device_id: String,
    /// `(alert_epoch << 16) | n`, unique per device across reboots until its storage is erased.
    pub alert_seq: u32,
    /// Alert epoch (the device's `boot_id` field of `AlertPush`).
    pub boot_id: u16,
    /// Age at the first receipt (`u32::MAX` = unknown).
    pub age_s: u32,
    /// First receipt time, Unix seconds.
    pub received_unix: i64,
    /// When the car raised it: `received_unix − age_s`, `None` when the age is unknown.
    pub raised_unix: Option<u64>,
    /// Hex of the whole `AlertPush` packet encoding; decode with [`AlertEntry::decode`]. An alert
    /// with an unknown number keeps only its header and number.
    pub raw: String,
}

impl AlertEntry {
    fn new(device_id: &[u8; 8], sent: &CarAlert, now: Now) -> std::io::Result<Self> {
        let packet = Packet::AlertPush {
            alert_seq: sent.seq,
            boot_id: sent.boot_id,
            age_s: sent.age_s,
            alert: sent.alert,
            snapshot: sent.snapshot,
        };
        let header = (sent.seq, sent.boot_id, sent.age_s);
        Self::of(device_id, header, &packet, now)
    }

    /// The row for `packet`, whose sequence number, boot and age are `header`.
    fn of(
        device_id: &[u8; 8],
        (alert_seq, boot_id, age_s): (u32, u16, u32),
        packet: &Packet,
        now: Now,
    ) -> std::io::Result<Self> {
        let mut raw = [0; 256];
        let len = packet
            .encode(&mut raw)
            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        Ok(Self {
            device_id: encode_hex(device_id),
            alert_seq,
            boot_id,
            age_s,
            received_unix: now.unix,
            raised_unix: raised_at(age_s, now).map(|t| t as u64),
            raw: encode_hex(&raw[..len]),
        })
    }

    /// Decodes the stored alert and its snapshot.
    pub fn decode(&self) -> Option<(AlertEvent, TelemetrySnapshot)> {
        let bytes = decode_hex(&self.raw).ok()?;
        match Packet::decode(&bytes).ok()? {
            Packet::AlertPush {
                alert, snapshot, ..
            } => Some((alert, snapshot)),
            _ => None,
        }
    }
}

pub(crate) struct Alerts {
    store: Store,
    /// In the order they arrived.
    cars: HashMap<[u8; 8], VecDeque<Saved<AlertEntry>>>,
    /// How many rows the file has. Not all of them count any more.
    rows: usize,
    kept_per_car: usize,
}

impl Alerts {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let rows = store.load_saved::<AlertEntry>(Kind::LogAlerts)?;
        let mut alerts = Self {
            store,
            cars: HashMap::new(),
            rows: rows.len(),
            kept_per_car: KEPT_PER_CAR,
        };
        for alert in rows {
            if let Ok(device_id) = decode_hex_array::<8>(&alert.device_id) {
                alerts.hold(device_id, alert);
            }
        }
        alerts.compact(1);
        Ok(alerts)
    }

    /// The stored copy of this alert.
    pub(crate) fn find(&self, device_id: &[u8; 8], sent: &CarAlert) -> Option<&Saved<AlertEntry>> {
        self.cars
            .get(device_id)?
            .iter()
            .find(|a| a.alert_seq == sent.seq && a.decode() == Some((sent.alert, sent.snapshot)))
    }

    /// Stores a new alert. After an error it is not stored.
    pub(crate) fn store(
        &mut self,
        device_id: [u8; 8],
        sent: &CarAlert,
        now: Now,
    ) -> std::io::Result<&Saved<AlertEntry>> {
        let alert = AlertEntry::new(&device_id, sent, now)?;
        self.save(device_id, alert)
    }

    /// Stores what can be read of an alert with an unknown number, once. `packet` is a
    /// [`Packet::UnreadAlert`] with this `header`.
    pub(crate) fn store_unread(
        &mut self,
        device_id: [u8; 8],
        header: (u32, u16, u32),
        packet: &Packet,
        now: Now,
    ) -> std::io::Result<&Saved<AlertEntry>> {
        let alert = AlertEntry::of(&device_id, header, packet, now)?;
        // The number is the last byte of the encoding; a copy may differ in age.
        let number = &alert.raw[alert.raw.len() - 2..];
        let mut held = self.cars.get(&device_id).into_iter().flatten();
        let copy = held.position(|a| {
            a.alert_seq == header.0 && a.decode().is_none() && a.raw.ends_with(number)
        });
        if let Some(index) = copy {
            return Ok(&self.cars[&device_id][index]);
        }
        self.save(device_id, alert)
    }

    fn save(
        &mut self,
        device_id: [u8; 8],
        alert: AlertEntry,
    ) -> std::io::Result<&Saved<AlertEntry>> {
        let alert = self.store.save(Kind::LogAlerts, alert)?;
        self.rows += 1;
        self.hold(device_id, alert);
        self.compact(self.kept_per_car);
        let held = &self.cars[&device_id];
        Ok(&held[held.len() - 1])
    }

    fn hold(&mut self, device_id: [u8; 8], alert: Saved<AlertEntry>) {
        let held = self.cars.entry(device_id).or_default();
        held.push_back(alert);
        if held.len() > self.kept_per_car {
            held.pop_front();
        }
    }

    fn compact(&mut self, spare: usize) {
        let held = self.cars.values().flatten();
        self.rows = self.store.compact(Kind::LogAlerts, held, self.rows, spare);
    }
}

impl RelayHandle {
    /// The stored alerts of `device_id`, in the order they arrived. Only the newest 10,000 are kept.
    pub async fn log_alerts(&self, device_id: [u8; 8]) -> Vec<AlertEntry> {
        let st = self.state.read().await;
        let held = st.alerts.cars.get(&device_id).into_iter().flatten();
        held.map(|a| AlertEntry::clone(a)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{spawn_relay, RelayConfig};

    fn alert(age_s: u32) -> CarAlert {
        CarAlert {
            seq: 1,
            boot_id: 0,
            age_s,
            alert: AlertEvent::RemoteStartExpired,
            snapshot: TelemetrySnapshot::default(),
        }
    }

    #[test]
    fn replay_rule_boundaries() {
        assert!(!alert(0).is_late());
        assert!(!alert(REPLAY_SIDE_EFFECT_MAX_AGE_S).is_late());
        assert!(alert(REPLAY_SIDE_EFFECT_MAX_AGE_S + 1).is_late());
        assert!(alert(AGE_UNKNOWN).is_late());
    }

    #[test]
    fn an_alert_is_placed_by_its_age_when_that_can_be_right() {
        let mono = tokio::time::Instant::now();
        let raised = |age_s, unix| alert(age_s).raised(Now { unix, mono });
        assert_eq!(raised(60, 60), Some(0));
        assert_eq!(raised(61, 60), None, "before 1970");
        assert_eq!(raised(AGE_UNKNOWN, i64::MAX), None, "unknown");
    }

    #[test]
    fn a_stored_alert_says_when_the_car_raised_it() {
        let now = Now {
            unix: 1_000,
            mono: tokio::time::Instant::now(),
        };
        let stored = |age_s| AlertEntry::new(&[7; 8], &alert(age_s), now).unwrap();
        assert_eq!(stored(60).raised_unix, Some(940));
        assert_eq!(stored(AGE_UNKNOWN).raised_unix, None);
    }

    #[tokio::test]
    async fn an_alert_brings_its_snapshot_unless_the_one_held_is_newer() {
        const CAR: [u8; 8] = [7; 8];
        let cfg = RelayConfig::new([0x11; 32]).with_clock(|| 1_700_000_000);
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [9; 32]).await;

        for (seq, age_s, held, why) in [
            (1, AGE_UNKNOWN, 1, "nothing was held"),
            (2, 100, 2, "the time of the one held is unknown"),
            (3, AGE_UNKNOWN, 2, "it may be old"),
            (4, 101, 2, "it is older"),
            (5, 100, 5, "it is from the same second"),
            (6, 99, 6, "it is newer"),
        ] {
            let sent = Packet::AlertPush {
                alert_seq: seq,
                boot_id: 0,
                age_s,
                alert: AlertEvent::RemoteStartExpired,
                snapshot: TelemetrySnapshot {
                    // Tells the snapshots apart.
                    vbat_mv: seq as u16,
                    ..Default::default()
                },
            };
            relay.receive(CAR, sent).await;
            let snapshot = relay.shadow_state(CAR).await.unwrap().latest_snapshot;
            assert_eq!(snapshot.unwrap().vbat_mv, held, "alert {seq}: {why}");
        }
        relay.shutdown().await;
    }

    #[test]
    fn the_file_is_rewritten_when_enough_alerts_are_too_old() {
        let dir = std::env::temp_dir().join(format!("relay-alerts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let now = Now {
            unix: 1_000,
            mono: tokio::time::Instant::now(),
        };
        let numbered = |seq| CarAlert { seq, ..alert(0) };
        let mut alerts = Alerts {
            kept_per_car: 2,
            ..Alerts::load(store.clone()).unwrap()
        };
        alerts.store([8; 8], &numbered(1), now).unwrap();
        for (seq, rows) in [(1, 2), (2, 3), (3, 4), (4, 3), (5, 4), (6, 3)] {
            let stored = alerts.store([7; 8], &numbered(seq), now).unwrap();
            assert_eq!(stored.alert_seq, seq);
            assert_eq!(store.load(Kind::LogAlerts).unwrap().len(), rows, "{seq}");
        }

        let restarted = Alerts::load(store).unwrap();
        for alerts in [alerts, restarted] {
            assert!(alerts.find(&[8; 8], &numbered(1)).is_some());
            let known = (1..=6).filter(|seq| alerts.find(&[7; 8], &numbered(*seq)).is_some());
            assert_eq!(known.collect::<Vec<_>>(), [5, 6]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
