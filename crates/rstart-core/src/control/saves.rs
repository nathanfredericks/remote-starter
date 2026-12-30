//! Everything in `sec_store`, and the proof that the counter of a command is in it.

use super::board::Board;
use super::car::{Car, CarState, FlashPermit, Guarded};
use crate::{
    DataBudgetGovernor, FlashPersistence, HalError, IdleQueue, LogSeqStore, PersistentState,
    StateStore, TripStore,
};

/// After a save fails, the wait before the next try (ms).
const RETRY_MS: u64 = 30_000;

/// The counter of a signed command that is in flash by now. Only [`Saves::keep_counter`] makes
/// one.
pub struct Counter(u64);

impl Counter {
    pub const fn get(&self) -> u64 {
        self.0
    }
}

/// What became of the counter of a command.
#[must_use]
pub(super) enum Kept {
    InFlash(Counter),
    /// An output may be on: the counter is saved once every output is idle.
    InRam,
    /// The store is unreadable, so nothing can be saved in it.
    NoStore,
    /// Tried again later.
    Failed(HalError),
}

/// What the module keeps in `sec_store`: its state, the finished remote runs, the trips of
/// [`CarState`], and the sequence numbers of the offline log.
pub struct Saves<B: Board> {
    state: PersistentState,
    /// `state` holds a change that is not in flash.
    dirty: bool,
    /// When this boot last saved `state`.
    saved_ms: Option<u64>,
    store: Guarded<FlashPersistence<B::Flash>>,
    /// The store was unreadable at boot. It is not written, so the next boot finds the same.
    fault: bool,
    /// The finished remote runs that the relay has not acknowledged.
    pub(super) idle: IdleQueue,
    next_alert_seq: u32,
    /// No earlier than these times: the next try after a save failed. Each has its own, because
    /// trips that could not be loaded are never written over: that save fails on every try, and
    /// must not hold up the others. The counter of a command does not wait: the command would be
    /// refused.
    state_retry_ms: u64,
    trips_retry_ms: u64,
    idle_retry_ms: u64,
}

impl<B: Board> Saves<B> {
    /// `state` is as loaded from `store`, with the alert epoch of this boot. With `fault` the
    /// store was unreadable.
    pub(super) async fn open(
        state: PersistentState,
        mut store: FlashPersistence<B::Flash>,
        fault: bool,
    ) -> Self {
        if fault {
            store.set_read_only();
        }
        let (flash, range) = store.parts();
        let mut idle = IdleQueue::load(flash, range).await;
        idle.read_only = fault;
        Self {
            next_alert_seq: first_alert_seq(state.alert_epoch),
            state,
            dirty: true,
            saved_ms: None,
            store: Guarded::new(store),
            fault,
            idle,
            state_retry_ms: 0,
            trips_retry_ms: 0,
            idle_retry_ms: 0,
        }
    }

    pub const fn state(&self) -> &PersistentState {
        &self.state
    }

    /// When this boot last saved the state.
    pub(super) const fn saved_ms(&self) -> Option<u64> {
        self.saved_ms
    }

    /// The store was unreadable at boot.
    pub(super) const fn fault(&self) -> bool {
        self.fault
    }

    /// Changes the state. [`Self::save_due`] saves it.
    pub(super) fn edit(&mut self, change: impl FnOnce(&mut PersistentState)) {
        let before = self.state;
        change(&mut self.state);
        self.dirty |= self.state != before;
    }

    /// Takes the number of the next alert: `alert_epoch << 16 | n`. When `n` would wrap to 0 the
    /// next epoch begins at `n = 1`, so that the numbers keep going up (the relay drops an alert
    /// whose number it has seen).
    pub(super) fn take_alert_seq(&mut self) -> u32 {
        let seq = self.next_alert_seq;
        self.next_alert_seq = seq.wrapping_add(1);
        if self.next_alert_seq & 0xFFFF == 0 {
            self.begin_epoch_after(self.state.alert_epoch);
        }
        seq
    }

    /// Begins the epoch after `used`, unless the one of now is later.
    pub(super) fn begin_epoch_after(&mut self, used: u16) {
        // Epochs wrap: of two, the later is less than half the range ahead.
        let is_later = self.state.alert_epoch.wrapping_sub(used) as i16 > 0;
        if !is_later {
            self.edit(|state| state.alert_epoch = used.wrapping_add(1).max(1));
            self.next_alert_seq = first_alert_seq(self.state.alert_epoch);
        }
    }

