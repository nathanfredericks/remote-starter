//! The remote runs of each car: the one in progress, which the car reports every minute, and those
//! that have ended.

use std::collections::HashMap;

use rstart_proto::{IdleOutcome, IdleRecord};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use utoipa::ToSchema;

use crate::clock::Now;
use crate::fuel::{Costs, Fuel};
use crate::prices::Pricing;
use crate::store::{Kind, Saved, Store};

/// The car reports a run every minute. One that it has not mentioned for this long is over, or
/// out of reach.
const SILENT_SECS: u64 = 90;

#[derive(Clone, Serialize, Deserialize, Debug, ToSchema)]
pub struct IdleSession {
    pub session_id: u64,
    /// Zero if an offline upload has no recoverable start time.
    pub start_unix: i64,
    /// True for unplaced sessions excluded from historical fuel accounting.
    #[serde(default)]
    pub timestamp_estimated: bool,
    pub duration_ms: u32,
    pub fuel_used_ml: Option<u32>,
    pub coverage_pct: u8,
    #[serde(with = "OutcomeName")]
    #[schema(value_type = String)]
    pub outcome: IdleOutcome,
    pub cost_millicents: Option<i64>,
    pub average_price_tenths_cent_per_l: Option<u32>,
}

/// How an [`IdleOutcome`] is called in the files and by the app.
#[derive(Serialize, Deserialize)]
#[serde(remote = "IdleOutcome", rename_all = "lowercase")]
enum OutcomeName {
    Running,
    Takeover,
    Stopped,
    Expired,
    Stalled,
    Fault,
    Aborted,
}

impl IdleSession {
    /// With what the fuel ledger says about it.
    pub(crate) fn with_cost(mut self, costs: &Costs) -> Self {
        if let Some(&(cost, price)) = costs.get(&self.session_id) {
            self.cost_millicents = cost;
            self.average_price_tenths_cent_per_l = price;
        }
        self
    }
}

/// A run, and what the gauge and the price of fuel were when it began.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Run {
    device: [u8; 8],
    pub(crate) session: IdleSession,
    pub(crate) gauge: Option<u8>,
    pub(crate) price: Option<u32>,
}

pub(crate) struct Runs {
    store: Store,
    /// When each run in progress began, by car and session id: its last record can come without it.
    starts: HashMap<([u8; 8], u64), i64>,
    ended: HashMap<[u8; 8], Vec<Saved<Run>>>,
    /// The run in progress, and when the car last mentioned it.
    live: HashMap<[u8; 8], (Instant, Run)>,
}

