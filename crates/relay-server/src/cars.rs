//! The registered cars, and what was heard last from each. In memory only.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;

use rstart_proto::{Packet, TelemetryBatch, TelemetrySnapshot, UNKNOWN_ODOMETER_KM};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::clock::Now;
use crate::commands::Waiting;
use crate::link::Link;
use crate::records::Fix;

/// Bounded FIFO deduplication set preventing unbounded memory growth.
struct BoundedDedupSet {
    set: HashSet<u32>,
    order: VecDeque<u32>,
    max_len: usize,
}

impl BoundedDedupSet {
    fn new(max_len: usize) -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
            max_len: max_len.max(1),
        }
    }

    fn insert(&mut self, seq: u32) -> bool {
        if !self.set.insert(seq) {
            return false;
        }
        self.order.push_back(seq);
        if self.order.len() > self.max_len {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        true
    }
}

/// Latest shadow state maintained by the relay for a registered vehicle.
#[derive(Clone, Debug)]
pub struct DeviceShadow {
    /// Unique 8-byte vehicle controller identifier.
    pub device_id: [u8; 8],
    /// Monotonic timestamp of the most recent authenticated datagram.
    pub last_seen: Option<Instant>,
    /// Starter battery voltage (mV) from the most recent `Keepalive` packet.
    pub last_keepalive_vbat_mv: Option<u16>,
    /// Compact controller state discriminant from the most recent `Keepalive` packet.
    pub last_keepalive_state: Option<u8>,
    /// Most recent [`TelemetrySnapshot`] received via telemetry, alerts, or command results.
    pub latest_snapshot: Option<TelemetrySnapshot>,
    /// Count of unique `TelemetryPush` batches accepted.
    pub telemetry_batches_received: u64,
    /// Count of duplicate `TelemetryPush` batches ignored.
    pub duplicate_batches_ignored: u64,
    /// Count of unique `AlertPush` events accepted.
    pub alerts_received: u64,
}

impl DeviceShadow {
    fn new(device_id: [u8; 8]) -> Self {
        Self {
            device_id,
            last_seen: None,
            last_keepalive_vbat_mv: None,
            last_keepalive_state: None,
            latest_snapshot: None,
            telemetry_batches_received: 0,
            duplicate_batches_ignored: 0,
            alerts_received: 0,
        }
    }

    /// The car's last odometer reading, if it is known.
    pub(crate) fn odometer_km(&self) -> Option<u32> {
        let km = self.latest_snapshot?.odometer_km;
        (km != UNKNOWN_ODOMETER_KM).then_some(km)
    }
}

/// What was heard last from one car. A snapshot or a place can come late, and then counts only if
/// nothing newer is held.
pub(crate) struct Live {
    pub(crate) shadow: DeviceShadow,
    /// When the car took the snapshot of `shadow` (Unix seconds). `None` when that is not known.
    snapshot_unix: Option<i64>,
    /// Last known parked position.
    pub(crate) fix: Option<Fix>,
    /// When the car took the last `fix` that came late (Unix seconds). A live one has no time of
    /// its own, because it comes with a snapshot.
    fix_unix: Option<i64>,
}

impl Live {
    fn new(device_id: [u8; 8]) -> Self {
        Self {
            shadow: DeviceShadow::new(device_id),
            snapshot_unix: None,
            fix: None,
            fix_unix: None,
        }
    }

    fn hold(&mut self, snapshot: TelemetrySnapshot, unix: Option<i64>) {
        self.shadow.latest_snapshot = Some(snapshot);
        self.snapshot_unix = unix;
    }

    /// A snapshot that the car took just now. It counts even when the relay's clock has gone back.
    pub(crate) fn set(&mut self, snapshot: TelemetrySnapshot, now: Now) {
        self.hold(snapshot, Some(now.unix));
    }

    /// Parked cars send keepalives far more often than snapshots, so a keepalive has the freshest
    /// battery voltage.
    pub(crate) fn keepalive(&mut self, vbat_mv: u16, state: u8) {
        self.shadow.last_keepalive_vbat_mv = Some(vbat_mv);
        self.shadow.last_keepalive_state = Some(state);
        if let Some(snapshot) = &mut self.shadow.latest_snapshot {
            snapshot.vbat_mv = vbat_mv;
        }
    }

    /// The snapshot of an alert. Of unknown age, it only fills a gap. Returns whether it counts.
    pub(crate) fn offer(&mut self, snapshot: TelemetrySnapshot, raised: Option<i64>) -> bool {
        let counts = match raised {
            Some(raised) => self.snapshot_unix.is_none_or(|held| raised >= held),
            None => self.shadow.latest_snapshot.is_none(),
        };
        if counts {
            self.hold(snapshot, raised);
        }
        counts
    }

    /// The snapshot of a log record. Returns whether it counts.
    pub(crate) fn offer_logged(&mut self, snapshot: TelemetrySnapshot, unix: i64) -> bool {
        let counts = self.snapshot_unix.is_none_or(|held| unix > held);
        if counts {
            self.hold(snapshot, Some(unix));
        }
        counts
    }

