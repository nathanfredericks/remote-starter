//! What the tests of more than one module share.

extern crate std;

use std::cell::Cell;
use std::rc::Rc;
use std::vec::Vec;

use embassy_futures::yield_now;
use rstart_proto::{
    AlertEvent, CommandOutcome, DistanceQuality, FuelMethod, GpsFix, LogAck, LogBody, LogStream,
    Packet, TripRecord, ValidityFlags,
};

use crate::clock::BOOT_BASE_MS;
use crate::config::IgnitionConfig;
use crate::hal::{
    BootRecord, Clock, Csprng, EngineView, HalError, InputSnapshot, OtaStorage, OutputMask,
    RelayOutputs, SelfTestFailure,
};
use crate::ignition::{FobCommand, IgnitionState, IgnitionSupervisor, FOB_START_HOLDOFF_MS};
use crate::storage::{LogSeqState, LogSeqStore, PersistentState, StateStore, TripQueue, TripStore};

const HIST_CAP: usize = 4096;

pub(crate) struct MockRelays {
    mask: OutputMask,
    pub(crate) fail_next: bool,
    pub(crate) reset_count: u32,
    pub(crate) self_test_result: Result<(), SelfTestFailure>,
    pub(crate) self_test_calls: u32,
    /// Injected time for the history (set by [`Rig::advance`]).
    now: u64,
    /// Every mask written (and every KILL, as `NONE`), with the time of the write.
    hist: [(u64, OutputMask); HIST_CAP],
    pub(crate) hist_len: usize,
    /// Time START last left the outputs (write or KILL).
    start_off_at: Option<u64>,
    /// Time a fob output last left the outputs (write or KILL).
    fob_off_at: Option<u64>,
    /// Time the fob output now on was turned on.
    fob_on_at: Option<u64>,
}

impl MockRelays {
    const fn new() -> Self {
        Self {
            mask: OutputMask::NONE,
            fail_next: false,
            reset_count: 0,
            self_test_result: Ok(()),
            self_test_calls: 0,
            now: 0,
            hist: [(0, OutputMask::NONE); HIST_CAP],
            hist_len: 0,
            start_off_at: None,
            fob_off_at: None,
            fob_on_at: None,
        }
    }
    /// The fob rules, checked on every change of the outputs independently of the
    /// supervisor's own invariant check: at most one fob output, never with START, not
    /// within `FOB_START_HOLDOFF_MS` of START dropping, and a fob output turning on only
    /// `fob_gap_ms` after the last one was released.
    fn check_fob_rules(&mut self, next: OutputMask) {
        let fob = next & OutputMask::FOB;
        let prev_fob = self.mask & OutputMask::FOB;
        assert!(
            fob.bits().count_ones() <= 1,
            "two fob outputs at {}: {next:?}",
            self.now
        );
        if fob != OutputMask::NONE {
            assert!(
                !next.contains(OutputMask::START),
                "fob output with START at {}: {next:?}",
                self.now
            );
            assert!(
                !self.mask.contains(OutputMask::START),
                "fob output in the write that drops START at {}",
                self.now
            );
            if let Some(t) = self.start_off_at {
                assert!(
                    self.now - t >= FOB_START_HOLDOFF_MS,
                    "fob output {} ms after START dropped",
                    self.now - t
                );
            }
            if prev_fob == OutputMask::NONE {
                if let Some(t) = self.fob_off_at {
                    let gap = IgnitionConfig::default_config().fob_gap_ms;
                    assert!(
                        self.now - t >= gap,
                        "fob output {} ms after the last release",
                        self.now - t
                    );
                }
            }
        }
        if self.mask.contains(OutputMask::START) && !next.contains(OutputMask::START) {
            self.start_off_at = Some(self.now);
        }
        if prev_fob != OutputMask::NONE && !next.contains(prev_fob) {
            self.fob_off_at = Some(self.now);
            self.fob_on_at = None;
        }
        if fob != OutputMask::NONE && !self.mask.contains(fob) {
            self.fob_on_at = Some(self.now);
        }
        self.check_fob_max_on();
    }

    /// No fob output stays on longer than `fob_press_ms` plus one tick.
    fn check_fob_max_on(&self) {
        if let Some(t) = self.fob_on_at {
            let max = IgnitionConfig::default_config().fob_press_ms + TICK;
            assert!(
                self.now - t <= max,
                "fob output on for {} ms at {}",
                self.now - t,
                self.now
            );
        }
    }
    fn record(&mut self, mask: OutputMask) {
        assert!(self.hist_len < HIST_CAP, "mask history full");
        self.hist[self.hist_len] = (self.now, mask);
        self.hist_len += 1;
    }
    pub(crate) fn history(&self) -> &[(u64, OutputMask)] {
        &self.hist[..self.hist_len]
    }
    /// `true` if any mask ever written satisfies `pred`.
    pub(crate) fn ever(&self, pred: impl Fn(OutputMask) -> bool) -> bool {
        self.history().iter().any(|(_, m)| pred(*m))
    }
}

