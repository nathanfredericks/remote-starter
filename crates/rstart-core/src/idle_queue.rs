//! One atomic item per final. Signed Start counters order records across reboots.
//! sec_store keys 0x50..=0x5f are separate from state (1), trips (0x20..=0x3f)
//! and log sequence (0x40). Keep items small enough for every map user's GC buffer.
use core::ops::Range;

use embedded_storage_async::nor_flash::NorFlash;
use rstart_proto::{IdleOutcome, IdleRecord, Packet};
use sequential_storage::{
    cache::NoCache,
    map::{fetch_item, store_item},
};

use crate::net::ResendTimer;

const CAP: usize = 16;
const BASE: u8 = 0x50;

#[derive(Default)]
pub struct IdleQueue {
    slots: [Option<IdleRecord>; CAP],
    dirty: u16,
    unavailable: u16,
    /// For the oldest record.
    pub resend: ResendTimer,
    /// The saved state in `sec_store` is unreadable: nothing is written over it, so the next
    /// boot sees the same fault.
    pub read_only: bool,
}

impl IdleQueue {
    /// Reads the records in `sec_store`, which is `range` of `flash`.
    pub async fn load(flash: &mut impl NorFlash, range: Range<u32>) -> Self {
        let mut queue = Self::default();
        for i in 0..CAP {
            let mut scratch = [0; 128];
            let found: Result<Option<&[u8]>, _> = fetch_item(
                flash,
                range.clone(),
                &mut NoCache::new(),
                &mut scratch,
                &(BASE + i as u8),
            )
            .await;
            match found {
                Ok(None | Some([0])) => {}
                Ok(Some(bytes)) => match Packet::decode(bytes) {
                    Ok(Packet::IdlePush(r)) if r.outcome != IdleOutcome::Running => {
                        queue.slots[i] = Some(r)
                    }
                    _ => queue.unavailable |= 1 << i,
                },
                // Do not overwrite an unreadable record on a transient read error.
                Err(_) => queue.unavailable |= 1 << i,
            }
        }
        queue
    }

    /// Writes every change to `sec_store`. After an error the rest waits for the next call.
    pub async fn flush(&mut self, flash: &mut impl NorFlash, range: Range<u32>) -> Result<(), ()> {
        while self.dirty != 0 {
            if self.read_only {
                return Err(());
            }
            let i = self.dirty.trailing_zeros() as usize;
            let mut bytes = [0; 64];
            let n = match self.slots[i] {
                Some(r) => Packet::IdlePush(r).encode(&mut bytes).map_err(|_| ())?,
                None => 1, // tombstone
            };
            store_item(
                flash,
                range.clone(),
                &mut NoCache::new(),
                &mut [0; 128],
                &(BASE + i as u8),
                &&bytes[..n],
            )
            .await
            .map_err(|_| ())?;
            self.dirty &= !(1 << i);
        }
        Ok(())
    }

    // Only after outputs are safe. No waits or indefinite retries on low battery.
    pub async fn flush_before_shutdown(
        &mut self,
        flash: &mut impl NorFlash,
        range: Range<u32>,
        mut failed: impl FnMut(u8),
    ) -> Result<(), ()> {
        for attempt in 1..=3 {
            if self.flush(flash, range.clone()).await.is_ok() {
                return Ok(());
            }
            failed(attempt);
        }
        Err(())
    }

