//! Flash-backed offline log: an alerts stream and a records stream, each a
//! `sequential-storage` queue over its own flash range, plus a small RAM staging area for
//! items raised while flash operations are not allowed or fail.
//!
//! Nothing leaves flash until the relay acknowledges it: [`OfflineLog::peek_alert`] and
//! [`OfflineLog::fill_chunk`] only read, [`OfflineLog::ack_alert`] and
//! [`OfflineLog::ack_records_through`] pop. Torn writes and power loss are left to
//! `sequential-storage`'s own CRC checks and repair, which the tests exercise at every
//! write and erase index.
//!
//! Record seqs strictly increase across reboots. The highest seq that may be in use is
//! kept in the [`LogSeqStore`] in blocks of [`LOG_SEQ_BLOCK`], so the store is written
//! once per block (and once per boot that logs anything), not once per record.

#![allow(async_fn_in_trait)]

use core::ops::Range;

use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash};
use rstart_proto::{
    LogBody, LogChunk, LogEvent, LogRecord, ProtoError, StoredAlert, ValidityFlags,
    MAX_LOG_RECORD_BYTES, MAX_STORED_ALERT_BYTES,
};
use sequential_storage::cache::NoCache;
use sequential_storage::queue;

use crate::storage::{LogSeqState, LogSeqStore};

pub use mem_flash::{MemFlash, MemFlashError, MEM_FLASH_PAGE};

/// Record seqs reserved in the [`LogSeqStore`] per write.
pub const LOG_SEQ_BLOCK: u32 = 64;

/// Alerts held in RAM while flash operations are not allowed or fail.
pub const STAGED_ALERTS: usize = 8;

/// Records held in RAM while flash operations are not allowed or fail.
pub const STAGED_RECORDS: usize = 32;

/// Boot anchors (UTC at a monotonic time of a given boot) remembered for alert ages.
pub const BOOT_ANCHORS: usize = 4;

/// Read buffer for one flash item: the largest item rounded up to the largest word size
/// `sequential-storage` supports (32).
const ITEM_BUF: usize = 128;

const _: () = assert!(MAX_STORED_ALERT_BYTES <= 96 && MAX_LOG_RECORD_BYTES <= 96);

/// Offline log failure.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LogError {
    /// A flash read, write or erase failed.
    Storage,
    /// `sequential-storage` found corruption it could not repair.
    Corrupted,
    /// An item could not be encoded, or one in flash is larger than any this log writes.
    Encode,
    /// A flash range is not erase-aligned, is shorter than two pages, or the ranges overlap.
    BadRange,
    /// The [`LogSeqStore`] failed.
    SeqStore,
}

impl LogError {
    /// The data itself is bad, so erasing the log is the only way to use it again. After any
    /// other error it may still be intact.
    pub const fn data_is_bad(self) -> bool {
        matches!(self, Self::Corrupted | Self::Encode)
    }
}

fn map_err<E>(e: sequential_storage::Error<E>) -> LogError {
    match e {
        sequential_storage::Error::Corrupted { .. } => LogError::Corrupted,
        sequential_storage::Error::Storage { .. } => LogError::Storage,
        _ => LogError::Encode,
    }
}

/// Outcome of [`OfflineLog::push_alert`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlertPushResult {
    /// Written to flash.
    Stored,
    /// Held in RAM until [`OfflineLog::flush`] (flash not allowed, or older alerts are
    /// still staged because the alert range was full).
    Staged,
    /// Not kept: the alert range and the alert staging area are both full. Counted in
    /// [`OfflineLog::dropped_alerts`]; records are never evicted to make room.
    Refused,
}

/// UTC at a monotonic time of one boot, from a [`LogEvent::Anchor`] record.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BootAnchor {
    /// Boot the anchor belongs to.
    pub boot_id: u16,
    /// Monotonic seconds since that boot.
    pub mono_s: u32,
    /// UTC at `mono_s`, as Unix seconds.
    pub utc_unix: u32,
}

/// How [`OfflineLog::fill_chunk`] sets [`ValidityFlags::HISTORY_GAP`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GapFlag {
    /// No flag to set.
    Off,
    /// Set it on the first `Telem` record added that the relay cannot have yet: it stores no
    /// record a second time. Becomes [`GapFlag::OnSeq`] with its seq.
    Pending,
    /// Set it on the `Telem` record with this seq (again, on a re-send).
    OnSeq(u32),
}

/// Flash-backed store-and-forward log of alerts and records.
///
/// `F` is the flash both queues live on; the two ranges must be erase-aligned, at least two
/// erase pages each and disjoint.
pub struct OfflineLog<F> {
    flash: F,
    alert_range: Range<u32>,
    record_range: Range<u32>,
    /// Next record seq to assign (never 0).
    next_seq: u32,
    /// Persisted ceiling: every seq below it may be in use.
    seq_ceiling: u32,
    /// `history_gap` as last persisted.
    persisted_gap: bool,
    flash_allowed: bool,
    history_gap: bool,
    gap_epoch: u32,
    dropped_records: u32,
    dropped_alerts: u32,
    /// Alerts in flash, including acked ones whose pop is deferred.
    flash_alerts: u32,
    /// Oldest alert in flash, until it is acked (cached so it can be sent while flash is not
    /// allowed).
    head_alert: Option<StoredAlert>,
    /// Records in flash, including acked ones whose pop is deferred.
    flash_records: u32,
    /// Seq of the oldest record in flash (`0` = none).
    first_record_seq: u32,
    /// Seq of the flash alert that is acknowledged but not popped yet (`0` = none).
    alert_acked: u32,
    /// Highest record seq acknowledged this boot (`0` = none).
    record_acked: u32,
    /// The relay may have the records up to this seq: those of earlier boots, and those that
    /// [`Self::fill_chunk`] has added to a chunk.
    maybe_sent: u32,
    staged_alerts: [Option<StoredAlert>; STAGED_ALERTS],
    staged_alert_len: usize,
    staged_records: [Option<LogRecord>; STAGED_RECORDS],
    staged_record_len: usize,
    anchors: [Option<BootAnchor>; BOOT_ANCHORS],
    /// The alert epochs of the newest alert and the newest record found on open.
    newest_epochs: [Option<u16>; 2],
}

impl<F: MultiwriteNorFlash> OfflineLog<F> {
    /// Opens the log over `alert_range` and `record_range` of `flash`, scanning both queues
    /// (repairing torn writes) and restoring seq continuity from `seq_store`. Flash
    /// operations start allowed.
    pub async fn open<S: LogSeqStore>(
        flash: F,
        alert_range: Range<u32>,
        record_range: Range<u32>,
        seq_store: &mut S,
    ) -> Result<Self, LogError> {
        let page = F::ERASE_SIZE as u32;
        let ok = |r: &Range<u32>| {
            r.start.is_multiple_of(page) && r.end.is_multiple_of(page) && r.end > r.start + page
        };
        if !ok(&alert_range)
            || !ok(&record_range)
            || (alert_range.start < record_range.end && record_range.start < alert_range.end)
        {
            return Err(LogError::BadRange);
        }
        let stored = seq_store
            .load_log_seq()
            .await
            .map_err(|_| LogError::SeqStore)?;
        let mut log = Self {
            flash,
            alert_range,
            record_range,
            next_seq: 1,
            seq_ceiling: stored.seq_ceiling,
            persisted_gap: stored.history_gap,
            flash_allowed: true,
            history_gap: stored.history_gap,
            gap_epoch: 0,
            dropped_records: 0,
            dropped_alerts: 0,
            flash_alerts: 0,
            head_alert: None,
            flash_records: 0,
            first_record_seq: 0,
            alert_acked: 0,
            record_acked: 0,
            maybe_sent: 0,
            staged_alerts: [None; STAGED_ALERTS],
            staged_alert_len: 0,
            staged_records: [None; STAGED_RECORDS],
            staged_record_len: 0,
            anchors: [None; BOOT_ANCHORS],
            newest_epochs: [None; 2],
        };
        // A single failed read must not cost the log: scan once more.
        if log.scan().await.is_err() {
            log.scan().await?;
        }
        Ok(log)
    }