impl Runs {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let mut runs = Self {
            store: store.clone(),
            starts: HashMap::new(),
            ended: HashMap::new(),
            live: HashMap::new(),
        };
        // The start times come first, because a run that has ended takes its own away.
        for (device_id, session_id, start) in store.load_as(Kind::IdleAnchors)? {
            runs.starts.insert((device_id, session_id), start);
        }
        for run in store.load_saved(Kind::Idle)? {
            runs.hold(run);
        }
        Ok(runs)
    }

    /// The runs of a car that have ended, in the order their records arrived.
    pub(crate) fn ended(&self, device_id: &[u8; 8]) -> impl Iterator<Item = &Run> {
        self.ended
            .get(device_id)
            .into_iter()
            .flatten()
            .map(|r| &**r)
    }

    /// The run in progress, unless the car has been silent about it for too long.
    pub(crate) fn live(&self, device_id: &[u8; 8], now: Now) -> Option<&Run> {
        let (heard, run) = self.live.get(device_id)?;
        (!is_silent(*heard, now)).then_some(run)
    }

    /// Takes in what the car says about a run. Returns the stored run when it has ended. `fuel`
    /// gets the gauge reading, which can be the first one of this car.
    pub(crate) fn report(
        &mut self,
        device_id: [u8; 8],
        sent: &IdleRecord,
        now: Now,
        pricing: Pricing,
        fuel: &mut Fuel,
    ) -> std::io::Result<Option<&Saved<Run>>> {
        let (id, is_live) = (sent.session_id, sent.outcome == IdleOutcome::Running);
        let ended = self.ended.entry(device_id).or_default();
        if let Some(i) = ended.iter().position(|r| r.session.session_id == id) {
            let held = &ended[i].session;
            if held.outcome != IdleOutcome::Aborted || held.duration_ms >= sent.duration_ms {
                return Ok((!is_live).then(|| &self.ended[&device_id][i]));
            }
            // `cut_off` ended this run, but the car still knows more about it. The record held
            // counts until the new one is stored, or until the run counts as live again.
            self.starts.insert((device_id, id), held.start_unix);
        }
        if is_live && ended.iter().any(|r| r.session.session_id > id) {
            return Ok(None);
        }

        let start_unix = self.start_of(device_id, sent, now);
        let is_placed = start_unix > 0;
        let place = sent.start_fix.map(Into::into);
        let price = is_placed
            .then(|| pricing.cost(place.as_ref(), start_unix, 0))
            .and_then(|cost| cost.price_tenths_cent_per_l);
        if let Some(gauge) = sent.fuel_start_pct_x2.filter(|_| is_placed) {
            fuel.seed(device_id, gauge, start_unix, price);
        }
        let run = Run {
            device: device_id,
            session: session_of(sent, start_unix),
            gauge: sent.fuel_start_pct_x2,
            price,
        };
        if is_live {
            self.hold_live(run, now)?;
            return Ok(None);
        }
        self.end(run).map(Some)
    }

    /// Ends a run that the car, now heard again, no longer mentions.
    pub(crate) fn close_silent(&mut self, device_id: &[u8; 8], now: Now) -> std::io::Result<()> {
        let live = self.live.get(device_id);
        let Some((_, run)) = live.filter(|(heard, _)| is_silent(*heard, now)) else {
            return Ok(());
        };
        self.cut_off(run.clone())
    }

    /// Ends a run in progress without its final record. A module that resets during a run forgets
    /// it and never sends one, so the last values are kept as the record.
    fn cut_off(&mut self, mut run: Run) -> std::io::Result<()> {
        run.session.outcome = IdleOutcome::Aborted;
        self.end(run).map(drop)
    }

    /// When a run began, in Unix seconds. Zero when nobody knows: only the reports of a run in
    /// progress come at once. The record of one that has ended can arrive days later, after
    /// purchases that changed what the fuel is worth.
    fn start_of(&mut self, device_id: [u8; 8], sent: &IdleRecord, now: Now) -> i64 {
        let is_live = sent.outcome == IdleOutcome::Running;
        let key = (device_id, sent.session_id);
        let known = self.starts.get(&key).copied();
        let start = if sent.start_unix != 0 {
            sent.start_unix.into()
        } else if let Some(known) = known {
            known
        } else if is_live {
            (now.unix - i64::from(sent.duration_ms / 1000)).max(0)
        } else {
            0
        };
        if is_live && start > 0 && known != Some(start) {
            let row = (device_id, sent.session_id, start);
            let _ = self.store.append_logged(Kind::IdleAnchors, &row);
            self.starts.insert(key, start);
        }
        start
    }

    /// Keeps a report of the run in progress, unless a later one overtook it. The run before it is
    /// over then.
    fn hold_live(&mut self, run: Run, now: Now) -> std::io::Result<()> {
        let progress = |run: &Run| (run.session.session_id, run.session.duration_ms);
        let id = run.session.session_id;
        if let Some((_, held)) = self.live.get(&run.device) {
            if progress(held) > progress(&run) {
                return Ok(());
            }
            if held.session.session_id < id {
                self.cut_off(held.clone())?;
            }
        }
        let ended = self.ended.entry(run.device).or_default();
        ended.retain(|r| r.session.session_id != id);
        self.live.insert(run.device, (now.mono, run));
        Ok(())
    }

    /// Stores a run that has ended.
    fn end(&mut self, run: Run) -> std::io::Result<&Saved<Run>> {
        let device_id = run.device;
        let run = self.store.save(Kind::Idle, run)?;
        let id = run.session.session_id;
        let live = self.live.get(&device_id);
        if live.is_some_and(|(_, live)| live.session.session_id == id) {
            self.live.remove(&device_id);
        }
        Ok(self.hold(run))
    }

    /// Takes in a stored run. A later record of the same one counts instead of the one before,
    /// which came from `cut_off`.
    fn hold(&mut self, run: Saved<Run>) -> &Saved<Run> {
        let id = run.session.session_id;
        self.starts.remove(&(run.device, id));
        let ended = self.ended.entry(run.device).or_default();
        ended.retain(|r| r.session.session_id != id);
        ended.push(run);
        &ended[ended.len() - 1]
    }
}