    fn oldest(&self) -> Option<(usize, IdleRecord)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.map(|r| (i, r)))
            .min_by_key(|(_, r)| r.session_id)
    }

    pub fn push(&mut self, r: IdleRecord) -> bool {
        if r.outcome == IdleOutcome::Running {
            return false;
        }
        let free = (0..CAP).find(|&i| self.slots[i].is_none() && self.unavailable & (1 << i) == 0);
        // Same bounded retention as trips. Replace the oldest slot atomically.
        let Some(i) = free.or_else(|| self.oldest().map(|(i, _)| i)) else {
            return false;
        };
        if free.is_none() {
            self.resend.send_now();
        }
        self.slots[i] = Some(r);
        self.dirty |= 1 << i;
        free.is_some()
    }

    pub fn due(&self, now: u64) -> Option<IdleRecord> {
        let (_, oldest) = self.oldest()?;
        self.resend.due(now).then_some(oldest)
    }
    pub fn ack(&mut self, id: u64) {
        if let Some((i, r)) = self.oldest() {
            if r.session_id == id {
                self.slots[i] = None;
                self.dirty |= 1 << i;
                self.resend.acked();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use rstart_proto::GpsFix;

    use super::*;
    use crate::offline_log::{MemFlash, MEM_FLASH_PAGE};
    use crate::storage::{FlashPersistence, LogSeqStore, PersistentState, StateStore, TripStore};

    /// As large as `sec_store` in the firmware's partition table.
    const STORE: Range<u32> = 0..8 * MEM_FLASH_PAGE as u32;

    fn erased_store() -> Vec<u8> {
        vec![0xFF; STORE.end as usize]
    }

    fn record(session_id: u64) -> IdleRecord {
        IdleRecord {
            session_id,
            start_unix: 1740000000,
            duration_ms: 300000,
            fuel_used_ml: Some(125),
            coverage_pct: 95,
            fuel_start_pct_x2: Some(120),
            start_fix: Some(GpsFix {
                lat_e7: 445000000,
                lon_e7: -635000000,
                accuracy_m: 8,
                age_s: 30,
            }),
            outcome: IdleOutcome::Takeover,
        }
    }

    /// What some other version of the firmware may have saved. It does not decode.
    const UNKNOWN_ITEM: [u8; 3] = [0x5A; 3];

    async fn store_unknown_item(flash: &mut MemFlash<'_>, key: u8) {
        store_item(
            flash,
            STORE,
            &mut NoCache::new(),
            &mut [0; 128],
            &key,
            &UNKNOWN_ITEM.as_slice(),
        )
        .await
        .unwrap();
    }

    #[test]
    fn retry_and_ack_across_reboot() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::load(&mut flash, STORE).await;
            assert!(!q.push(IdleRecord {
                outcome: IdleOutcome::Running,
                ..record(1)
            }));
            assert!(q.push(record(2)));
            assert!(q.push(record(10)));
            q.flush(&mut flash, STORE).await.unwrap();
            let mut q = IdleQueue::load(&mut flash, STORE).await;
            assert_eq!(q.due(0), Some(record(2)));
            q.resend.sent(1);
            q.ack(10);
            assert!(q.resend.awaiting_ack());
            assert_eq!(q.due(30000), None);
            assert_eq!(q.due(30001), Some(record(2)));
            q.ack(2);
            assert!(!q.resend.awaiting_ack());
            q.flush(&mut flash, STORE).await.unwrap();
            assert_eq!(
                IdleQueue::load(&mut flash, STORE).await.due(0),
                Some(record(10))
            );
        });
    }

    #[test]
    fn an_unacknowledged_record_is_sent_less_and_less_often() {
        let mut q = IdleQueue::default();
        q.push(record(1));
        let mut sends = 0;
        for now in (0..86_400_000).step_by(1_000) {
            if q.due(now).is_some() {
                q.resend.sent(now);
                sends += 1;
            }
        }
        assert!(sends < 200, "{sends} sends in a day");
    }

    #[test]
    fn bounded_replacement_and_failed_flush() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::default();
            for i in 1..=16 {
                assert!(q.push(record(i)));
            }
            q.flush(&mut flash, STORE).await.unwrap();
            q.resend.sent(1);
            assert!(!q.push(record(17)));
            q.ack(1);
            flash.fail_next_read();
            assert!(q.flush(&mut flash, STORE).await.is_err());
            q.flush(&mut flash, STORE).await.unwrap();
            assert_eq!(
                IdleQueue::load(&mut flash, STORE).await.due(0),
                Some(record(2))
            );
        });
    }

    #[test]
    fn a_record_that_could_not_be_read_is_not_written_over() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::default();
            q.push(record(4));
            q.flush(&mut flash, STORE).await.unwrap();

            flash.fail_next_read();
            let mut q = IdleQueue::load(&mut flash, STORE).await;
            assert_eq!(q.due(0), None);
            assert!(q.push(record(5)));
            q.flush(&mut flash, STORE).await.unwrap();

            let mut q = IdleQueue::load(&mut flash, STORE).await;
            assert_eq!(q.due(0), Some(record(4)));
            q.ack(4);
            assert_eq!(q.due(0), Some(record(5)));
        });
    }

    #[test]
    fn a_record_of_an_unknown_version_is_not_written_over() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            store_unknown_item(&mut flash, BASE).await;

            let mut q = IdleQueue::load(&mut flash, STORE).await;
            assert!(q.push(record(5)));
            q.flush(&mut flash, STORE).await.unwrap();

            let q = IdleQueue::load(&mut flash, STORE).await;
            assert_eq!(q.due(0), Some(record(5)));
            let mut buf = [0; 128];
            let cache = &mut NoCache::new();
            let item: Option<&[u8]> = fetch_item(&mut flash, STORE, cache, &mut buf, &BASE)
                .await
                .unwrap();
            assert_eq!(item, Some(UNKNOWN_ITEM.as_slice()));
        });
    }

    #[test]
    fn shared_map_survives_page_rotation() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::default();
            for id in 1..=800 {
                let mut store = FlashPersistence::new(&mut flash, STORE);
                store
                    .save(&PersistentState {
                        cmd_counter: id,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                q.push(record(id));
                q.flush(&mut flash, STORE).await.unwrap();
            }
            assert_eq!(
                IdleQueue::load(&mut flash, STORE).await.due(0),
                Some(record(785))
            );
            let mut store = FlashPersistence::new(&mut flash, STORE);
            assert_eq!(store.load().await.unwrap().cmd_counter, 800);
        });
    }

    #[test]
    fn shutdown_retries_transient_failure_and_persists_ack() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::default();
            q.push(record(1));
            for ack in [false, true] {
                if ack {
                    q.resend.sent(0);
                    q.ack(1);
                }
                flash.fail_next_read();
                let mut failures = vec![];
                q.flush_before_shutdown(&mut flash, STORE, |n| failures.push(n))
                    .await
                    .unwrap();
                assert_eq!(failures, [1]);
                assert_eq!(
                    IdleQueue::load(&mut flash, STORE).await.due(0),
                    (!ack).then_some(record(1))
                );
            }
        });
    }

    #[test]
    fn restart_bounds_persistent_save_errors() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            let mut q = IdleQueue::default();
            // A permanently unencodable slot must never prevent restart.
            q.push(IdleRecord {
                duration_ms: u32::MAX,
                ..record(1)
            });
            let mut failures = vec![];
            assert!(q
                .flush_before_shutdown(&mut flash, STORE, |n| failures.push(n))
                .await
                .is_err());
            assert_eq!(failures, [1, 2, 3]);
            assert!(q.flush(&mut flash, STORE).await.is_err());
        });
    }

    /// An unreadable `sec_store` stays unreadable: nothing is written over it, by any user of
    /// the store, so the next boot sees the fault again.
    #[test]
    fn unreadable_store_is_never_written() {
        block_on(async {
            let mut mem = erased_store();
            let mut flash = MemFlash::new(&mut mem);
            // A state record (key 1) that does not decode. Without the guard a save replaces it and
            // the next load succeeds.
            store_unknown_item(&mut flash, 1).await;

            let mut q = IdleQueue::load(&mut flash, STORE).await;
            let mut store = FlashPersistence::new(&mut flash, STORE);
            assert!(store.load().await.is_err());
            store.set_read_only();
            assert!(store.save(&PersistentState::default()).await.is_err());
            assert!(store.save_trips(&Default::default()).await.is_err());
            assert!(store.save_log_seq(&Default::default()).await.is_err());

            q.read_only = true;
            q.push(record(1));
            let saved = q.flush_before_shutdown(&mut flash, STORE, |_| {}).await;
            assert!(saved.is_err());

            assert!(FlashPersistence::new(&mut flash, STORE)
                .load()
                .await
                .is_err());
        });
    }
}