    async fn scan(&mut self) -> Result<(), LogError> {
        let mut buf = [0u8; ITEM_BUF];
        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.alert_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        let mut alerts = 0u32;
        let mut head = None;
        let mut alert_epoch = None;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            alerts += 1;
            if let Ok((alert, _)) = StoredAlert::decode(&entry) {
                head = head.or(Some(alert));
                alert_epoch = Some((alert.alert_seq >> 16) as u16);
            }
        }
        self.flash_alerts = alerts;
        self.head_alert = head;

        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.record_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        let mut records = 0u32;
        let mut first = 0u32;
        let mut last = 0u32;
        let mut anchors = [None; BOOT_ANCHORS];
        let mut record_epoch = None;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            records += 1;
            if let Ok((rec, _)) = LogRecord::decode(&entry) {
                if first == 0 {
                    first = rec.seq;
                }
                last = last.max(rec.seq);
                record_epoch = Some(rec.boot_id);
                if let LogBody::Event(LogEvent::Anchor { utc_unix }) = rec.body {
                    insert_anchor(&mut anchors, rec.boot_id, rec.mono_s, utc_unix);
                }
            }
        }
        self.flash_records = records;
        self.first_record_seq = first;
        self.anchors = anchors;
        self.newest_epochs = [alert_epoch, record_epoch];
        self.next_seq = last.saturating_add(1).max(self.seq_ceiling).max(1);
        self.maybe_sent = self.last_seq();
        Ok(())
    }

    /// Allows or forbids flash operations. While forbidden, pushes go to RAM staging, acks
    /// are remembered and applied later, and [`Self::fill_chunk`] adds nothing. Forbid it
    /// whenever a relay output is energised or a start is in progress.
    pub fn set_flash_allowed(&mut self, allowed: bool) {
        self.flash_allowed = allowed;
    }

    /// Whether flash operations are allowed.
    pub const fn flash_allowed(&self) -> bool {
        self.flash_allowed
    }

    /// Stores an alert. Alerts are never evicted: when the alert range is full the alert
    /// stays staged in RAM if there is room there, else it is refused and counted.
    pub async fn push_alert(&mut self, alert: StoredAlert) -> Result<AlertPushResult, LogError> {
        if self.flash_allowed {
            let written = match self.flush_alerts().await {
                Ok(()) if self.staged_alert_len == 0 => self.write_alert(&alert).await,
                older => older.map(|()| false),
            };
            match written {
                Ok(true) => return Ok(AlertPushResult::Stored),
                // Full, or a flash error: keep the alert in RAM for a retry.
                Ok(false) | Err(LogError::Storage | LogError::Corrupted) => {}
                Err(e) => return Err(e),
            }
        }
        if self.staged_alert_len == STAGED_ALERTS {
            self.dropped_alerts = self.dropped_alerts.saturating_add(1);
            return Ok(AlertPushResult::Refused);
        }
        self.staged_alerts[self.staged_alert_len] = Some(alert);
        self.staged_alert_len += 1;
        Ok(AlertPushResult::Staged)
    }

    /// Writes one alert; `Ok(false)` when the alert range is full.
    async fn write_alert(&mut self, alert: &StoredAlert) -> Result<bool, LogError> {
        let mut enc = [0u8; MAX_STORED_ALERT_BYTES];
        let n = alert.encode(&mut enc).map_err(|_| LogError::Encode)?;
        let mut cache = NoCache::new();
        match queue::push(
            &mut self.flash,
            self.alert_range.clone(),
            &mut cache,
            &enc[..n],
            false,
        )
        .await
        {
            Ok(()) => {
                if self.flash_alerts == 0 {
                    self.head_alert = Some(*alert);
                }
                self.flash_alerts += 1;
                Ok(true)
            }
            Err(sequential_storage::Error::FullStorage) => Ok(false),
            Err(e) => Err(map_err(e)),
        }
    }

    async fn flush_alerts(&mut self) -> Result<(), LogError> {
        while let Some(a) = self.staged_alerts[0] {
            if !self.write_alert(&a).await? {
                break;
            }
            self.remove_staged_alert(0);
        }
        Ok(())
    }

    fn remove_staged_alert(&mut self, i: usize) {
        for j in i..self.staged_alert_len - 1 {
            self.staged_alerts[j] = self.staged_alerts[j + 1];
        }
        self.staged_alert_len -= 1;
        self.staged_alerts[self.staged_alert_len] = None;
    }

    /// The unacknowledged alert to send next, not removed: the oldest in flash, else the
    /// oldest in RAM. Reads no flash, so it works while flash is not allowed; alerts behind an
    /// acked one in flash then stay hidden until [`Self::flush`].
    pub fn peek_alert(&self) -> Option<StoredAlert> {
        self.head_alert.or(self.staged_alerts[0])
    }

    /// Acknowledges the alert `alert_seq` and no other: seqs do not say which alert is older
    /// once `sec_store` was erased. One in flash is popped now, or by [`Self::flush`] while
    /// flash is not allowed.
    pub async fn ack_alert(&mut self, alert_seq: u32) -> Result<(), LogError> {
        let is_acked = |a: &Option<StoredAlert>| a.is_some_and(|a| a.alert_seq == alert_seq);
        if is_acked(&self.head_alert) {
            self.head_alert = None;
            self.alert_acked = alert_seq;
        } else if let Some(i) = self.staged_alerts.iter().position(is_acked) {
            self.remove_staged_alert(i);
        }
        if self.flash_allowed {
            self.pop_acked_alert().await?;
        }
        Ok(())
    }

    /// Pops the acknowledged alert, and any undecodable one before the next, which becomes
    /// the oldest.
    async fn pop_acked_alert(&mut self) -> Result<(), LogError> {
        if self.flash_alerts == 0 || self.head_alert.is_some() {
            return Ok(());
        }
        let mut buf = [0u8; ITEM_BUF];
        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.alert_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        let mut head = None;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            match StoredAlert::decode(&entry) {
                Ok((a, _)) if a.alert_seq != self.alert_acked => {
                    head = Some(a);
                    break;
                }
                decoded => {
                    entry.pop().await.map_err(map_err)?;
                    self.flash_alerts = self.flash_alerts.saturating_sub(1);
                    if decoded.is_ok() {
                        // The next one can have the same number, in a log that an earlier
                        // version wrote. The relay has not named that one yet.
                        self.alert_acked = 0;
                    }
                }
            }
        }
        if head.is_none() {
            self.flash_alerts = 0;
        }
        self.head_alert = head;
        Ok(())
    }

    /// Appends a record with the next seq (returned). While flash is not allowed, or fails, it
    /// is staged in RAM (the oldest staged record is dropped when staging is full). When the
    /// record range is full a page's worth of the oldest records is popped. Either kind of
    /// drop sets the sticky [`Self::history_gap`].
    pub async fn push_record<S: LogSeqStore>(
        &mut self,
        body: LogBody,
        boot_id: u16,
        mono_s: u32,
        seq_store: &mut S,
    ) -> Result<u32, LogError> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let rec = LogRecord {
            seq,
            boot_id,
            mono_s,
            body,
        };
        if let LogBody::Event(LogEvent::Anchor { utc_unix }) = body {
            insert_anchor(&mut self.anchors, boot_id, mono_s, utc_unix);
        }
        if self.flash_allowed {
            let written = match self.flush_records(seq_store).await {
                Ok(()) => self.write_record(&rec, seq_store).await,
                older => older,
            };
            match written {
                Ok(()) => return Ok(seq),
                // No retry can help. The seq is already taken, and the relay must be told of the
                // gap it leaves.
                Err(e) if e.data_is_bad() => {
                    self.set_gap();
                    return Err(e);
                }
                // Keep the record in RAM for a retry.
                Err(_) => {}
            }
        }
        if self.staged_record_len == STAGED_RECORDS {
            for j in 0..STAGED_RECORDS - 1 {
                self.staged_records[j] = self.staged_records[j + 1];
            }
            self.staged_record_len -= 1;
            self.dropped_records = self.dropped_records.saturating_add(1);
            self.set_gap();
        }
        self.staged_records[self.staged_record_len] = Some(rec);
        self.staged_record_len += 1;
        Ok(seq)
    }

    fn set_gap(&mut self) {
        self.history_gap = true;
        self.gap_epoch = self.gap_epoch.wrapping_add(1);
    }

    async fn reserve<S: LogSeqStore>(&mut self, seq: u32, store: &mut S) -> Result<(), LogError> {
        if seq < self.seq_ceiling && self.persisted_gap == self.history_gap {
            return Ok(());
        }
        let ceiling = if seq < self.seq_ceiling {
            self.seq_ceiling
        } else {
            seq.saturating_add(LOG_SEQ_BLOCK)
        };
        let state = LogSeqState {
            seq_ceiling: ceiling,
            history_gap: self.history_gap,
        };
        store
            .save_log_seq(&state)
            .await
            .map_err(|_| LogError::SeqStore)?;
        self.seq_ceiling = ceiling;
        self.persisted_gap = state.history_gap;
        Ok(())
    }

    async fn write_record<S: LogSeqStore>(
        &mut self,
        rec: &LogRecord,
        store: &mut S,
    ) -> Result<(), LogError> {
        self.reserve(rec.seq, store).await?;
        let mut enc = [0u8; MAX_LOG_RECORD_BYTES];
        let n = rec.encode(&mut enc).map_err(|_| LogError::Encode)?;
        if !self.append_record(&enc[..n]).await? {
            self.drop_oldest_records().await?;
            if !self.append_record(&enc[..n]).await? {
                return Err(LogError::Storage);
            }
        }
        if self.flash_records == 0 {
            self.first_record_seq = rec.seq;
        }
        self.flash_records += 1;
        Ok(())
    }

    /// Writes one encoded record; `Ok(false)` when the record range is full.
    async fn append_record(&mut self, encoded: &[u8]) -> Result<bool, LogError> {
        let range = self.record_range.clone();
        match queue::push(&mut self.flash, range, &mut NoCache::new(), encoded, false).await {
            Ok(()) => Ok(true),
            Err(sequential_storage::Error::FullStorage) => Ok(false),
            Err(e) => Err(map_err(e)),
        }
    }

    /// Makes room in a full record range by popping a page's worth of the oldest records.
    /// Room comes back only once the oldest page is empty, and that takes all of its records,
    /// so they go in one pass: one record per pass would read every page again each time.
    async fn drop_oldest_records(&mut self) -> Result<(), LogError> {
        let mut buf = [0u8; ITEM_BUF];
        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.record_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        let mut freed = 0;
        let mut next_first = 0;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            let seq = LogRecord::decode(&entry).map_or(0, |(r, _)| r.seq);
            if freed >= F::ERASE_SIZE {
                next_first = seq;
                break;
            }
            freed += item_flash_bytes::<F>(entry.len());
            entry.pop().await.map_err(map_err)?;
            self.flash_records = self.flash_records.saturating_sub(1);
            if seq == 0 || seq > self.record_acked {
                self.dropped_records = self.dropped_records.saturating_add(1);
                self.history_gap = true;
                self.gap_epoch = self.gap_epoch.wrapping_add(1);
            }
        }
        self.first_record_seq = next_first;
        Ok(())
    }

    async fn flush_records<S: LogSeqStore>(&mut self, store: &mut S) -> Result<(), LogError> {
        while let Some(rec) = self.staged_records[0] {
            self.write_record(&rec, store).await?;
            for j in 0..self.staged_record_len - 1 {
                self.staged_records[j] = self.staged_records[j + 1];
            }
            self.staged_record_len -= 1;
            self.staged_records[self.staged_record_len] = None;
        }
        Ok(())
    }

    /// Moves staged alerts and records to flash and applies acks received while flash was
    /// not allowed. No-op while flash is not allowed. Call it every loop iteration once
    /// flash is allowed again (after an error, not before a pause), and before deep sleep.
    pub async fn flush<S: LogSeqStore>(&mut self, seq_store: &mut S) -> Result<(), LogError> {
        if !self.flash_allowed {
            return Ok(());
        }
        // Each stream has its own flash range: one that fails does not hold up the other.
        let alerts = self.settle_alerts().await;
        let records = self.settle_records(seq_store).await;
        alerts.and(records)
    }

    async fn settle_alerts(&mut self) -> Result<(), LogError> {
        self.pop_acked_alert().await?;
        self.flush_alerts().await
    }

    async fn settle_records<S: LogSeqStore>(&mut self, seq_store: &mut S) -> Result<(), LogError> {
        if self.record_acked >= self.first_record_seq && self.first_record_seq != 0 {
            self.pop_records_through(self.record_acked).await?;
        }
        self.flush_records(seq_store).await?;
        if self.persisted_gap != self.history_gap {
            let seq = self.seq_ceiling.saturating_sub(1);
            self.reserve(seq, seq_store).await?;
        }
        Ok(())
    }

    /// Adds records oldest first, without popping, to `chunk` until it is full. Records with
    /// a seq `<= chunk.prev_last_seq` or already acknowledged are skipped. `gap` controls
    /// the [`ValidityFlags::HISTORY_GAP`] flag (see [`GapFlag`]). Adds nothing while flash is
    /// not allowed.
    pub async fn fill_chunk(
        &mut self,
        chunk: &mut LogChunk,
        gap: &mut GapFlag,
    ) -> Result<(), LogError> {
        if !self.flash_allowed || self.flash_records == 0 {
            return Ok(());
        }
        let skip = chunk.prev_last_seq.max(self.record_acked);
        let mut buf = [0u8; ITEM_BUF];
        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.record_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            let Ok((mut rec, n)) = LogRecord::decode(&entry) else {
                continue;
            };
            if rec.seq <= skip || n != entry.len() {
                continue;
            }
            let flag = match (*gap, &mut rec.body) {
                (GapFlag::Pending, LogBody::Telem(s)) if rec.seq > self.maybe_sent => {
                    s.flags |= ValidityFlags::HISTORY_GAP;
                    true
                }
                (GapFlag::OnSeq(at), LogBody::Telem(s)) if at == rec.seq => {
                    s.flags |= ValidityFlags::HISTORY_GAP;
                    true
                }
                _ => false,
            };
            let res = if flag {
                chunk.push(&rec)
            } else {
                chunk.push_encoded(&entry)
            };
            match res {
                Ok(()) => {
                    self.maybe_sent = self.maybe_sent.max(rec.seq);
                    if flag {
                        *gap = GapFlag::OnSeq(rec.seq);
                    }
                }
                Err(ProtoError::BufferTooShort) | Err(ProtoError::InvalidLength) => break,
                Err(_) => continue,
            }
        }
        Ok(())
    }

    /// Acknowledges every record with seq `<= seq` and pops them (deferred to
    /// [`Self::flush`] while flash is not allowed). Returns the number popped now.
    pub async fn ack_records_through(&mut self, seq: u32) -> Result<u32, LogError> {
        self.record_acked = self.record_acked.max(seq);
        if !self.flash_allowed {
            return Ok(0);
        }
        self.pop_records_through(self.record_acked).await
    }

    async fn pop_records_through(&mut self, through: u32) -> Result<u32, LogError> {
        let mut popped = 0;
        let mut buf = [0u8; ITEM_BUF];
        let mut cache = NoCache::new();
        let mut it = queue::iter(&mut self.flash, self.record_range.clone(), &mut cache)
            .await
            .map_err(map_err)?;
        let mut next_first = 0;
        while let Some(entry) = it.next(&mut buf).await.map_err(map_err)? {
            match LogRecord::decode(&entry) {
                Ok((rec, _)) if rec.seq > through => {
                    next_first = rec.seq;
                    break;
                }
                _ => {
                    entry.pop().await.map_err(map_err)?;
                    popped += 1;
                }
            }
        }
        self.flash_records = self.flash_records.saturating_sub(popped);
        if next_first == 0 {
            self.flash_records = 0;
        }
        self.first_record_seq = next_first;
        Ok(popped)
    }

    /// Latest anchor of `boot_id` among the [`LogEvent::Anchor`] records pushed or found on
    /// open.
    pub fn anchor_for(&self, boot_id: u16) -> Option<BootAnchor> {
        self.anchors
            .iter()
            .flatten()
            .find(|a| a.boot_id == boot_id)
            .copied()
    }

    /// The alert epochs of the newest alert and the newest record found on open. This boot needs
    /// a later one, or its items pass for theirs.
    pub fn newest_epochs(&self) -> impl Iterator<Item = u16> {
        self.newest_epochs.into_iter().flatten()
    }

    /// Records were dropped (record range full or staging overflow) and the relay has not
    /// been told yet. Persisted with the seq state, so it survives a reboot once flushed.
    pub const fn history_gap(&self) -> bool {
        self.history_gap
    }

    /// Changes every time records are dropped; pass it back to
    /// [`Self::clear_history_gap`].
    pub const fn gap_epoch(&self) -> u32 {
        self.gap_epoch
    }

    /// Clears [`Self::history_gap`] once the relay acknowledged the flagged record, unless
    /// more records were dropped since `epoch` was read. Persisted on the next
    /// [`Self::flush`] or record write.
    pub fn clear_history_gap(&mut self, epoch: u32) {
        if epoch == self.gap_epoch {
            self.history_gap = false;
        }
    }

    /// No unacknowledged alert or record is held in flash or RAM.
    pub fn is_empty(&self) -> bool {
        self.alert_count() == 0 && self.record_count() == 0
    }

    /// Alerts held (flash and RAM), excluding those acknowledged this boot. Unlike
    /// [`Self::peek_alert`] it knows of the hidden ones.
    pub fn alert_count(&self) -> u32 {
        let is_pop_deferred = self.head_alert.is_none() && self.alert_acked != 0;
        let flash = self.flash_alerts.saturating_sub(u32::from(is_pop_deferred));
        flash + self.staged_alert_len as u32
    }

    /// Records held (flash and RAM), excluding those whose ack was applied.
    pub fn record_count(&self) -> u32 {
        self.flash_records + self.staged_record_len as u32
    }

    /// Records in flash.
    pub const fn flash_record_count(&self) -> u32 {
        self.flash_records
    }

    /// Alerts and records currently held in RAM staging.
    pub const fn staged_counts(&self) -> (usize, usize) {
        (self.staged_alert_len, self.staged_record_len)
    }

    /// Seq of the oldest record in flash (`0` = none).
    pub const fn first_record_seq(&self) -> u32 {
        self.first_record_seq
    }

    /// Highest record seq assigned so far (`0` = none since the log was created).
    pub const fn last_seq(&self) -> u32 {
        self.next_seq - 1
    }

    /// Raises the next seq to assign to at least `next` (used when the relay's cursor is
    /// ahead of every seq this device has: its seqs restarted). Persisted at once when flash
    /// is allowed, else before the next record is written.
    pub async fn bump_next_seq<S: LogSeqStore>(
        &mut self,
        next: u32,
        seq_store: &mut S,
    ) -> Result<(), LogError> {
        if next <= self.next_seq {
            return Ok(());
        }
        self.next_seq = next;
        for r in self.staged_records[..self.staged_record_len]
            .iter_mut()
            .flatten()
        {
            // Staged records were never sent; renumber them above the relay's cursor so
            // they are not mistaken for acknowledged ones.
            r.seq = self.next_seq;
            self.next_seq = self.next_seq.saturating_add(1);
        }
        if self.flash_allowed {
            self.reserve(self.next_seq, seq_store).await?;
        }
        Ok(())
    }

    /// Records dropped since open (record range full or staging overflow).
    pub const fn dropped_records(&self) -> u32 {
        self.dropped_records
    }

    /// Alerts refused since open (alert range and alert staging full).
    pub const fn dropped_alerts(&self) -> u32 {
        self.dropped_alerts
    }

    #[cfg(test)]
    const fn flash(&self) -> &F {
        &self.flash
    }

    #[cfg(test)]
    fn flash_mut(&mut self) -> &mut F {
        &mut self.flash
    }
}