impl RelayOutputs for MockRelays {
    async fn set_outputs(&mut self, mask: OutputMask) -> Result<(), HalError> {
        mask.validate_invariants()?;
        if self.fail_next {
            self.fail_next = false;
            return Err(HalError::BusFault);
        }
        self.check_fob_rules(mask);
        self.mask = mask;
        self.record(mask);
        Ok(())
    }
    async fn force_hardware_reset(&mut self) {
        self.check_fob_rules(OutputMask::NONE);
        self.mask = OutputMask::NONE;
        self.reset_count += 1;
        self.record(OutputMask::NONE);
    }
    fn hold_reset(&mut self, _hold: bool) {}
    async fn probe(&mut self) -> Result<(), HalError> {
        Ok(())
    }
    async fn fail_safe_self_test(&mut self) -> Result<(), SelfTestFailure> {
        self.self_test_calls += 1;
        self.self_test_result
    }
    fn is_aux_on(&self) -> bool {
        false
    }
    async fn set_aux_power(&mut self, _on: bool) -> Result<(), HalError> {
        Ok(())
    }
}

// ---- Ignition rig: a supervisor, a mock relay board and simulated car inputs ---------

/// What the engine bus gives once the receiver is dead.
pub(crate) const DEAD_BUS: EngineView = EngineView {
    rpm: None,
    speed_kmh: None,
    last_hs_rx_ms: None,
    last_listen_ms: None,
    gear_is_park: None,
    key_off: false,
};

/// Supervisory tick used by the rig (ms). Every timing in the default config is a
/// multiple of it, so stage times can be asserted exactly.
pub(crate) const TICK: u64 = 10;

pub(crate) struct Rig {
    pub(crate) now: u64,
    pub(crate) relays: MockRelays,
    pub(crate) sup: IgnitionSupervisor,
    pub(crate) inp: InputSnapshot,
    pub(crate) eng: EngineView,
    /// Forces `START_SENSE`; `None` makes it follow the START output as on the car.
    pub(crate) start_override: Option<bool>,
    /// Expander probes fail: `expander_ok` is false.
    pub(crate) expander_fail: bool,
    pub(crate) alerts: [Option<AlertEvent>; 64],
    pub(crate) n_alerts: usize,
}

impl Rig {
    pub(crate) fn new() -> Self {
        Self::with_config(IgnitionConfig::default_config())
    }

    pub(crate) fn with_config(cfg: IgnitionConfig) -> Self {
        Self {
            now: 1_000,
            relays: MockRelays::new(),
            sup: IgnitionSupervisor::with_config(cfg),
            inp: InputSnapshot {
                brake: false,
                start_sense: false,
                expander_ok: true,
                vbat_mv: 12_600,
            },
            eng: EngineView {
                rpm: None,
                speed_kmh: Some(0),
                last_hs_rx_ms: None,
                last_listen_ms: None,
                gear_is_park: None,
                key_off: false,
            },
            start_override: None,
            expander_fail: false,
            alerts: [None; 64],
            n_alerts: 0,
        }
    }

    pub(crate) fn cfg(&self) -> IgnitionConfig {
        *self.sup.config()
    }

    pub(crate) fn advance(&mut self, ms: u64) {
        self.now += ms;
        self.relays.now = self.now;
    }

    pub(crate) fn mask(&self) -> OutputMask {
        self.relays.mask
    }

    pub(crate) fn state(&self) -> IgnitionState {
        self.sup.state()
    }

    fn inputs(&self) -> InputSnapshot {
        let mut i = self.inp;
        i.start_sense = self
            .start_override
            .unwrap_or(self.relays.mask.contains(OutputMask::START));
        if self.expander_fail {
            i.expander_ok = false;
        }
        i
    }

    fn note(&mut self, alert: Option<AlertEvent>) {
        if let Some(a) = alert {
            assert!(self.n_alerts < self.alerts.len(), "alert log full");
            self.alerts[self.n_alerts] = Some(a);
            self.n_alerts += 1;
        }
    }