fn is_silent(heard: Instant, now: Now) -> bool {
    (now.mono - heard).as_secs() >= SILENT_SECS
}

fn session_of(sent: &IdleRecord, start_unix: i64) -> IdleSession {
    IdleSession {
        session_id: sent.session_id,
        start_unix,
        timestamp_estimated: start_unix == 0,
        duration_ms: sent.duration_ms,
        fuel_used_ml: sent.fuel_used_ml,
        coverage_pct: sent.coverage_pct,
        outcome: sent.outcome,
        cost_millicents: None,
        average_price_tenths_cent_per_l: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::Effect;
    use crate::inventory::Confidence;
    use crate::{spawn_relay, RelayConfig, RelayHandle};
    use rstart_proto::{CommandOutcome, Packet, TelemetrySnapshot};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    const CAR: [u8; 8] = [1; 8];

    const ENDED: IdleRecord = IdleRecord {
        session_id: 10,
        start_unix: 0,
        duration_ms: 20_000,
        fuel_used_ml: Some(100),
        coverage_pct: 100,
        fuel_start_pct_x2: Some(40),
        start_fix: None,
        outcome: IdleOutcome::Stopped,
    };

    /// A report of a run in progress.
    const RUNNING: IdleRecord = IdleRecord {
        session_id: 7,
        start_unix: 1_700_000_000,
        duration_ms: 720_000,
        fuel_used_ml: Some(150),
        outcome: IdleOutcome::Running,
        ..ENDED
    };

    /// What the car sends when it has nothing to say.
    const KEEPALIVE: Packet = Packet::Keepalive {
        vbat_mv: 12_600,
        state: 0,
    };

    fn data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("relay-runs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    async fn open(dir: &Path, unix: i64) -> RelayHandle {
        let cfg = RelayConfig::new([11; 32])
            .with_data_dir(dir)
            .with_clock(move || unix);
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [2; 32]).await;
        relay
    }

    /// How each run that has ended did so, and how long it lasted.
    async fn listed(relay: &RelayHandle) -> Vec<(IdleOutcome, u32)> {
        let runs = relay.idle_sessions(CAR).await.into_iter();
        runs.map(|r| (r.outcome, r.duration_ms)).collect()
    }

    /// The run in progress, by its session id, and how long it has lasted.
    async fn in_progress(relay: &RelayHandle) -> Option<(u64, u32)> {
        let run = relay.fuel_inventory(CAR).await.active;
        run.map(|r| (r.session_id, r.duration_ms))
    }

    /// Whether the car gets an answer to what it says about a run.
    async fn is_answered(relay: &RelayHandle, sent: IdleRecord) -> bool {
        let mut st = relay.state.write().await;
        let effects = st.packet(CAR, Packet::IdlePush(sent), relay.now());
        matches!(effects[..], [Effect::Answer(_)])
    }

    #[tokio::test]
    async fn the_rows_in_the_file_keep_their_names() {
        const NAMES: [(&str, IdleOutcome); 7] = [
            ("running", IdleOutcome::Running),
            ("takeover", IdleOutcome::Takeover),
            ("stopped", IdleOutcome::Stopped),
            ("expired", IdleOutcome::Expired),
            ("stalled", IdleOutcome::Stalled),
            ("fault", IdleOutcome::Fault),
            ("aborted", IdleOutcome::Aborted),
        ];
        let rows: Vec<_> = (1..)
            .zip(NAMES)
            .map(|(id, (name, _))| {
                format!(
                    r#"{{"device":[1,1,1,1,1,1,1,1],"gauge":40,"price":null,"session":{{"average_price_tenths_cent_per_l":null,"cost_millicents":null,"coverage_pct":100,"duration_ms":20000,"fuel_used_ml":100,"outcome":"{name}","session_id":{id},"start_unix":1700000000,"timestamp_estimated":false}}}}"#
                )
            })
            .collect();
        let dir = data_dir("names");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("idle.jsonl"), rows.join("\n") + "\n").unwrap();

        let relay = open(&dir, 1_700_001_000).await;
        let outcomes = NAMES.map(|(_, outcome)| (outcome, 20_000));
        assert_eq!(listed(&relay).await, outcomes);
        let st = relay.state.read().await;
        let held = st.runs.ended(&CAR);
        let written: Vec<_> = held.map(|run| serde_json::json!(run).to_string()).collect();
        assert_eq!(written, rows);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn offline_sessions_use_device_or_saved_live_time_and_never_bill_at_receipt() {
        let dir = data_dir("clock");
        for pass in 0..3 {
            let relay = open(&dir, 1_700_000_000 + pass * 86_400).await;
            let mut settings = relay.settings(CAR).await.unwrap();
            settings.manual_price_tenths_cent = Some(1500);
            relay.put_settings(CAR, settings).await.unwrap();
            if pass == 0 {
                assert!(is_answered(&relay, ENDED).await);
                assert!(relay.fuel_history(CAR).await.is_empty());
                for (session_id, start_unix) in [(11, 0), (12, 1_700_000_010)] {
                    let live = IdleRecord {
                        session_id,
                        start_unix,
                        outcome: IdleOutcome::Running,
                        ..ENDED
                    };
                    assert!(!is_answered(&relay, live).await);
                }
            } else {
                if pass == 1 {
                    for (session_id, start_unix, duration_ms) in
                        [(11, 0, 30_000), (12, 1_700_000_020, 20_000)]
                    {
                        let ended = IdleRecord {
                            session_id,
                            start_unix,
                            duration_ms,
                            ..ENDED
                        };
                        assert!(is_answered(&relay, ended).await);
                    }
                }
                let rows = relay.idle_sessions(CAR).await;
                assert_eq!(rows.len(), 3);
                assert!(rows[0].timestamp_estimated);
                assert_eq!(rows[0].start_unix, 0);
                assert_eq!(rows[0].cost_millicents, None);
                assert_eq!(rows[0].average_price_tenths_cent_per_l, None);
                assert_eq!(rows[1].start_unix, 1_699_999_980);
                assert_eq!(rows[2].start_unix, 1_700_000_020);
                assert_eq!(rows[1].cost_millicents, Some(15_000));
                let tank = relay.fuel_inventory(CAR).await;
                assert_eq!(tank.litres_ml, Some(10_020));
                assert_eq!(tank.confidence, Confidence::Uncertain);
                let mut old = serde_json::json!(rows[1]);
                old.as_object_mut().unwrap().remove("timestamp_estimated");
                assert!(
                    !serde_json::from_value::<IdleSession>(old)
                        .unwrap()
                        .timestamp_estimated
                );
            }
            relay.shutdown().await;
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The module forgets a run when it resets, so it never sends that run's final record.
    #[tokio::test]
    async fn a_run_cut_off_by_a_module_reset_is_kept() {
        let dir = data_dir("reset");
        let now = 1_700_001_000;

        let relay = open(&dir, now).await;
        tokio::time::pause();
        assert!(!is_answered(&relay, RUNNING).await);
        tokio::time::advance(Duration::from_secs(89)).await;
        relay.receive(CAR, KEEPALIVE).await;
        assert!(relay.idle_sessions(CAR).await.is_empty());

        tokio::time::advance(Duration::from_secs(1)).await;
        relay.receive(CAR, KEEPALIVE).await;
        let relay = open(&dir, now).await;
        let kept = &relay.idle_sessions(CAR).await[0];
        assert_eq!(kept.outcome, IdleOutcome::Aborted);
        assert_eq!(
            (kept.start_unix, kept.duration_ms),
            (1_700_000_000, 720_000)
        );
        assert_eq!(relay.fuel_inventory(CAR).await.litres_ml, Some(10_070));

        // The car was only out of reach: what it still knows of the run counts instead.
        let later = |duration_ms, outcome| IdleRecord {
            start_unix: 0,
            duration_ms,
            fuel_used_ml: Some(200),
            outcome,
            ..RUNNING
        };
        assert!(!is_answered(&relay, later(780_000, IdleOutcome::Running)).await);
        assert!(relay.idle_sessions(CAR).await.is_empty());
        assert!(relay.fuel_inventory(CAR).await.active.is_some());
        assert!(is_answered(&relay, later(800_000, IdleOutcome::Stopped)).await);
        assert!(!is_answered(&relay, later(780_000, IdleOutcome::Running)).await);
        for relay in [relay, open(&dir, now).await] {
            let sessions = relay.idle_sessions(CAR).await;
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].outcome, IdleOutcome::Stopped);
            assert_eq!(sessions[0].start_unix, 1_700_000_000);
            assert_eq!(sessions[0].fuel_used_ml, Some(200));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Not only once the car sends something: it can be out of reach.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_the_car_no_longer_mentions_is_not_in_progress() {
        let dir = data_dir("silent");
        let relay = open(&dir, 1_700_001_000).await;
        // A copy of a report counts as a mention too.
        for _copy in 0..2 {
            tokio::time::advance(Duration::from_secs(60)).await;
            relay.receive(CAR, Packet::IdlePush(RUNNING)).await;
        }
        tokio::time::advance(Duration::from_secs(89)).await;
        assert_eq!(in_progress(&relay).await, Some((7, 720_000)));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(in_progress(&relay).await, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_cut_off_run_that_cannot_be_stored_is_stored_later() {
        let next = IdleRecord {
            session_id: 8,
            ..RUNNING
        };
        for heard in [KEEPALIVE, Packet::IdlePush(next)] {
            let dir = data_dir("later");
            let relay = open(&dir, 1_700_001_000).await;
            relay.receive(CAR, Packet::IdlePush(RUNNING)).await;
            tokio::time::advance(Duration::from_secs(90)).await;
            let file = dir.join("idle.jsonl");
            std::fs::create_dir(&file).unwrap();
            relay.receive(CAR, heard).await;
            assert!(listed(&relay).await.is_empty(), "{heard:?}");
            std::fs::remove_dir(&file).unwrap();
            relay.receive(CAR, heard).await;
            let runs = listed(&relay).await;
            assert_eq!(runs, [(IdleOutcome::Aborted, 720_000)], "{heard:?}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn a_report_that_later_ones_overtook_changes_nothing() {
        let dir = data_dir("overtaken");
        let relay = open(&dir, 1_700_001_000).await;
        let report = async |session_id, duration_ms, outcome| {
            let sent = IdleRecord {
                session_id,
                duration_ms,
                outcome,
                ..RUNNING
            };
            relay.receive(CAR, Packet::IdlePush(sent)).await;
        };
        report(7, 120_000, IdleOutcome::Running).await;
        report(7, 60_000, IdleOutcome::Running).await;
        assert_eq!(in_progress(&relay).await, Some((7, 120_000)));

        report(7, 180_000, IdleOutcome::Stopped).await;
        report(8, 60_000, IdleOutcome::Stopped).await;
        report(6, 60_000, IdleOutcome::Running).await;
        assert_eq!(in_progress(&relay).await, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The car reports a run every minute.
    #[tokio::test]
    async fn the_start_of_a_run_is_written_once() {
        let dir = data_dir("start");
        let relay = open(&dir, 1_700_001_000).await;
        for duration_ms in [60_000, 120_000, 180_000] {
            let sent = IdleRecord {
                duration_ms,
                ..RUNNING
            };
            relay.receive(CAR, Packet::IdlePush(sent)).await;
        }
        let starts = std::fs::read_to_string(dir.join("idle_anchors.jsonl")).unwrap();
        assert_eq!(starts.lines().count(), 1, "{starts}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_run_gets_its_start_once_the_relay_knows_the_time() {
        let clock = Arc::new(AtomicI64::new(0));
        let relay_clock = clock.clone();
        let cfg = RelayConfig::new([11; 32]).with_clock(move || relay_clock.load(Ordering::SeqCst));
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [2; 32]).await;
        for (unix, duration_ms, start_unix) in
            [(0, 60_000, 0), (1_700_000_120, 120_000, 1_700_000_000)]
        {
            clock.store(unix, Ordering::SeqCst);
            let sent = IdleRecord {
                start_unix: 0,
                duration_ms,
                ..RUNNING
            };
            relay.receive(CAR, Packet::IdlePush(sent)).await;
            let run = relay.fuel_inventory(CAR).await.active.unwrap();
            assert_eq!(run.start_unix, start_unix);
        }
    }

    /// The owner can start again before the relay has noticed the reset.
    #[tokio::test(start_paused = true)]
    async fn a_run_cut_off_by_a_module_reset_is_kept_when_the_next_one_begins() {
        for silent_s in [40, 100] {
            let dir = data_dir("next");
            let relay = open(&dir, 1_700_001_000).await;
            relay.receive(CAR, Packet::IdlePush(RUNNING)).await;
            tokio::time::advance(Duration::from_secs(silent_s)).await;
            let next = IdleRecord {
                session_id: 8,
                ..RUNNING
            };
            relay.receive(CAR, Packet::IdlePush(next)).await;
            assert_eq!(in_progress(&relay).await, Some((8, 720_000)));
            for relay in [relay, open(&dir, 1_700_001_000).await] {
                let runs = listed(&relay).await;
                assert_eq!(runs, [(IdleOutcome::Aborted, 720_000)], "{silent_s} s");
                let tank = relay.fuel_inventory(CAR).await;
                assert_eq!(tank.litres_ml, Some(10_070), "{silent_s} s");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The car was out of reach, so its run was taken to be cut off. Reports that were on their
    /// way arrive later.
    #[tokio::test(start_paused = true)]
    async fn late_reports_do_not_lose_a_run_that_was_taken_to_be_cut_off() {
        let dir = data_dir("late");
        let relay = open(&dir, 1_700_001_000).await;
        let report = async |session_id, duration_ms| {
            let sent = IdleRecord {
                session_id,
                duration_ms,
                ..RUNNING
            };
            relay.receive(CAR, Packet::IdlePush(sent)).await;
        };
        report(7, 720_000).await;
        tokio::time::advance(Duration::from_secs(90)).await;
        relay.receive(CAR, KEEPALIVE).await;
        report(7, 660_000).await;
        assert_eq!(listed(&relay).await, [(IdleOutcome::Aborted, 720_000)]);
        report(7, 780_000).await;
        assert!(listed(&relay).await.is_empty(), "it goes on");

        report(8, 1_000).await;
        assert_eq!(listed(&relay).await, [(IdleOutcome::Aborted, 780_000)]);
        report(7, 840_000).await;
        assert_eq!(listed(&relay).await, [(IdleOutcome::Aborted, 780_000)]);
        assert_eq!(in_progress(&relay).await, Some((8, 1_000)));

        // The same once the later run has ended too.
        tokio::time::advance(Duration::from_secs(90)).await;
        relay.receive(CAR, KEEPALIVE).await;
        report(7, 840_000).await;
        for relay in [relay, open(&dir, 1_700_001_000).await] {
            let both = [
                (IdleOutcome::Aborted, 780_000),
                (IdleOutcome::Aborted, 1_000),
            ];
            assert_eq!(listed(&relay).await, both);
            assert_eq!(in_progress(&relay).await, None);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The first packet after the silence can be the next report of the same run.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_goes_on_after_a_silence_is_not_cut_off() {
        let dir = data_dir("goes-on");
        let relay = open(&dir, 1_700_001_000).await;
        relay.receive(CAR, Packet::IdlePush(RUNNING)).await;
        tokio::time::advance(Duration::from_secs(100)).await;
        let next = IdleRecord {
            duration_ms: 820_000,
            ..RUNNING
        };
        relay.receive(CAR, Packet::IdlePush(next)).await;
        assert_eq!(in_progress(&relay).await, Some((7, 820_000)));
        // Nor is it in the file, which a relay that starts now reads.
        let relay = open(&dir, 1_700_001_000).await;
        assert!(listed(&relay).await.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Without its record, the app would show no run at all until the car sends it again.
    #[tokio::test]
    async fn a_cut_off_run_is_listed_until_its_longer_record_is_stored() {
        let dir = data_dir("longer");
        let relay = open(&dir, 1_700_000_000).await;
        let cut_off = IdleRecord {
            outcome: IdleOutcome::Aborted,
            ..ENDED
        };
        let longer = IdleRecord {
            duration_ms: 30_000,
            ..ENDED
        };
        assert!(is_answered(&relay, cut_off).await);

        let (file, aside) = (dir.join("idle.jsonl"), dir.join("aside"));
        std::fs::rename(&file, &aside).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(!is_answered(&relay, longer).await);
        assert_eq!(listed(&relay).await, [(IdleOutcome::Aborted, 20_000)]);

        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&aside, &file).unwrap();
        assert!(is_answered(&relay, longer).await);
        assert_eq!(listed(&relay).await, [(IdleOutcome::Stopped, 30_000)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn failed_append_withholds_ack_and_earlier_event_supersedes_opening() {
        let dir = data_dir("retry");
        let relay = open(&dir, 1_700_000_000).await;
        let result = Packet::CommandResult {
            req_id: 0,
            outcome: CommandOutcome::Confirmed,
            snapshot: TelemetrySnapshot {
                fuel_pct_x2: 50,
                ..Default::default()
            },
        };
        relay.receive(CAR, result).await;
        let ended = IdleRecord {
            start_unix: 1_699_999_900,
            ..ENDED
        };
        let path = dir.join("idle.jsonl");
        std::fs::create_dir(&path).unwrap();
        assert!(!is_answered(&relay, ended).await);
        assert!(relay.idle_sessions(CAR).await.is_empty());
        std::fs::remove_dir(path).unwrap();
        assert!(is_answered(&relay, ended).await);
        let history = relay.fuel_history(CAR).await;
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].balance_ml, Some(10_220));
        let tank = relay.fuel_inventory(CAR).await;
        assert_eq!(tank.litres_ml, Some(10_120));
        assert_eq!(tank.value_millicents, None);
        let live = IdleRecord {
            outcome: IdleOutcome::Running,
            ..ended
        };
        assert!(!is_answered(&relay, live).await);
        assert!(relay.fuel_inventory(CAR).await.active.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