fn insert_anchor(
    anchors: &mut [Option<BootAnchor>; BOOT_ANCHORS],
    boot_id: u16,
    mono_s: u32,
    utc_unix: u32,
) {
    let new = BootAnchor {
        boot_id,
        mono_s,
        utc_unix,
    };
    if let Some(slot) = anchors
        .iter_mut()
        .find(|a| matches!(a, Some(x) if x.boot_id == boot_id))
    {
        *slot = Some(new);
        return;
    }
    // Newest first; the oldest falls off the end.
    for i in (1..BOOT_ANCHORS).rev() {
        anchors[i] = anchors[i - 1];
    }
    anchors[0] = Some(new);
}

/// Bytes one item takes in a `sequential-storage` queue on flash `F` (header plus data
/// padded to the word size), for capacity estimates.
fn item_flash_bytes<F: NorFlash>(len: usize) -> usize {
    let word = F::READ_SIZE.max(F::WRITE_SIZE);
    sequential_storage::item_overhead_size::<F>() as usize + len.next_multiple_of(word)
}

/// In-memory NOR flash with multiwrite semantics and power-loss injection, for tests and
/// the simulator.
pub mod mem_flash {
    use embedded_storage_async::nor_flash::{
        ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
    };

    /// Erase page size of [`MemFlash`] (matches the ESP32-S3 sector).
    pub const MEM_FLASH_PAGE: usize = 4096;