    pub(crate) fn alert_count(&self, alert: AlertEvent) -> usize {
        self.alerts[..self.n_alerts]
            .iter()
            .filter(|a| **a == Some(alert))
            .count()
    }

    pub(crate) fn clear_alerts(&mut self) {
        self.n_alerts = 0;
    }

    pub(crate) async fn poll(&mut self) -> Option<AlertEvent> {
        let i = self.inputs();
        let a = self.sup.poll(self.now, i, self.eng, &mut self.relays).await;
        self.note(a);
        // Every tick: the outputs as written obey the fob rules.
        self.relays.check_fob_max_on();
        let m = self.relays.mask;
        let fob = m & OutputMask::FOB;
        assert!(
            fob.bits().count_ones() <= 1,
            "two fob outputs at {}: {m:?}",
            self.now
        );
        assert!(
            fob == OutputMask::NONE || !m.contains(OutputMask::START),
            "fob output with START at {}: {m:?}",
            self.now
        );
        a
    }

    /// Sends a fob command as the dispatcher would (trunk with the rig's engine view).
    pub(crate) async fn fob(&mut self, cmd: FobCommand) -> CommandOutcome {
        self.advance(0);
        let now = self.now;
        match cmd {
            FobCommand::Trunk => {
                let eng = self.eng;
                self.sup
                    .request_trunk_release(now, eng, &mut self.relays)
                    .await
            }
            _ => self.sup.request_fob(now, cmd, &mut self.relays).await,
        }
    }

    /// The (time, output) of every fob press written since history index `from`.
    pub(crate) fn presses_since(&self, from: usize) -> std::vec::Vec<(u64, OutputMask)> {
        let h = self.relays.history();
        let mut out = std::vec::Vec::new();
        let mut prev = if from == 0 {
            OutputMask::NONE
        } else {
            h[from - 1].1
        };
        for &(t, m) in &h[from..] {
            let fob = m & OutputMask::FOB;
            if fob != OutputMask::NONE && !prev.contains(fob) {
                out.push((t, fob));
            }
            prev = m;
        }
        out
    }

    /// Advances one tick and polls.
    pub(crate) async fn tick(&mut self) -> Option<AlertEvent> {
        self.advance(TICK);
        self.poll().await
    }

    pub(crate) async fn run_for(&mut self, ms: u64) {
        for _ in 0..ms / TICK {
            self.tick().await;
        }
    }

    /// Ticks until `pred` holds after a poll; returns the time it first held.
    pub(crate) async fn run_until(&mut self, max_ms: u64, pred: impl Fn(&Rig) -> bool) -> u64 {
        for _ in 0..=max_ms / TICK {
            self.tick().await;
            if pred(self) {
                return self.now;
            }
        }
        panic!(
            "condition not reached in {max_ms} ms (state {:?}, mask {:?})",
            self.sup.state(),
            self.relays.mask
        );
    }

    pub(crate) async fn request(&mut self, run_s: u16) -> CommandOutcome {
        let (inp, eng) = (self.inp, self.eng);
        self.sup
            .request_start_with_fuel(self.now, inp, eng, false, Some(200), run_s)
    }

    /// Requests a start and expects the sequence to begin.
    pub(crate) async fn begin(&mut self, run_s: u16) {
        assert_eq!(self.request(run_s).await, CommandOutcome::Confirmed);
    }

    // Staging helpers: continue an already-begun start up to a stage.

    async fn continue_to_wake_wait(&mut self) -> u64 {
        self.run_until(30_000, |r| {
            matches!(r.state(), IgnitionState::WakeWait { .. })
        })
        .await
    }

    pub(crate) async fn continue_to_cranking(&mut self) -> u64 {
        self.continue_to_wake_wait().await;
        self.eng.rpm = Some(0);
        self.run_until(5_000, |r| {
            matches!(r.state(), IgnitionState::Cranking { .. })
        })
        .await
    }

    pub(crate) async fn continue_to_running(&mut self) -> u64 {
        self.continue_to_cranking().await;
        self.eng.rpm = Some(900);
        self.run_until(10_000, |r| {
            matches!(r.state(), IgnitionState::RemoteRunning { .. })
        })
        .await
    }

    pub(crate) async fn drive_to_wake_wait(&mut self, run_s: u16) -> u64 {
        self.begin(run_s).await;
        self.continue_to_wake_wait().await
    }

    pub(crate) async fn drive_to_cranking(&mut self, run_s: u16) -> u64 {
        self.begin(run_s).await;
        self.continue_to_cranking().await
    }