    /// The store of the offline log's sequence numbers. There is none without a permit.
    pub(super) fn log_seq<'a>(
        &'a mut self,
        permit: Option<&'a FlashPermit<'_>>,
    ) -> Option<&'a mut impl LogSeqStore> {
        permit.map(|permit| self.store.open(permit))
    }

    /// Keeps the counter of an admitted command, before the command runs.
    pub(super) async fn keep_counter(
        &mut self,
        counter: u64,
        car: &Car<B>,
        budget: &mut DataBudgetGovernor,
    ) -> Kept {
        self.edit(|state| state.cmd_counter = counter);
        if self.fault {
            return Kept::NoStore;
        }
        let Some(permit) = car.flash() else {
            return Kept::InRam;
        };
        match self.write_state(car, budget, &permit).await {
            Ok(()) => Kept::InFlash(Counter(counter)),
            Err(e) => Kept::Failed(e),
        }
    }

    /// Saves the state once per boot, before anything uses its alert epoch.
    pub(super) async fn save_at_boot(
        &mut self,
        car: &Car<B>,
        budget: &mut DataBudgetGovernor,
    ) -> Result<(), HalError> {
        let permit = car.flash().ok_or(HalError::StorageError)?;
        self.write_state(car, budget, &permit).await
    }

    /// The only place that writes the state. The values that live elsewhere are taken over first.
    async fn write_state(
        &mut self,
        car: &Car<B>,
        budget: &mut DataBudgetGovernor,
        permit: &FlashPermit<'_>,
    ) -> Result<(), HalError> {
        let now_ms = car.now_ms();
        let (state, wall) = (&mut self.state, &car.state.wall);
        state.last_unix_s = wall.unix_s(now_ms).unwrap_or(state.last_unix_s);
        (state.budget_used_kb, state.budget_elapsed_s) = budget.export(now_ms);
        car.state.can.store_into(wall, state);
        let saved = self.store.open(permit).save(state).await;
        self.dirty = saved.is_err();
        if saved.is_ok() {
            self.saved_ms = Some(now_ms);
        }
        saved
    }

    /// Saves the trips and the state, if they have changed and flash may be written. The state
    /// replaces the fuel level that a fill-up was measured from, so its alert goes to the log
    /// before.
    pub(super) async fn save_due(&mut self, car: &mut Car<B>, budget: &mut DataBudgetGovernor) {
        self.dirty |= car.state.drive.store_into(&mut self.state);
        self.save_trips(car).await;
        let now_ms = car.now_ms();
        if !self.dirty || now_ms < self.state_retry_ms {
            return;
        }
        let Some(permit) = car.flash() else { return };
        if self.write_state(car, budget, &permit).await.is_err() {
            self.state_retry_ms = now_ms.saturating_add(RETRY_MS);
            B::print(format_args!("state save failed"));
        }
    }

    pub(super) async fn save_trips(&mut self, car: &mut Car<B>) {
        let now_ms = car.now_ms();
        if !car.state.trips_dirty || now_ms < self.trips_retry_ms {
            return;
        }
        let Some(permit) = car.flash() else { return };
        let saved = self.store.open(&permit).save_trips(&car.state.trips).await;
        if saved.is_ok() {
            car.state.trips_dirty = false;
        } else {
            self.trips_retry_ms = now_ms.saturating_add(RETRY_MS);
            B::print(format_args!("trip save failed"));
        }
    }

    /// Queues the record of a remote run that a tick or a stop has found finished.
    pub(super) fn queue_idle(&mut self, car: &mut CarState) {
        let record = car.idle_done.take();
        if record.is_some_and(|record| !self.idle.push(record)) {
            B::print(format_args!("idle queue full"));
        }
    }

    pub(super) async fn save_idle(&mut self, car: &Car<B>) {
        let now_ms = car.now_ms();
        if now_ms < self.idle_retry_ms {
            return;
        }
        let Some(permit) = car.flash() else { return };
        let (flash, range) = self.store.open(&permit).parts();
        if self.idle.flush(flash, range).await.is_err() {
            self.idle_retry_ms = now_ms.saturating_add(RETRY_MS);
            B::print(format_args!("idle queue save failed"));
        }
    }

    /// Saves everything at once, before a "sleep" or a "restart" (`what`). Whatever fails, the
    /// rest is saved. Returns how the state went.
    pub(super) async fn save_all(
        &mut self,
        car: &mut Car<B>,
        budget: &mut DataBudgetGovernor,
        what: &str,
    ) -> Result<(), HalError> {
        self.queue_idle(&mut car.state);
        let permit = car.flash().ok_or(HalError::StorageError)?;
        let store = self.store.open(&permit);
        let (flash, range) = store.parts();
        let failed = |attempt| {
            B::print(format_args!(
                "idle queue: save before {what} failed on attempt {attempt}"
            ))
        };
        let idle = self.idle.flush_before_shutdown(flash, range, failed).await;
        if idle.is_err() {
            B::print(format_args!(
                "idle queue: continuing {what} with unsaved changes"
            ));
        }
        if car.state.trips_dirty {
            let _ = store.save_trips(&car.state.trips).await;
        }
        car.state.drive.store_into(&mut self.state);
        self.write_state(car, budget, &permit).await
    }
}

/// Never 0, and larger than every number of the epochs before.
const fn first_alert_seq(epoch: u16) -> u32 {
    ((epoch as u32) << 16) + 1
}