    /// [`MemFlash`] failure.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum MemFlashError {
        /// Offset or length not aligned to the operation's size.
        NotAligned,
        /// Access outside the buffer.
        OutOfBounds,
        /// Injected power loss: this and every later operation fail.
        PowerLoss,
        /// Injected read error: only this read fails.
        ReadFailed,
    }

    impl NorFlashError for MemFlashError {
        fn kind(&self) -> NorFlashErrorKind {
            match self {
                Self::NotAligned => NorFlashErrorKind::NotAligned,
                Self::OutOfBounds => NorFlashErrorKind::OutOfBounds,
                Self::PowerLoss | Self::ReadFailed => NorFlashErrorKind::Other,
            }
        }
    }

    /// NOR flash over a caller-owned buffer: 4-byte reads and writes, 4 KiB erases, writes
    /// can only clear bits (multiwrite), erase sets `0xFF`.
    ///
    /// [`Self::fail_after`] injects a power loss at a chosen write or erase: that operation
    /// is torn (a write lands only its first half of words, an erase only its first half
    /// of bytes) and every operation after it fails until a new `MemFlash` is made over the
    /// same buffer (the "reboot").
    pub struct MemFlash<'a> {
        mem: &'a mut [u8],
        ops: u32,
        reads: u32,
        fail_at: Option<u32>,
        fail_read_at: Option<u32>,
        dead: bool,
    }

    impl<'a> MemFlash<'a> {
        /// Wraps `mem` as it is (its length must be a multiple of [`MEM_FLASH_PAGE`]).
        pub fn new(mem: &'a mut [u8]) -> Self {
            assert!(mem.len().is_multiple_of(MEM_FLASH_PAGE));
            Self {
                mem,
                ops: 0,
                reads: 0,
                fail_at: None,
                fail_read_at: None,
                dead: false,
            }
        }

        /// Wraps `mem` after erasing all of it.
        pub fn erased(mem: &'a mut [u8]) -> Self {
            mem.fill(0xFF);
            Self::new(mem)
        }

        /// Writes and erases performed so far.
        pub const fn mutating_ops(&self) -> u32 {
            self.ops
        }

        /// Reads performed so far.
        pub const fn reads(&self) -> u32 {
            self.reads
        }

        /// Makes the write or erase `n` operations from now (`0` = the next one) lose power.
        pub fn fail_after(&mut self, n: u32) {
            self.fail_at = Some(self.ops + n);
        }

        /// Makes the next read fail; the ones after it work again.
        pub fn fail_next_read(&mut self) {
            self.fail_read_after(0);
        }

        /// Makes the read `n` reads from now (`0` = the next one) fail; the others work.
        pub fn fail_read_after(&mut self, n: u32) {
            self.fail_read_at = Some(self.reads + n);
        }

        /// Whether an injected power loss has happened.
        pub const fn power_lost(&self) -> bool {
            self.dead
        }

        fn check(&self, offset: u32, len: usize, align: usize) -> Result<usize, MemFlashError> {
            if self.dead {
                return Err(MemFlashError::PowerLoss);
            }
            let off = offset as usize;
            if !off.is_multiple_of(align) || !len.is_multiple_of(align) {
                return Err(MemFlashError::NotAligned);
            }
            if off + len > self.mem.len() {
                return Err(MemFlashError::OutOfBounds);
            }
            Ok(off)
        }

        fn tick(&mut self) -> bool {
            let torn = self.fail_at == Some(self.ops);
            self.ops += 1;
            if torn {
                self.dead = true;
            }
            torn
        }
    }

    impl ErrorType for MemFlash<'_> {
        type Error = MemFlashError;
    }

    impl ReadNorFlash for MemFlash<'_> {
        const READ_SIZE: usize = 4;

        async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), MemFlashError> {
            let off = self.check(offset, bytes.len(), Self::READ_SIZE)?;
            let failed = self.fail_read_at == Some(self.reads);
            self.reads += 1;
            if failed {
                return Err(MemFlashError::ReadFailed);
            }
            bytes.copy_from_slice(&self.mem[off..off + bytes.len()]);
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.mem.len()
        }
    }

    impl NorFlash for MemFlash<'_> {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = MEM_FLASH_PAGE;

        async fn erase(&mut self, from: u32, to: u32) -> Result<(), MemFlashError> {
            if to < from {
                return Err(MemFlashError::OutOfBounds);
            }
            let off = self.check(from, (to - from) as usize, Self::ERASE_SIZE)?;
            let len = (to - from) as usize;
            if self.tick() {
                self.mem[off..off + len / 2].fill(0xFF);
                return Err(MemFlashError::PowerLoss);
            }
            self.mem[off..off + len].fill(0xFF);
            Ok(())
        }

        async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), MemFlashError> {
            let off = self.check(offset, bytes.len(), Self::WRITE_SIZE)?;
            let n = if self.tick() {
                bytes.len() / 2 / Self::WRITE_SIZE * Self::WRITE_SIZE
            } else {
                bytes.len()
            };
            for (m, b) in self.mem[off..off + n].iter_mut().zip(bytes) {
                *m &= *b;
            }
            if n < bytes.len() {
                return Err(MemFlashError::PowerLoss);
            }
            Ok(())
        }
    }

    impl MultiwriteNorFlash for MemFlash<'_> {}
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use rstart_proto::{AlertEvent, TelemetrySnapshot, MAX_LOG_CHUNK_BYTES};

    use super::*;
    use crate::hal::HalError;
    use crate::storage::PersistentState;
    use crate::testing::InMemoryStateStore;

    const PAGE: u32 = MEM_FLASH_PAGE as u32;
    const ALERTS: Range<u32> = 0..2 * PAGE;
    const RECORDS: Range<u32> = 2 * PAGE..6 * PAGE;
    const TOTAL: usize = 6 * MEM_FLASH_PAGE;

    /// Seq store that counts writes.
    #[derive(Default)]
    struct CountingStore {
        state: LogSeqState,
        saves: u32,
    }

    impl LogSeqStore for CountingStore {
        async fn load_log_seq(&mut self) -> Result<LogSeqState, HalError> {
            Ok(self.state)
        }
        async fn save_log_seq(&mut self, s: &LogSeqState) -> Result<(), HalError> {
            self.state = *s;
            self.saves += 1;
            Ok(())
        }
    }

    fn snap(v: u16) -> TelemetrySnapshot {
        TelemetrySnapshot {
            vbat_mv: v,
            ..Default::default()
        }
    }

    fn alert(seq: u32) -> StoredAlert {
        StoredAlert {
            alert_seq: seq,
            boot_id: 1,
            mono_s: seq,
            alert: AlertEvent::LowBatteryWarning {
                vbat_mv: seq as u16,
            },
            snapshot: snap(seq as u16),
        }
    }

    fn telem(v: u32) -> LogBody {
        LogBody::Telem(snap(v as u16))
    }

    fn open<'a, S: LogSeqStore>(mem: &'a mut [u8], store: &mut S) -> OfflineLog<MemFlash<'a>> {
        block_on(OfflineLog::open(MemFlash::new(mem), ALERTS, RECORDS, store)).unwrap()
    }

    /// Every record seq in flash, oldest first, read through chunks without popping.
    fn all_seqs<F: MultiwriteNorFlash>(log: &mut OfflineLog<F>) -> Vec<u32> {
        let mut out = Vec::new();
        let mut prev = 0;
        loop {
            let mut c = LogChunk::new(1, 0, prev);
            block_on(log.fill_chunk(&mut c, &mut GapFlag::Off)).unwrap();
            if c.is_empty() {
                return out;
            }
            out.extend(c.records().map(|r| r.seq));
            prev = c.last_seq();
        }
    }

    /// Acks one alert after the other up to and including `last`, as the uplink does.
    async fn ack_alerts_through<F: MultiwriteNorFlash>(
        log: &mut OfflineLog<F>,
        last: u32,
    ) -> Result<(), LogError> {
        while let Some(a) = log.peek_alert().filter(|a| a.alert_seq <= last) {
            log.ack_alert(a.alert_seq).await?;
        }
        Ok(())
    }

    fn assert_strictly_increasing(seqs: &[u32]) {
        for w in seqs.windows(2) {
            assert!(w[0] < w[1], "seqs not strictly increasing: {seqs:?}");
        }
    }

    #[test]
    fn item_sizes_and_capacity() {
        // Largest items, as stored on an ESP32-S3 sector layout (4-byte words, 4 KiB pages).
        assert_eq!(MAX_LOG_RECORD_BYTES, 48);
        assert_eq!(MAX_STORED_ALERT_BYTES, 67);
        assert_eq!(item_flash_bytes::<MemFlash<'_>>(MAX_LOG_RECORD_BYTES), 56);
        assert_eq!(item_flash_bytes::<MemFlash<'_>>(MAX_STORED_ALERT_BYTES), 76);
        let mut enc = [0u8; MAX_LOG_RECORD_BYTES];
        let rec = LogRecord {
            seq: 1,
            boot_id: 1,
            mono_s: 1,
            body: telem(12_400),
        };
        let n = rec.encode(&mut enc).unwrap();
        let usable = MEM_FLASH_PAGE - 8;
        std::println!(
            "default telem record {n} B -> {} B in flash, {} per page; max chunk {} B",
            item_flash_bytes::<MemFlash<'_>>(n),
            usable / item_flash_bytes::<MemFlash<'_>>(n),
            MAX_LOG_CHUNK_BYTES
        );
        std::println!(
            "RAM: OfflineLog<MemFlash> {} B, StoredAlert {} B, LogRecord {} B, LogChunk {} B",
            core::mem::size_of::<OfflineLog<MemFlash<'_>>>(),
            core::mem::size_of::<StoredAlert>(),
            core::mem::size_of::<LogRecord>(),
            core::mem::size_of::<LogChunk>()
        );
    }

    #[test]
    fn order_preserved_and_nothing_popped_before_ack() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for i in 1..=40 {
                assert_eq!(
                    log.push_record(telem(i), 1, i, &mut store).await.unwrap(),
                    i
                );
            }
            for s in 1..=3 {
                assert_eq!(
                    log.push_alert(alert(s)).await.unwrap(),
                    AlertPushResult::Stored
                );
            }
        });
        let expect: Vec<u32> = (1..=40).collect();
        assert_eq!(all_seqs(&mut log), expect);
        assert_eq!(all_seqs(&mut log), expect, "reading must not pop");
        assert_eq!(log.peek_alert().unwrap().alert_seq, 1);
        assert_eq!(log.peek_alert().unwrap().alert_seq, 1);
        assert_eq!(log.alert_count(), 3);

        block_on(log.ack_alert(1)).unwrap();
        assert_eq!(log.peek_alert(), Some(alert(2)));
        assert_eq!(block_on(log.ack_records_through(10)).unwrap(), 10);
        assert_eq!(log.first_record_seq(), 11);
        assert_eq!(all_seqs(&mut log), (11..=40).collect::<Vec<_>>());
        block_on(ack_alerts_through(&mut log, 3)).unwrap();
        assert_eq!(log.peek_alert(), None);
        block_on(log.ack_records_through(40)).unwrap();
        assert!(log.is_empty());
    }

    #[test]
    fn reboot_keeps_contents_and_seq_continuity() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        {
            let mut log = open(&mut mem, &mut store);
            block_on(async {
                for i in 1..=5 {
                    log.push_record(telem(i), 1, i, &mut store).await.unwrap();
                }
                log.push_alert(alert(7)).await.unwrap();
            });
        }
        let mut log = open(&mut mem, &mut store);
        assert_eq!(all_seqs(&mut log), vec![1, 2, 3, 4, 5]);
        assert_eq!(log.peek_alert(), Some(alert(7)));
        assert_eq!(log.record_count(), 5);
        let s = block_on(log.push_record(telem(6), 2, 0, &mut store)).unwrap();
        assert!(s > 5);
        let seqs = all_seqs(&mut log);
        assert_eq!(seqs.len(), 6);
        assert_strictly_increasing(&seqs);
    }

    #[test]
    fn one_failed_read_does_not_stop_the_log_from_opening() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        block_on(open(&mut mem, &mut store).push_alert(alert(7))).unwrap();
        let mut flash = MemFlash::new(&mut mem);
        flash.fail_next_read();
        let log = block_on(OfflineLog::open(flash, ALERTS, RECORDS, &mut store)).unwrap();
        assert_eq!(log.peek_alert(), Some(alert(7)));
    }

    #[test]
    fn a_log_that_cannot_be_read_is_not_erased() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        block_on(open(&mut mem, &mut store).push_alert(alert(7))).unwrap();
        // Every read fails.
        let mut dead = MemFlash::new(&mut mem);
        dead.fail_after(0);
        let _ = block_on(dead.erase(0, PAGE));
        let e = block_on(OfflineLog::open(dead, ALERTS, RECORDS, &mut store)).err();
        assert_eq!(e, Some(LogError::Storage));
        assert!(!LogError::Storage.data_is_bad());
        assert!(!LogError::SeqStore.data_is_bad());

        // Foreign data: here an item longer than any this log writes.
        let mut mem = vec![0xFF; TOTAL];
        let mut flash = MemFlash::new(&mut mem);
        block_on(queue::push(
            &mut flash,
            ALERTS,
            &mut NoCache::new(),
            &[0x5A; 2 * ITEM_BUF],
            false,
        ))
        .unwrap();
        let e = block_on(OfflineLog::open(flash, ALERTS, RECORDS, &mut store)).err();
        assert!(e.unwrap().data_is_bad());
    }

    #[test]
    fn everything_acked_then_reboot_never_reuses_seq() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let last = {
            let mut log = open(&mut mem, &mut store);
            block_on(async {
                for i in 1..=70 {
                    log.push_record(telem(i), 1, i, &mut store).await.unwrap();
                }
                log.ack_records_through(70).await.unwrap();
            });
            assert!(log.is_empty());
            log.last_seq()
        };
        for boot in 2..5u16 {
            let mut log = open(&mut mem, &mut store);
            assert!(log.is_empty());
            let s = block_on(log.push_record(telem(0), boot, 0, &mut store)).unwrap();
            assert!(s > last, "seq {s} reused after full drain (last {last})");
            block_on(log.ack_records_through(s)).unwrap();
        }
    }

    #[test]
    fn seqs_go_on_above_the_log_after_the_store_was_erased() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        for i in 1..=5 {
            block_on(log.push_record(telem(i), 1, i, &mut store)).unwrap();
        }
        let mut erased = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut erased);
        let seq = block_on(log.push_record(telem(6), 2, 0, &mut erased));
        assert_eq!(seq, Ok(6));
    }

    #[test]
    fn a_log_does_not_open_without_its_seqs() {
        let mut mem = vec![0xFF; TOTAL];
        let flash = MemFlash::new(&mut mem);
        let mut unreadable = None::<&mut InMemoryStateStore>;
        let log = block_on(OfflineLog::open(flash, ALERTS, RECORDS, &mut unreadable));
        assert_eq!(log.err(), Some(LogError::SeqStore));
    }

    #[test]
    fn seqs_are_reserved_again_after_a_failed_save() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        log.set_flash_allowed(false);
        let seq = block_on(log.push_record(telem(1), 1, 1, &mut store)).unwrap();
        log.set_flash_allowed(true);
        store.fail_writes = true;
        let failed = block_on(log.flush(&mut store));
        assert_eq!(failed, Err(LogError::SeqStore));
        store.fail_writes = false;
        block_on(log.flush(&mut store)).unwrap();
        assert!(block_on(store.load_log_seq()).unwrap().seq_ceiling > seq);
    }

    #[test]
    fn seq_store_written_once_per_block() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = CountingStore::default();
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for i in 0..200 {
                log.push_record(telem(i), 1, i, &mut store).await.unwrap();
                if i % 50 == 49 {
                    log.ack_records_through(log.last_seq()).await.unwrap();
                }
            }
        });
        // Seqs 1..=200 with blocks of 64: reservations at 1, 65, 129, 193.
        assert_eq!(store.saves, 4);
        assert_eq!(store.state.seq_ceiling, 193 + LOG_SEQ_BLOCK);
    }

    #[test]
    fn record_range_full_drops_oldest_sets_gap_keeps_alerts() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for s in 1..=4 {
                log.push_alert(alert(s)).await.unwrap();
            }
            // 4 pages of ~102 records each: 500 records overflow.
            for i in 1..=500 {
                log.push_record(telem(i), 1, i, &mut store).await.unwrap();
            }
        });
        assert!(log.history_gap());
        assert!(log.dropped_records() > 0);
        let seqs = all_seqs(&mut log);
        assert_strictly_increasing(&seqs);
        assert_eq!(*seqs.last().unwrap(), 500);
        assert_eq!(seqs.len() as u32 + log.dropped_records(), 500);
        assert_eq!(seqs[0], log.first_record_seq());
        assert_eq!(log.alert_count(), 4);
        assert_eq!(log.peek_alert(), Some(alert(1)));
        // The gap flag is persisted with the seq state.
        assert!(block_on(store.load_log_seq()).unwrap().history_gap);
    }

    #[test]
    fn a_full_record_range_makes_room_in_one_pass() {
        // The main loop waits for this push, so its cost may not grow with the records on a
        // page times the pages in the range.
        const PAGES: u32 = 64;
        let mut mem = vec![0xFF; (2 + PAGES as usize) * MEM_FLASH_PAGE];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let records = 2 * PAGE..(2 + PAGES) * PAGE;
        let flash = MemFlash::new(&mut mem);
        let mut log = block_on(OfflineLog::open(flash, ALERTS, records, &mut store)).unwrap();
        let mut reads = 0;
        while log.dropped_records() == 0 {
            let before = log.flash().reads();
            block_on(log.push_record(telem(1), 1, 1, &mut store)).unwrap();
            reads = log.flash().reads() - before;
        }
        assert!(reads < 2_000, "{reads} flash reads for one record");
        assert_eq!(log.first_record_seq(), log.dropped_records() + 1);
    }

    #[test]
    fn alert_flash_error_is_staged_for_retry() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        log.flash_mut().fail_after(0);
        let r = block_on(log.push_alert(alert(1)));
        assert_eq!(r, Ok(AlertPushResult::Staged));
        // So is the next one, although the first still cannot be written.
        let r = block_on(log.push_alert(alert(2)));
        assert_eq!(r, Ok(AlertPushResult::Staged));
        assert_eq!(log.alert_count(), 2);
        assert_eq!(log.dropped_alerts(), 0);
    }

    #[test]
    fn an_alert_waits_in_ram_when_the_flash_is_found_corrupted() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            log.push_alert(alert(1)).await.unwrap();
            // The second page claims to be in use while the first still is.
            log.flash_mut().write(PAGE, &[0; 4]).await.unwrap();
            let mut seq = 1;
            let not_stored = loop {
                seq += 1;
                let pushed = log.push_alert(alert(seq)).await;
                if pushed != Ok(AlertPushResult::Stored) {
                    break pushed;
                }
            };
            assert_eq!(log.flush(&mut store).await, Err(LogError::Corrupted));
            assert_eq!(not_stored, Ok(AlertPushResult::Staged));
            assert_eq!(log.alert_count(), seq);
        });
    }

    #[test]
    fn a_short_alert_does_not_overtake_one_that_no_longer_fits() {
        let short = |seq| StoredAlert {
            alert: AlertEvent::RemoteStartExpired,
            ..alert(seq)
        };
        let long = |seq| StoredAlert {
            alert: AlertEvent::OtaCompleted {
                firmware_version: 1,
            },
            ..alert(seq)
        };
        // How many short ones are on the second page decides how much room is left at its end.
        const ON_SECOND_PAGE: u32 = 70;
        let mut left_room = false;
        for shorts in 0..32 {
            let mut mem = vec![0xFF; TOTAL];
            let mut store = InMemoryStateStore::new(PersistentState::default());
            let mut log = open(&mut mem, &mut store);
            block_on(async {
                let mut seq = 0;
                loop {
                    seq += 1;
                    let next = if (ON_SECOND_PAGE..ON_SECOND_PAGE + shorts).contains(&seq) {
                        short(seq)
                    } else {
                        long(seq)
                    };
                    if log.push_alert(next).await == Ok(AlertPushResult::Staged) {
                        break;
                    }
                }
                let pushed = log.push_alert(short(seq + 1)).await;
                assert_eq!(pushed, Ok(AlertPushResult::Staged), "{shorts} short ones");
                assert_eq!(log.staged_counts().0, 2);
                left_room |= log.write_alert(&short(seq + 1)).await.unwrap();
            });
        }
        assert!(left_room, "a short one never fitted");
    }

    #[test]
    fn a_flush_with_nothing_to_do_leaves_flash_alone() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            log.push_alert(alert(1)).await.unwrap();
            log.push_record(telem(1), 1, 1, &mut store).await.unwrap();
            // The main loop flushes on every pass.
            let used = (log.flash().reads(), log.flash().mutating_ops());
            log.flush(&mut store).await.unwrap();
            assert_eq!((log.flash().reads(), log.flash().mutating_ops()), used);
        });
    }

    #[test]
    fn an_acknowledged_record_is_not_sent_again_while_it_is_still_in_flash() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for i in 1..=3 {
                log.push_record(telem(i), 1, i, &mut store).await.unwrap();
            }
            log.set_flash_allowed(false);
            log.ack_records_through(2).await.unwrap();
            log.set_flash_allowed(true);
        });
        assert_eq!(log.flash_record_count(), 3);
        assert_eq!(all_seqs(&mut log), [3]);
        assert!(!log.is_empty(), "one record waits");
    }

    #[test]
    fn an_acknowledged_record_that_makes_room_is_no_loss() {
        const ACKED: u32 = 50;
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for i in 1..=ACKED {
                log.push_record(telem(i), 1, i, &mut store).await.unwrap();
            }
            log.set_flash_allowed(false);
            log.ack_records_through(ACKED).await.unwrap();
            log.set_flash_allowed(true);
            // No flush: the acknowledged ones are still in flash when it is full.
            while log.first_record_seq() == 1 {
                log.push_record(telem(1), 1, 1, &mut store).await.unwrap();
            }
        });
        assert!(log.first_record_seq() > ACKED + 1);
        assert_eq!(log.dropped_records(), log.first_record_seq() - 1 - ACKED);
    }

    #[test]
    fn records_that_cannot_be_written_wait_in_ram_until_it_is_full() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        log.flash_mut().fail_after(0);
        for held in 1..=STAGED_RECORDS {
            block_on(log.push_record(telem(1), 1, 1, &mut store)).unwrap();
            assert_eq!(log.staged_counts(), (0, held));
        }
        assert!(!log.history_gap());
        block_on(log.push_record(telem(1), 1, 1, &mut store)).unwrap();
        assert!(
            log.history_gap(),
            "the dropped seq must be reported as a gap"
        );
    }

    #[test]
    fn a_record_whose_seq_cannot_be_saved_waits_in_ram() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        store.fail_writes = true;
        let seq = block_on(log.push_record(telem(1), 1, 1, &mut store)).unwrap();
        store.fail_writes = false;
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(all_seqs(&mut log), [seq]);
        assert!(!log.history_gap());
    }

    #[test]
    fn a_record_that_can_never_be_written_sets_the_gap_flag() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        let (flash, foreign) = (log.flash_mut(), [0x5A; 2 * ITEM_BUF]);
        block_on(queue::push(
            flash,
            RECORDS,
            &mut NoCache::new(),
            &foreign,
            false,
        ))
        .unwrap();
        // Once the range is full its oldest item has to go, and that one cannot be read.
        let error =
            (1..=500).find_map(|i| block_on(log.push_record(telem(i), 1, i, &mut store)).err());
        assert_eq!(error, Some(LogError::Encode));
        assert!(log.history_gap());
    }

    #[test]
    fn alert_range_full_is_refused_and_counted() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        let mut results = Vec::new();
        block_on(async {
            log.push_record(telem(1), 1, 1, &mut store).await.unwrap();
            for s in 1..=200 {
                results.push(log.push_alert(alert(s)).await.unwrap());
            }
        });
        let stored = results
            .iter()
            .filter(|r| **r == AlertPushResult::Stored)
            .count();
        let staged = results
            .iter()
            .filter(|r| **r == AlertPushResult::Staged)
            .count();
        let refused = results
            .iter()
            .filter(|r| **r == AlertPushResult::Refused)
            .count();
        assert!(stored > 50, "{stored}");
        assert_eq!(staged, STAGED_ALERTS);
        assert_eq!(refused, 200 - stored - staged);
        assert_eq!(log.dropped_alerts() as usize, refused);
        assert_eq!(all_seqs(&mut log), vec![1], "records untouched");
        // Space comes back a whole page at a time: a few acks are not enough.
        block_on(ack_alerts_through(&mut log, 5)).unwrap();
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(log.staged_counts().0, STAGED_ALERTS);
        assert_eq!(log.peek_alert().unwrap().alert_seq, 6);
        // Acking the first page's worth frees it; flush moves the staged alerts in order.
        let first_page = (stored / 2) as u32;
        block_on(ack_alerts_through(&mut log, first_page)).unwrap();
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(log.staged_counts().0, 0);
        let mut seen = Vec::new();
        while let Some(a) = log.peek_alert() {
            seen.push(a.alert_seq);
            block_on(log.ack_alert(a.alert_seq)).unwrap();
        }
        let expect: Vec<u32> = (first_page + 1..=(stored + staged) as u32).collect();
        assert_eq!(seen, expect);
    }

    #[test]
    fn staging_while_flash_disallowed_then_flush() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            log.push_alert(alert(1)).await.unwrap();
            log.push_record(telem(1), 1, 1, &mut store).await.unwrap();
        });
        log.set_flash_allowed(false);
        let (r0, w0) = (log.flash().reads(), log.flash().mutating_ops());
        let mut res = Vec::new();
        block_on(async {
            for s in 2..=12 {
                res.push(log.push_alert(alert(s)).await.unwrap());
            }
            for i in 2..=40 {
                log.push_record(telem(i), 1, i, &mut store).await.unwrap();
            }
            // Acks are remembered, not applied.
            log.ack_alert(1).await.unwrap();
            log.ack_records_through(1).await.unwrap();
            let mut c = LogChunk::new(1, 0, 0);
            log.fill_chunk(&mut c, &mut GapFlag::Off).await.unwrap();
            assert!(c.is_empty());
            log.flush(&mut store).await.unwrap();
        });
        assert_eq!(log.flash().reads(), r0, "no flash reads while disallowed");
        assert_eq!(
            log.flash().mutating_ops(),
            w0,
            "no flash writes while disallowed"
        );
        assert_eq!(
            &res[..STAGED_ALERTS],
            &[AlertPushResult::Staged; STAGED_ALERTS]
        );
        assert!(res[STAGED_ALERTS..]
            .iter()
            .all(|r| *r == AlertPushResult::Refused));
        // The flash head (1) is acked and was the only flash alert: staged alerts are next.
        assert_eq!(log.peek_alert().unwrap().alert_seq, 2);
        // 39 staged records into 32 slots: the oldest 7 dropped.
        assert_eq!(log.staged_counts(), (STAGED_ALERTS, STAGED_RECORDS));
        assert_eq!(log.record_count(), 1 + STAGED_RECORDS as u32);
        assert!(log.history_gap());
        assert_eq!(log.dropped_records(), 7);

        log.set_flash_allowed(true);
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(log.staged_counts(), (0, 0));
        assert_eq!(all_seqs(&mut log), (9..=40).collect::<Vec<_>>());
        let mut alerts = Vec::new();
        while let Some(a) = log.peek_alert() {
            alerts.push(a.alert_seq);
            block_on(log.ack_alert(a.alert_seq)).unwrap();
        }
        assert_eq!(alerts, (2..=9).collect::<Vec<_>>());
    }

    #[test]
    fn an_ack_removes_only_that_alert() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        // Left from epoch 50; this boot numbers its alerts from a lower epoch.
        let old = 50 << 16 | 3;
        let new = 1 << 16 | 1;
        block_on(async {
            log.push_alert(alert(old)).await.unwrap();
            log.push_alert(alert(new)).await.unwrap();
            log.ack_alert(old).await.unwrap();
        });
        assert_eq!(log.peek_alert(), Some(alert(new)));
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(log.alert_count(), 1);
        let log = open(&mut mem, &mut store);
        assert_eq!(log.peek_alert(), Some(alert(new)), "still in flash, unsent");
    }

    #[test]
    fn an_ack_removes_only_that_alert_from_ram() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        log.set_flash_allowed(false);
        block_on(async {
            log.push_alert(alert(1)).await.unwrap();
            log.push_alert(alert(2)).await.unwrap();
            log.ack_alert(2).await.unwrap();
        });
        assert_eq!(log.peek_alert(), Some(alert(1)));
        assert_eq!(log.alert_count(), 1);
        assert!(!log.is_empty(), "one alert waits");
    }

    #[test]
    fn an_ack_removes_one_of_two_alerts_with_the_same_number() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        // The log may hold two alerts with one number.
        let alerts = [1, 2].map(|mono_s| StoredAlert { mono_s, ..alert(7) });
        for stored in alerts {
            block_on(log.push_alert(stored)).unwrap();
        }
        for (first, left) in alerts.into_iter().zip([1, 0]) {
            assert_eq!(log.peek_alert(), Some(first));
            block_on(log.ack_alert(7)).unwrap();
            assert_eq!(log.alert_count(), left);
        }
        assert!(open(&mut mem, &mut store).is_empty());
    }

    #[test]
    fn records_are_flushed_although_the_alerts_fail() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            log.push_alert(alert(1)).await.unwrap();
            log.set_flash_allowed(false);
            log.ack_alert(1).await.unwrap();
            log.push_record(telem(1), 1, 1, &mut store).await.unwrap();
            log.set_flash_allowed(true);
            // The first read belongs to the acked alert.
            log.flash_mut().fail_next_read();
            assert_eq!(log.flush(&mut store).await, Err(LogError::Storage));
        });
        assert_eq!(log.staged_counts(), (0, 0));
        assert_eq!(all_seqs(&mut log), vec![1]);
    }

    #[test]
    fn deferred_ack_hides_uncached_alerts_until_flush() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        block_on(async {
            for s in 1..=3 {
                log.push_alert(alert(s)).await.unwrap();
            }
        });
        log.set_flash_allowed(false);
        block_on(log.ack_alert(1)).unwrap();
        assert_eq!(log.peek_alert(), None, "alert 2 is only in flash");
        // One raised meanwhile is in RAM: it does not wait for the hidden ones.
        block_on(log.push_alert(alert(4))).unwrap();
        assert_eq!(log.peek_alert(), Some(alert(4)));
        block_on(log.ack_alert(4)).unwrap();
        assert_eq!(log.peek_alert(), None);
        log.set_flash_allowed(true);
        block_on(log.flush(&mut store)).unwrap();
        assert_eq!(log.peek_alert(), Some(alert(2)));
        assert_eq!(log.alert_count(), 2);
    }

    #[test]
    fn a_failed_read_during_an_ack_hides_no_alert_from_the_count() {
        for reads in 0.. {
            let mut mem = vec![0xFF; TOTAL];
            let mut store = InMemoryStateStore::new(PersistentState::default());
            let mut log = open(&mut mem, &mut store);
            block_on(log.push_alert(alert(1))).unwrap();
            block_on(log.push_alert(alert(2))).unwrap();
            log.flash_mut().fail_read_after(reads);
            let acked = block_on(log.ack_alert(1));
            assert_eq!(log.alert_count(), 1, "read {reads} failed");
            if acked.is_ok() {
                assert!(reads > 0);
                break;
            }
        }
    }

    #[test]
    fn history_gap_survives_reboot_and_clears_by_epoch() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        {
            let mut log = open(&mut mem, &mut store);
            block_on(async {
                for i in 1..=500 {
                    log.push_record(telem(i), 1, i, &mut store).await.unwrap();
                }
            });
            assert!(log.history_gap());
        }
        let mut log = open(&mut mem, &mut store);
        assert!(log.history_gap());
        let e = log.gap_epoch();
        block_on(log.push_record(telem(0), 2, 0, &mut store)).unwrap();
        log.clear_history_gap(e.wrapping_add(1));
        assert!(log.history_gap(), "stale epoch must not clear");
        log.clear_history_gap(log.gap_epoch());
        assert!(!log.history_gap());
        block_on(log.flush(&mut store)).unwrap();
        assert!(!block_on(store.load_log_seq()).unwrap().history_gap);
    }

    #[test]
    fn anchors_found_on_open() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        {
            let mut log = open(&mut mem, &mut store);
            let ev = LogBody::Event(LogEvent::Anchor {
                utc_unix: 1_800_000_000,
            });
            block_on(log.push_record(ev, 3, 100, &mut store)).unwrap();
        }
        let log = open(&mut mem, &mut store);
        assert_eq!(
            log.anchor_for(3),
            Some(BootAnchor {
                boot_id: 3,
                mono_s: 100,
                utc_unix: 1_800_000_000
            })
        );
        assert_eq!(log.anchor_for(4), None);
    }

    #[test]
    fn the_anchors_of_the_newest_boots_are_kept() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let mut log = open(&mut mem, &mut store);
        let newest = BOOT_ANCHORS as u16 + 1;
        for boot in 1..=newest {
            let ev = LogBody::Event(LogEvent::Anchor { utc_unix: 1 });
            block_on(log.push_record(ev, boot, 0, &mut store)).unwrap();
        }
        assert_eq!(log.anchor_for(1), None);
        assert!((2..=newest).all(|boot| log.anchor_for(boot).is_some()));
    }

    #[test]
    fn bad_ranges_rejected() {
        let mut mem = vec![0xFF; TOTAL];
        let mut store = InMemoryStateStore::new(PersistentState::default());
        let r = block_on(OfflineLog::open(
            MemFlash::new(&mut mem),
            0..PAGE,
            PAGE..3 * PAGE,
            &mut store,
        ));
        assert_eq!(r.err(), Some(LogError::BadRange));
        let r = block_on(OfflineLog::open(
            MemFlash::new(&mut mem),
            0..2 * PAGE,
            PAGE..3 * PAGE,
            &mut store,
        ));
        assert_eq!(r.err(), Some(LogError::BadRange));
        // Two pages each, side by side in either order.
        for (alerts, records) in [
            (0..2 * PAGE, 2 * PAGE..4 * PAGE),
            (2 * PAGE..4 * PAGE, 0..2 * PAGE),
        ] {
            let flash = MemFlash::new(&mut mem);
            assert!(block_on(OfflineLog::open(flash, alerts, records, &mut store)).is_ok());
        }
    }

    #[test]
    fn mem_flash_semantics() {
        use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};
        let mut mem = vec![0u8; 2 * MEM_FLASH_PAGE];
        let mut f = MemFlash::erased(&mut mem);
        block_on(async {
            let mut b = [0u8; 4];
            f.read(0, &mut b).await.unwrap();
            assert_eq!(b, [0xFF; 4]);
            f.write(0, &[0xF0, 0x0F, 0xFF, 0x00]).await.unwrap();
            f.write(0, &[0x3C, 0xFF, 0x00, 0xFF]).await.unwrap();
            f.read(0, &mut b).await.unwrap();
            assert_eq!(b, [0x30, 0x0F, 0x00, 0x00], "writes only clear bits");
            assert_eq!(f.write(2, &[0; 4]).await, Err(MemFlashError::NotAligned));
            assert_eq!(f.write(0, &[0; 3]).await, Err(MemFlashError::NotAligned));
            assert_eq!(f.erase(0, 100).await, Err(MemFlashError::NotAligned));
            assert_eq!(
                f.write(2 * MEM_FLASH_PAGE as u32, &[0; 4]).await,
                Err(MemFlashError::OutOfBounds)
            );
            f.erase(0, PAGE).await.unwrap();
            f.read(0, &mut b).await.unwrap();
            assert_eq!(b, [0xFF; 4]);
            f.fail_after(0);
            assert_eq!(f.write(0, &[0; 8]).await, Err(MemFlashError::PowerLoss));
            assert!(f.power_lost());
            assert_eq!(f.read(0, &mut b).await, Err(MemFlashError::PowerLoss));
        });
        assert_eq!(
            &mem[..8],
            &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF],
            "torn write"
        );
    }

    /// Checks a log reopened after a power loss: it opens, its seqs are strictly increasing,
    /// it holds every record in `must` and nothing outside `may`, and it accepts new pushes
    /// with a seq above everything it holds.
    fn check_recovered(mem: &mut [u8], store: &mut InMemoryStateStore, must: &[u32], may_max: u32) {
        let mut log = open(mem, store);
        let seqs = all_seqs(&mut log);
        assert_strictly_increasing(&seqs);
        for s in must {
            assert!(
                seqs.contains(s),
                "lost acknowledged-durable record {s}: {seqs:?}"
            );
        }
        assert!(seqs.iter().all(|s| *s <= may_max));
        let n = block_on(log.push_record(telem(0), 9, 0, store)).unwrap();
        assert!(n > may_max);
        let again = all_seqs(&mut log);
        assert_eq!(*again.last().unwrap(), n);
        assert_strictly_increasing(&again);
    }

    #[test]
    fn power_loss_at_every_write_during_push() {
        // Count the writes and erases of the run without a fault, including a full
        // record range (pops on overflow).
        let run =
            |mem: &mut Vec<u8>, fail_at: Option<u32>| -> (u32, Vec<u32>, InMemoryStateStore) {
                mem.fill(0xFF);
                let mut store = InMemoryStateStore::new(PersistentState::default());
                let mut ok = Vec::new();
                let ops;
                {
                    let mut log = open(mem, &mut store);
                    if let Some(k) = fail_at {
                        log.flash_mut().fail_after(k);
                    }
                    block_on(async {
                        for i in 1..=300u32 {
                            log.push_record(telem(i), 1, i, &mut store).await.unwrap();
                            if log.staged_counts().1 > 0 {
                                break;
                            }
                            ok.push(i);
                            if i % 37 == 0 {
                                log.push_alert(alert(i)).await.unwrap();
                            }
                        }
                    });
                    ops = log.flash().mutating_ops();
                }
                (ops, ok, store)
            };
        let mut mem = vec![0xFF; TOTAL];
        let (total, _, _) = run(&mut mem, None);
        assert!(total > 300);
        for k in 0..total {
            let (_, ok, mut store) = run(&mut mem, Some(k));
            // Records that went to flash and were not dropped for space must survive.
            let must: Vec<u32> = ok
                .iter()
                .copied()
                .filter(|s| *s + 250 > ok.len() as u32)
                .collect();
            let max = ok.last().copied().unwrap_or(0) + 1;
            check_recovered(&mut mem, &mut store, &must, max);
        }
    }

    #[test]
    fn power_loss_at_every_write_during_ack() {
        let mut mem = vec![0xFF; TOTAL];
        let mut base = vec![0xFF; TOTAL];
        let mut base_store = InMemoryStateStore::new(PersistentState::default());
        {
            let mut log = open(&mut base, &mut base_store);
            block_on(async {
                for i in 1..=200 {
                    log.push_record(telem(i), 1, i, &mut base_store)
                        .await
                        .unwrap();
                }
                for s in 1..=5 {
                    log.push_alert(alert(s)).await.unwrap();
                }
            });
        }
        let ack = |mem: &mut [u8], store: &mut InMemoryStateStore, fail: Option<u32>| -> u32 {
            let mut log = open(mem, store);
            if let Some(k) = fail {
                log.flash_mut().fail_after(k);
            }
            let _ = block_on(async {
                log.ack_records_through(150).await?;
                ack_alerts_through(&mut log, 3).await
            });
            log.flash().mutating_ops()
        };
        mem.copy_from_slice(&base);
        let mut store = InMemoryStateStore::new(PersistentState::default());
        block_on(store.save_log_seq(&block_on(base_store.load_log_seq()).unwrap())).unwrap();
        let total = ack(&mut mem, &mut store, None);
        assert!(total >= 153);
        for k in 0..total {
            mem.copy_from_slice(&base);
            ack(&mut mem, &mut store, Some(k));
            // Records 151..=200 are unacked and must all survive; some of 1..=150 may remain.
            let must: Vec<u32> = (151..=200).collect();
            {
                let mut log = open(&mut mem, &mut store);
                let a = log.peek_alert().unwrap().alert_seq;
                assert!((1..=4).contains(&a));
                // Re-acking after the reboot finishes the job.
                block_on(log.ack_records_through(150)).unwrap();
                block_on(ack_alerts_through(&mut log, 3)).unwrap();
                assert_eq!(all_seqs(&mut log), must);
                assert_eq!(log.peek_alert(), Some(alert(4)));
            }
            mem.copy_from_slice(&base);
            ack(&mut mem, &mut store, Some(k));
            check_recovered(&mut mem, &mut store, &must, 200);
        }
    }
}