    /// Drives a fresh begun start to the named stage (engine never starts on its own,
    /// except for `PostCrank` and `RemoteRunning`).
    pub(crate) async fn drive_to_stage(&mut self, stage: &str) {
        self.begin(900).await;
        match stage {
            "SelfTest" => {}
            "AwakeCheck" => {
                self.run_until(1_000, |r| {
                    matches!(r.state(), IgnitionState::AwakeCheck { .. })
                })
                .await;
            }
            "MasterCheck" => {
                self.run_until(10_000, |r| {
                    matches!(r.state(), IgnitionState::MasterCheck { .. })
                })
                .await;
            }
            "Bypass" => {
                self.run_until(20_000, |r| {
                    matches!(r.state(), IgnitionState::Bypass { .. })
                })
                .await;
            }
            "WakeWait" => {
                self.continue_to_wake_wait().await;
            }
            "Cranking" => {
                self.continue_to_cranking().await;
            }
            "PostCrank" => {
                self.continue_to_cranking().await;
                self.eng.rpm = Some(900);
                self.tick().await;
                assert!(matches!(self.state(), IgnitionState::PostCrank { .. }));
            }
            "RemoteRunning" => {
                self.continue_to_running().await;
            }
            other => panic!("unknown stage {other}"),
        }
    }
}

/// Takes no real time: whoever sleeps moves the time on by 1 ms whenever it is polled, so that a
/// short sleep ends in the middle of a longer one.
#[derive(Clone)]
pub(crate) struct TestClock(Rc<Cell<u64>>);

impl Default for TestClock {
    fn default() -> Self {
        Self(Rc::new(Cell::new(BOOT_BASE_MS)))
    }
}

impl TestClock {
    /// Something holds the CPU for `ms`.
    pub(crate) fn advance(&self, ms: u64) {
        self.0.set(self.0.get() + ms);
    }
}

impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }

    async fn sleep_ms(&self, ms: u64) {
        let end_ms = self.now_ms() + ms;
        while self.now_ms() < end_ms {
            // A real timer is never ready at once either.
            yield_now().await;
            if self.now_ms() < end_ms {
                self.advance(1);
            }
        }
    }
}

pub(crate) struct MockRng(pub(crate) u8);

impl Csprng for MockRng {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for b in dest.iter_mut() {
            self.0 = self.0.wrapping_add(17);
            *b = self.0;
        }
    }
}

/// Update storage whose next operations can be made to fail.
#[derive(Default)]
pub(crate) struct FakeStorage {
    pub(crate) image: Vec<u8>,
    pub(crate) staged: bool,
    /// The running image waits for its confirmation.
    pub(crate) unconfirmed: bool,
    /// Its boots before this one.
    pub(crate) earlier_boots: u8,
    /// The bootloader could not start the selected image and took this one.
    pub(crate) fell_back: bool,
    pub(crate) rolled_back: bool,
    /// Flash errors still to come.
    pub(crate) failures: u32,
}

impl FakeStorage {
    pub(crate) fn after_update() -> Self {
        Self {
            unconfirmed: true,
            ..Self::default()
        }
    }

    fn flash(&mut self) -> Result<(), HalError> {
        if self.failures > 0 {
            self.failures -= 1;
            return Err(HalError::StorageError);
        }
        Ok(())
    }
}

impl OtaStorage for FakeStorage {
    async fn begin(&mut self, _image_size: u32) -> Result<(), HalError> {
        self.flash()?;
        self.image.clear();
        self.staged = false;
        Ok(())
    }
    async fn write_chunk(&mut self, offset: u32, data: &[u8]) -> Result<(), HalError> {
        self.flash()?;
        assert_eq!(offset as usize, self.image.len());
        self.image.extend_from_slice(data);
        Ok(())
    }
    async fn read_back(&mut self, offset: u32, out: &mut [u8]) -> Result<(), HalError> {
        self.flash()?;
        let start = offset as usize;
        out.copy_from_slice(&self.image[start..start + out.len()]);
        Ok(())
    }
    async fn finalize_and_stage(&mut self) -> Result<(), HalError> {
        self.flash()?;
        self.staged = true;
        Ok(())
    }
    async fn mark_boot_valid(&mut self) -> Result<(), HalError> {
        self.flash()?;
        self.unconfirmed = false;
        self.fell_back = false;
        self.staged = false;
        Ok(())
    }
    async fn note_boot(&mut self) -> Result<BootRecord, HalError> {
        self.flash()?;
        Ok(if self.fell_back {
            BootRecord::FellBack
        } else if self.unconfirmed {
            BootRecord::Unconfirmed {
                boots: self.earlier_boots + 1,
            }
        } else {
            BootRecord::Confirmed
        })
    }
    async fn rollback(&mut self) -> Result<(), HalError> {
        self.flash()?;
        self.rolled_back = true;
        Ok(())
    }
}