    /// A place that comes late. `same_age_counts`: also when it is as old as what is held.
    pub(crate) fn offer_fix(&mut self, fix: Fix, unix: i64, same_age_counts: bool) {
        let held = self.snapshot_unix.max(self.fix_unix);
        if held.is_none_or(|held| unix > held || (same_age_counts && unix == held)) {
            self.fix = Some(fix);
            self.fix_unix = Some(unix);
        }
    }
}

pub(crate) struct Car {
    /// The public key that its handshakes prove.
    key: [u8; 32],
    pub(crate) link: Link,
    seen_batch_seqs: BoundedDedupSet,
    pub(crate) live: Live,
    /// Bumped after every handshake and every frame from this car, except challenge answers.
    pub(crate) activity: watch::Sender<u64>,
    pub(crate) waiting: Waiting,
}

impl Car {
    /// Reads a frame. Only this proves that the car is there.
    pub(crate) fn open(&mut self, frame: &[u8], from: SocketAddr, now: Now) -> Option<Packet> {
        let shadow = &mut self.live.shadow;
        let packet = self.link.open(&shadow.device_id, frame, from)?;
        shadow.last_seen = Some(now.mono);
        Some(packet)
    }

    /// Takes in live telemetry, unless it is a copy. Returns whether it is new.
    pub(crate) fn take_batch(&mut self, batch: &TelemetryBatch, now: Now) -> bool {
        if !self.seen_batch_seqs.insert(batch.batch_seq) {
            self.live.shadow.duplicate_batches_ignored += 1;
            return false;
        }
        self.live.shadow.telemetry_batches_received += 1;
        if let Some(newest) = batch.as_slice().last() {
            self.live.set(*newest, now);
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct Cars {
    cars: HashMap<[u8; 8], Car>,
    last_req_id: u32,
}

impl Cars {
    /// `batches_known`: among how many of its last telemetry batches a copy is recognised.
    pub(crate) fn register(&mut self, device_id: [u8; 8], key: [u8; 32], batches_known: usize) {
        let car = Car {
            key,
            link: Link::default(),
            seen_batch_seqs: BoundedDedupSet::new(batches_known),
            live: Live::new(device_id),
            activity: watch::Sender::new(0),
            waiting: Waiting::default(),
        };
        self.cars.insert(device_id, car);
    }

    pub(crate) fn contains(&self, device_id: &[u8; 8]) -> bool {
        self.cars.contains_key(device_id)
    }

    pub(crate) fn get(&self, device_id: &[u8; 8]) -> Option<&Car> {
        self.cars.get(device_id)
    }

    pub(crate) fn get_mut(&mut self, device_id: &[u8; 8]) -> Option<&mut Car> {
        self.cars.get_mut(device_id)
    }

    /// The car that proves this public key in a handshake.
    pub(crate) fn with_key(&self, key: &[u8; 32]) -> Option<[u8; 8]> {
        let mut cars = self.cars.iter();
        cars.find(|(_, car)| car.key == *key).map(|(&id, _)| id)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&[u8; 8], &Car)> {
        self.cars.iter()
    }

    /// A new request id. It is never 0.
    pub(crate) fn next_req_id(&mut self) -> u32 {
        self.last_req_id = self.last_req_id.wrapping_add(1).max(1);
        self.last_req_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::parse_nserb;
    use crate::{spawn_relay, RelayConfig, RelayHandle};
    use rstart_proto::{
        AlertEvent, GpsFix, LocationReport, LogBody, LogChunk, LogRecord, Packet, ParkSource,
    };
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    const CAR: [u8; 8] = [7; 8];
    const HALIFAX: GpsFix = GpsFix {
        lat_e7: 446_476_000,
        lon_e7: -635_806_000,
        accuracy_m: 5,
        age_s: 0,
    };
    /// In another price zone than Halifax.
    const BRIDGEWATER: GpsFix = GpsFix {
        lat_e7: 443_780_000,
        lon_e7: -645_190_000,
        accuracy_m: 5,
        age_s: 0,
    };

    /// A relay with a car, and the clock that it goes by.
    async fn start(now: i64) -> (RelayHandle, Arc<AtomicI64>) {
        let clock = Arc::new(AtomicI64::new(now));
        let relay_clock = clock.clone();
        let cfg =
            RelayConfig::new([0x11; 32]).with_clock(move || relay_clock.load(Ordering::SeqCst));
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [9; 32]).await;
        (relay, clock)
    }

    /// Snapshots are told apart by their number.
    fn snapshot(number: u16) -> TelemetrySnapshot {
        TelemetrySnapshot {
            vbat_mv: number,
            ..Default::default()
        }
    }

    fn parked_at(place: GpsFix) -> TelemetrySnapshot {
        TelemetrySnapshot {
            location: LocationReport::ParkedFix {
                lat_e7: place.lat_e7,
                lon_e7: place.lon_e7,
                acc_m: place.accuracy_m,
                age_min: 0,
            },
            ..Default::default()
        }
    }

    fn telemetry(batch_seq: u32, snapshot: TelemetrySnapshot) -> Packet {
        let mut batch = TelemetryBatch::new(batch_seq);
        batch.push(snapshot);
        Packet::TelemetryPush(batch)
    }

    fn live(number: u16) -> Packet {
        telemetry(number.into(), snapshot(number))
    }

    /// Log records that the car wrote `age_s` seconds ago.
    fn log_chunk(first_seq: u32, age_s: u32, bodies: &[LogBody]) -> Packet {
        let mono_now_s = 1_000;
        let mut chunk = LogChunk::new(1, mono_now_s, first_seq - 1);
        for (seq, &body) in (first_seq..).zip(bodies) {
            let record = LogRecord {
                seq,
                boot_id: 1,
                mono_s: mono_now_s - age_s,
                body,
            };
            chunk.push(&record).unwrap();
        }
        Packet::LogPush(chunk)
    }

    fn logged(number: u16, age_s: u32) -> Packet {
        log_chunk(number.into(), age_s, &[LogBody::Telem(snapshot(number))])
    }

    #[test]
    fn a_keepalive_has_the_freshest_voltage() {
        let mut live = Live::new(CAR);
        live.keepalive(1, 1);
        assert_eq!(live.shadow.latest_snapshot, None);
        live.hold(snapshot(2), Some(100));
        live.keepalive(3, 4);
        assert_eq!(live.shadow.latest_snapshot, Some(snapshot(3)));
        assert_eq!(live.shadow.last_keepalive_vbat_mv, Some(3));
        assert_eq!(live.shadow.last_keepalive_state, Some(4));
    }

    #[tokio::test]
    async fn live_telemetry_always_counts_and_a_log_record_only_when_it_is_newer() {
        let (relay, clock) = start(0).await;

        for (now, sent, held, why) in [
            (200, logged(1, 150), 1, "nothing was held"),
            (100, live(2), 2, "it is newer"),
            (100, live(3), 3, "it is from the same second"),
            (99, live(4), 4, "only the relay's clock has gone back"),
            (200, logged(5, 102), 4, "it is older"),
            (200, logged(6, 101), 4, "it is from the same second"),
            (200, logged(7, 100), 7, "it is newer"),
        ] {
            clock.store(now, Ordering::SeqCst);
            relay.receive(CAR, sent).await;
            let shadow = relay.shadow_state(CAR).await.unwrap();
            assert_eq!(shadow.latest_snapshot, Some(snapshot(held)), "{why}");
        }
        relay.shutdown().await;
    }

    /// The price of fuel shows which place is held.
    #[tokio::test]
    async fn a_place_counts_when_it_is_live_or_newer_than_what_is_held() {
        const HELD: i64 = 1_800_000_000;
        let park = Packet::AlertPush {
            alert_seq: 1,
            boot_id: 1,
            age_s: 0,
            alert: AlertEvent::Parked {
                source: ParkSource::GearPark,
                last_fix: Some(BRIDGEWATER),
                fuel_pct_x2: 100,
                odometer_km: 1000,
            },
            snapshot: snapshot(1),
        };
        let telem = LogBody::Telem(snapshot(1));
        let fix = LogBody::Fix(BRIDGEWATER);
        for (sent, counts, why) in [
            (park, true, "a park on time"),
            (telemetry(2, parked_at(BRIDGEWATER)), true, "live telemetry"),
            (log_chunk(1, 99, &[fix]), true, "newer than what is held"),
            (log_chunk(1, 100, &[fix]), false, "as old as what is held"),
            (
                log_chunk(1, 99, &[telem, fix]),
                false,
                "as old as the snapshot with it",
            ),
        ] {
            let (relay, clock) = start(HELD).await;
            let page = include_str!("../tests/fixtures/nserb-sample.html");
            relay.ingest_prices(parse_nserb(page).unwrap()).await;
            relay.receive(CAR, telemetry(1, parked_at(HALIFAX))).await;
            clock.store(HELD + 100, Ordering::SeqCst);
            relay.receive(CAR, sent).await;
            let price = relay
                .fuel_inventory(CAR)
                .await
                .current_price_tenths_cent_per_l;
            assert_eq!(price, Some(if counts { 1631 } else { 1624 }), "{why}");
            relay.shutdown().await;
        }
    }

    #[test]
    fn a_place_that_comes_late_counts_unless_a_newer_place_or_snapshot_is_held() {
        let place = |accuracy_m| Fix {
            lat_e7: 446_476_000,
            lon_e7: -635_806_000,
            accuracy_m,
            age_s: 0,
        };
        let newest_held: [fn(&mut Live, Fix); 2] = [
            |live, _| live.hold(snapshot(1), Some(100)),
            |live, fix| {
                live.hold(snapshot(1), Some(50));
                live.offer_fix(fix, 100, false);
            },
        ];
        for hold in newest_held {
            for (unix, same_age_counts, counts) in [
                (99, true, false),
                (100, false, false),
                (100, true, true),
                (101, false, true),
            ] {
                let mut live = Live::new(CAR);
                hold(&mut live, place(1));
                live.offer_fix(place(2), unix, same_age_counts);
                assert_eq!(live.fix == Some(place(2)), counts, "{unix}");
            }
        }
    }
}