pub(crate) fn fix(lat_e7: i32, lon_e7: i32) -> GpsFix {
    GpsFix {
        lat_e7,
        lon_e7,
        accuracy_m: 5,
        age_s: 0,
    }
}

pub(crate) fn trip(id: u32) -> TripRecord {
    TripRecord {
        trip_id: id,
        start_unix: 1_800_000_000 + id,
        end_unix: 0,
        duration_s: 600 + id,
        start_fix: Some(fix(449_000_000, -635_000_000)),
        end_fix: if id.is_multiple_of(2) {
            None
        } else {
            Some(fix(-1, 2))
        },
        odo_start_km: 100,
        odo_end_km: 0,
        distance_m: 12_345,
        distance_quality: DistanceQuality::Legacy,
        fuel_used_ml: 999,
        fuel_method: FuelMethod::Estimate,
        fuel_start_pct_x2: 0xFF,
        fuel_end_pct_x2: 20,
        max_speed_kmh: 130,
    }
}

/// In-memory [`StateStore`].
#[derive(Default)]
pub(crate) struct InMemoryStateStore {
    state: PersistentState,
    trips: TripQueue,
    log_seq: LogSeqState,
    /// When `true`, [`StateStore::save`] fails with [`HalError::StorageError`].
    pub(crate) fail_writes: bool,
}

impl InMemoryStateStore {
    /// Creates a new [`InMemoryStateStore`] initialized with `initial`.
    pub(crate) const fn new(initial: PersistentState) -> Self {
        Self {
            state: initial,
            trips: TripQueue::new(),
            log_seq: LogSeqState {
                seq_ceiling: 0,
                history_gap: false,
            },
            fail_writes: false,
        }
    }
}

impl StateStore for InMemoryStateStore {
    async fn load(&mut self) -> Result<PersistentState, HalError> {
        Ok(self.state)
    }

    async fn save(&mut self, state: &PersistentState) -> Result<(), HalError> {
        if self.fail_writes {
            return Err(HalError::StorageError);
        }
        self.state = *state;
        Ok(())
    }
}

impl TripStore for InMemoryStateStore {
    async fn load_trips(&mut self) -> Result<TripQueue, HalError> {
        Ok(self.trips.clone())
    }

    async fn save_trips(&mut self, queue: &TripQueue) -> Result<(), HalError> {
        if self.fail_writes {
            return Err(HalError::StorageError);
        }
        self.trips = queue.clone();
        Ok(())
    }
}

impl LogSeqStore for InMemoryStateStore {
    async fn load_log_seq(&mut self) -> Result<LogSeqState, HalError> {
        Ok(self.log_seq)
    }

    async fn save_log_seq(&mut self, state: &LogSeqState) -> Result<(), HalError> {
        if self.fail_writes {
            return Err(HalError::StorageError);
        }
        self.log_seq = *state;
        Ok(())
    }
}

/// Relay log ingest with the relay-server rules: `prev == cursor` stores; `prev <
/// cursor` stores nothing and re-acks; `prev > cursor` stores with `gap_hint`; an
/// alert is always acked and stored once.
#[derive(Default)]
pub(crate) struct Relay {
    pub(crate) cursor: u32,
    pub(crate) records: Vec<(u32, bool)>,
    pub(crate) alerts: Vec<u32>,
}

impl Relay {
    pub(crate) fn handle(&mut self, p: &Packet) -> Option<Packet> {
        match p {
            Packet::LogPush(c) => {
                let mut gap_hint = false;
                if !c.is_empty() && c.prev_last_seq >= self.cursor {
                    gap_hint = c.prev_last_seq > self.cursor;
                    for r in c.records() {
                        let flag = matches!(r.body, LogBody::Telem(s) if s.flags & ValidityFlags::HISTORY_GAP != 0);
                        self.records.push((r.seq, flag));
                    }
                    self.cursor = c.last_seq();
                }
                Some(Packet::LogAck(LogAck {
                    stream: LogStream::Records,
                    acked_through_seq: self.cursor,
                    gap_hint,
                }))
            }
            Packet::AlertPush { alert_seq, .. } => {
                if !self.alerts.contains(alert_seq) {
                    self.alerts.push(*alert_seq);
                }
                Some(Packet::AlertAck {
                    alert_seq: *alert_seq,
                })
            }
            _ => None,
        }
    }
}
