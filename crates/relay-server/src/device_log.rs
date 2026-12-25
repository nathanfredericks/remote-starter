//! Durable ingest of the device offline log (`LogPush` record chunks).
//!
//! # Records stream
//! The relay keeps one acked-through cursor per device (`0` = nothing stored; seq `0` is
//! reserved). A chunk carries `prev_last_seq`, the device's view of that cursor:
//! - empty chunk: a cursor probe, answered with the current cursor;
//! - `prev_last_seq == cursor`: every record is written durably, then the cursor moves to the
//!   chunk's last seq and is acked;
//! - `prev_last_seq < cursor`: a retransmit or stale chunk; nothing is stored (not even records
//!   above the cursor, which the device re-sends from `cursor + 1`) and the cursor is re-acked;
//! - `prev_last_seq > cursor`: the device only advances `prev_last_seq` on our acks, so the
//!   relay must have lost acked data (restored backup, deleted data dir). The chunk is
//!   accepted, the cursor moves to its last seq and the ack carries `gap_hint = true`, so the
//!   device is never stuck re-sending a chunk the relay can never accept.
//!
//! An ack is sent only after the durable write succeeded; on a write failure nothing is sent
//! and the device retries.
//!
//! # Time placement
//! Each record keeps its raw `boot_id`/`mono_s` plus a derived Unix time: same boot as the
//! chunk → `receipt − (mono_now_s − mono_s)`; otherwise the latest `Anchor` of that
//! `(device, boot_id)` → `anchor.utc + (mono_s − anchor.mono_s)`; otherwise unsynced. An
//! `Anchor` record itself is placed at its own `utc_unix`.
//!
//! # Files (in the data dir) and growth bounds
//! - `log_records.jsonl` ([`LogEntry`]): newest [`LOG_RECORDS_KEEP_PER_DEVICE`] per device are
//!   kept in memory; the file is compacted (atomic rewrite) once it holds that many extra lines.
//! - `log_cursors.jsonl` ([`CursorRecord`]) and `log_anchors.jsonl` ([`AnchorRecord`]): last
//!   write wins; compacted to one line per key at start-up and every
//!   [`SMALL_KIND_COMPACT_LINES`] appended lines.

use std::collections::{HashMap, VecDeque};

use rstart_proto::{
    GpsFix, LogBody, LogChunk, LogEvent, LogRecord, TelemetrySnapshot, MAX_LOG_RECORD_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::clock::Now;
use crate::config::{decode_hex, decode_hex_array, encode_hex};
use crate::store::{to_values, Kind, Saved, Store};
use crate::RelayHandle;

/// Records kept per device in memory (and in the file after compaction).
const LOG_RECORDS_KEEP_PER_DEVICE: usize = 50_000;
/// Cursor and anchor files are compacted after this many appended lines.
const SMALL_KIND_COMPACT_LINES: usize = 1024;

/// How a record's Unix time was derived.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeSource {
    /// Same boot as the chunk: receipt time minus the monotonic distance.
    Receipt,
    /// From an `Anchor` of the record's boot (or the record is that anchor).
    Anchor,
    /// No way to place it; `unix` is `None`.
    Unsynced,
}

/// One stored offline log record (`log_records.jsonl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Hex device id.
    pub device_id: String,
    /// Record seq (strictly increasing per device, may have gaps).
    pub seq: u32,
    /// Boot the record was written in.
    pub boot_id: u16,
    /// Monotonic seconds since that boot when written.
    pub mono_s: u32,
    /// `"telem"`, `"fix"` or `"event"`.
    pub kind: String,
    /// For events: `"ignition_on"`, `"ignition_off"`, `"gnss_fault"` or `"anchor"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// Hex of the record's wire/flash encoding; decode with [`LogEntry::record`].
    pub raw: String,
    /// Relay receipt time, Unix seconds.
    pub received_unix: i64,
    /// `boot_id` of the chunk that carried it.
    pub chunk_boot_id: u16,
    /// `mono_now_s` of the chunk that carried it.
    pub chunk_mono_now_s: u32,
    /// Derived Unix time of the record; `None` when unsynced.
    pub unix: Option<i64>,
    /// How `unix` was derived.
    pub time_source: TimeSource,
}

impl LogEntry {
    /// `at`: when the car wrote it, and how that is known.
    fn new(
        device_id: &[u8; 8],
        rec: &LogRecord,
        chunk: &LogChunk,
        at: (Option<i64>, TimeSource),
        now: Now,
    ) -> std::io::Result<Self> {
        let mut raw = [0u8; MAX_LOG_RECORD_BYTES];
        let len = rec
            .encode(&mut raw)
            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        let (kind, event) = kind_and_event(&rec.body);
        let (unix, time_source) = at;
        Ok(Self {
            device_id: encode_hex(device_id),
            seq: rec.seq,
            boot_id: rec.boot_id,
            mono_s: rec.mono_s,
            kind: kind.to_string(),
            event: event.map(str::to_string),
            raw: encode_hex(&raw[..len]),
            received_unix: now.unix,
            chunk_boot_id: chunk.boot_id,
            chunk_mono_now_s: chunk.mono_now_s,
            unix,
            time_source,
        })
    }

    /// Decodes the stored record.
    pub fn record(&self) -> Option<LogRecord> {
        let bytes = decode_hex(&self.raw).ok()?;
        LogRecord::decode(&bytes).ok().map(|(r, _)| r)
    }
}

/// Records acked-through cursor of a device (`log_cursors.jsonl`, last write wins).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CursorRecord {
    /// Hex device id.
    pub(crate) device_id: String,
    /// Every record with seq up to this one is durably stored (`0` = none).
    pub(crate) records_acked_through: u32,
    /// When written, Unix seconds.
    pub(crate) updated_unix: i64,
}

/// UTC anchor of one boot of a device (`log_anchors.jsonl`, last write per key wins).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct AnchorRecord {
    /// Hex device id.
    device_id: String,
    /// Boot the anchor belongs to.
    boot_id: u16,
    /// Monotonic seconds of that boot at the anchor.
    mono_s: u32,
    /// UTC at `mono_s`, Unix seconds.
    utc_unix: u32,
}

/// What a chunk says about the car now, with the time of each in Unix seconds.
#[derive(Default)]
pub(crate) struct Newest {
    /// The car deleted records that the relay does not have.
    pub(crate) gap: bool,
    pub(crate) snapshot: Option<(i64, TelemetrySnapshot)>,
    pub(crate) fix: Option<(i64, GpsFix)>,
}

impl Newest {
    /// Takes in the next record. Of two from the same second the later one counts.
    fn take(&mut self, body: LogBody, unix: i64) {
        match body {
            LogBody::Telem(s) if self.snapshot.is_none_or(|(held, _)| unix >= held) => {
                self.snapshot = Some((unix, s));
            }
            LogBody::Fix(f) if self.fix.is_none_or(|(held, _)| unix >= held) => {
                self.fix = Some((unix, f));
            }
            _ => {}
        }
    }
}

/// The offline log of each car.
pub(crate) struct DeviceLog {
    store: Store,
    records: HashMap<[u8; 8], VecDeque<LogEntry>>,
    cursors: HashMap<[u8; 8], Saved<CursorRecord>>,
    /// By car and boot.
    anchors: HashMap<([u8; 8], u16), AnchorRecord>,
    /// How many rows each file has. Not all of them count any more.
    record_rows: usize,
    cursor_rows: usize,
    anchor_rows: usize,
    records_kept: usize,
    spare_rows: usize,
}

/// When the car wrote `rec`, and how that is known. `anchor` is the one of its boot.
fn place(
    rec: &LogRecord,
    chunk: &LogChunk,
    anchor: Option<&AnchorRecord>,
    now: Now,
) -> (Option<i64>, TimeSource) {
    if let LogBody::Event(LogEvent::Anchor { utc_unix }) = rec.body {
        return (Some(i64::from(utc_unix)), TimeSource::Anchor);
    }
    if rec.boot_id == chunk.boot_id && rec.mono_s <= chunk.mono_now_s {
        let back = i64::from(chunk.mono_now_s - rec.mono_s);
        return (Some(now.unix.saturating_sub(back)), TimeSource::Receipt);
    }
    let Some(anchor) = anchor else {
        return (None, TimeSource::Unsynced);
    };
    let since = i64::from(rec.mono_s) - i64::from(anchor.mono_s);
    (Some(i64::from(anchor.utc_unix) + since), TimeSource::Anchor)
}

/// The newest anchor of each boot in `chunk`.
fn anchors_in(device_id: &[u8; 8], chunk: &LogChunk) -> HashMap<u16, AnchorRecord> {
    let mut anchors = HashMap::new();
    for rec in chunk.records() {
        if let LogBody::Event(LogEvent::Anchor { utc_unix }) = rec.body {
            let anchor = AnchorRecord {
                device_id: encode_hex(device_id),
                boot_id: rec.boot_id,
                mono_s: rec.mono_s,
                utc_unix,
            };
            anchors.insert(rec.boot_id, anchor);
        }
    }
    anchors
}

fn kind_and_event(body: &LogBody) -> (&'static str, Option<&'static str>) {
    match body {
        LogBody::Telem(_) => ("telem", None),
        LogBody::Fix(_) => ("fix", None),
        LogBody::Event(LogEvent::IgnitionOn) => ("event", Some("ignition_on")),
        LogBody::Event(LogEvent::IgnitionOff) => ("event", Some("ignition_off")),
        LogBody::Event(LogEvent::GnssFault) => ("event", Some("gnss_fault")),
        LogBody::Event(LogEvent::Anchor { .. }) => ("event", Some("anchor")),
    }
}

impl DeviceLog {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let records = store.load_as::<LogEntry>(Kind::LogRecords)?;
        let cursors = store.load_saved::<CursorRecord>(Kind::LogCursors)?;
        let anchors = store.load_as::<AnchorRecord>(Kind::LogAnchors)?;
        let mut log = Self {
            store,
            records: HashMap::new(),
            cursors: HashMap::new(),
            anchors: HashMap::new(),
            record_rows: records.len(),
            cursor_rows: cursors.len(),
            anchor_rows: anchors.len(),
            records_kept: LOG_RECORDS_KEEP_PER_DEVICE,
            spare_rows: SMALL_KIND_COMPACT_LINES,
        };
        log.hold_stored_records(records);
        for cursor in cursors {
            if let Ok(device_id) = decode_hex_array::<8>(&cursor.device_id) {
                log.cursors.insert(device_id, cursor);
            }
        }
        for anchor in anchors {
            if let Ok(device_id) = decode_hex_array::<8>(&anchor.device_id) {
                log.anchors.insert((device_id, anchor.boot_id), anchor);
            }
        }
        log.compact(1, 1);
        Ok(log)
    }

    /// Holds the records of the file. A crash can have left copies in it: the first one counts.
    fn hold_stored_records(&mut self, mut records: Vec<LogEntry>) {
        records.sort_by_key(|r| r.seq);
        for record in records {
            let Ok(device_id) = decode_hex_array::<8>(&record.device_id) else {
                continue;
            };
            let last = self.records.get(&device_id).and_then(VecDeque::back);
            if last.is_none_or(|last| last.seq != record.seq) {
                self.hold(device_id, record);
            }
        }
    }

    fn hold(&mut self, device_id: [u8; 8], record: LogEntry) {
        let held = self.records.entry(device_id).or_default();
        held.push_back(record);
        if held.len() > self.records_kept {
            held.pop_front();
        }
    }

    /// Rewrites each file that has enough rows to spare.
    fn compact(&mut self, spare_records: usize, spare_rows: usize) {
        let store = &self.store;
        let records = self.records.values().flatten();
        self.record_rows =
            store.compact(Kind::LogRecords, records, self.record_rows, spare_records);
        let cursors = self.cursors.values();
        self.cursor_rows = store.compact(Kind::LogCursors, cursors, self.cursor_rows, spare_rows);
        let anchors = self.anchors.values();
        self.anchor_rows = store.compact(Kind::LogAnchors, anchors, self.anchor_rows, spare_rows);
    }

    /// How far the records of a car are stored. `None` when it has none.
    pub(crate) fn cursor(&self, device_id: &[u8; 8]) -> Option<&Saved<CursorRecord>> {
        self.cursors.get(device_id)
    }

    fn acked_through(&self, device_id: &[u8; 8]) -> u32 {
        self.cursor(device_id)
            .map_or(0, |c| c.records_acked_through)
    }

    /// Stores the records of a chunk that continues the log. After an error the cursor is where it
    /// was, so the car sends the chunk again.
    pub(crate) fn ingest(
        &mut self,
        device_id: [u8; 8],
        chunk: &LogChunk,
        now: Now,
    ) -> std::io::Result<Newest> {
        let acked_through = self.acked_through(&device_id);
        let mut newest = Newest::default();
        if chunk.is_empty() || chunk.prev_last_seq < acked_through {
            return Ok(newest);
        }
        newest.gap = chunk.prev_last_seq > acked_through;

        // An anchor counts for every record of its boot, wherever it is in the chunk.
        let new_anchors = anchors_in(&device_id, chunk);
        let mut entries = Vec::with_capacity(usize::from(chunk.count()));
        for rec in chunk.records() {
            let held = || self.anchors.get(&(device_id, rec.boot_id));
            let anchor = new_anchors.get(&rec.boot_id).or_else(held);
            let at = place(&rec, chunk, anchor, now);
            if let (Some(unix), _) = at {
                newest.take(rec.body, unix);
            }
            entries.push(LogEntry::new(&device_id, &rec, chunk, at, now)?);
        }
        let is_held = |a: &AnchorRecord| self.anchors.get(&(device_id, a.boot_id)) == Some(a);
        let changed = new_anchors.into_values().filter(|a| !is_held(a));
        let changed: Vec<_> = changed.collect();
        self.append(device_id, entries, changed, chunk.last_seq(), now)?;
        Ok(newest)
    }

    /// Writes the rows of one chunk, and then holds them.
    fn append(
        &mut self,
        device_id: [u8; 8],
        records: Vec<LogEntry>,
        anchors: Vec<AnchorRecord>,
        last_seq: u32,
        now: Now,
    ) -> std::io::Result<()> {
        // The cursor comes last: after a crash the car sends the chunk again, and the next start
        // drops the copies.
        self.store
            .append_many(Kind::LogRecords, &to_values(&records))?;
        self.store
            .append_many(Kind::LogAnchors, &to_values(&anchors))?;
        let cursor = CursorRecord {
            device_id: encode_hex(&device_id),
            records_acked_through: last_seq,
            updated_unix: now.unix,
        };
        let cursor = self.store.save(Kind::LogCursors, cursor)?;

        self.record_rows += records.len();
        self.anchor_rows += anchors.len();
        self.cursor_rows += 1;
        for record in records {
            self.hold(device_id, record);
        }
        for anchor in anchors {
            self.anchors.insert((device_id, anchor.boot_id), anchor);
        }
        self.cursors.insert(device_id, cursor);
        self.compact(self.records_kept, self.spare_rows);
        Ok(())
    }
}

impl RelayHandle {
    /// Stored offline log records of `device_id` (newest
    /// [`LOG_RECORDS_KEEP_PER_DEVICE`]), oldest seq first.
    pub async fn log_entries(&self, device_id: [u8; 8]) -> Vec<LogEntry> {
        let st = self.state.read().await;
        st.device_log
            .records
            .get(&device_id)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Records acked-through cursor of `device_id` (`0` when nothing is stored).
    pub async fn log_cursor(&self, device_id: [u8; 8]) -> u32 {
        self.state.read().await.device_log.acked_through(&device_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAR: [u8; 8] = [7; 8];

    /// A chunk with a new anchor for boot 1, which is all that the car says.
    fn chunk(seq: u32) -> LogChunk {
        let mut chunk = LogChunk::new(1, 100 * seq, seq - 1);
        let utc_unix = 1_700_000_000 + seq;
        chunk
            .push(&LogRecord {
                seq,
                boot_id: 1,
                mono_s: 100 * seq,
                body: LogBody::Event(LogEvent::Anchor { utc_unix }),
            })
            .unwrap();
        chunk
    }

    /// The car was restarted after a drive. The anchor of that boot comes after what it places,
    /// and counts instead of the one that is stored.
    #[test]
    fn the_last_of_the_newest_records_says_how_the_car_is() {
        let telem = |vbat_mv| {
            LogBody::Telem(TelemetrySnapshot {
                vbat_mv,
                ..Default::default()
            })
        };
        let fix = |accuracy_m| {
            LogBody::Fix(GpsFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                accuracy_m,
                age_s: 0,
            })
        };
        let utc_unix = 1_700_000_000;
        let anchor = LogBody::Event(LogEvent::Anchor { utc_unix });
        let written = [
            (telem(1), 20),
            (telem(2), 20),
            (telem(3), 19),
            (fix(4), 30),
            (fix(5), 30),
            (fix(6), 29),
            (anchor, 10),
        ];
        let mut after_restart = LogChunk::new(2, 5, 1);
        for (seq, (body, mono_s)) in (2..).zip(written) {
            let record = LogRecord {
                seq,
                boot_id: 1,
                mono_s,
                body,
            };
            after_restart.push(&record).unwrap();
        }
        let now = Now {
            unix: 1_800_000_000,
            mono: tokio::time::Instant::now(),
        };
        let mut log = DeviceLog::load(Store::memory()).unwrap();
        log.ingest(CAR, &chunk(1), now).unwrap();
        let newest = log.ingest(CAR, &after_restart, now).unwrap();
        let (at, snapshot) = newest.snapshot.unwrap();
        assert_eq!((at, snapshot.vbat_mv), (1_700_000_010, 2));
        let (at, fix) = newest.fix.unwrap();
        assert_eq!((at, fix.accuracy_m), (1_700_000_020, 5));
    }

    /// The car deletes what the cursor covers, so a write that fails must not leave it ahead.
    #[test]
    fn the_cursor_is_stored_after_what_it_covers() {
        let dir = std::env::temp_dir().join(format!("relay-cursor-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let now = Now {
            unix: 1_000,
            mono: tokio::time::Instant::now(),
        };
        for file in ["log_records.jsonl", "log_anchors.jsonl"] {
            let mut log = DeviceLog::load(store.clone()).unwrap();
            let blocked = dir.join(file);
            std::fs::create_dir(&blocked).unwrap();
            assert!(log.ingest(CAR, &chunk(1), now).is_err(), "{file}");
            std::fs::remove_dir(&blocked).unwrap();
            let restarted = DeviceLog::load(store.clone()).unwrap();
            assert_eq!(restarted.acked_through(&CAR), 0, "{file}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn each_file_is_rewritten_when_enough_rows_do_not_count() {
        let dir = std::env::temp_dir().join(format!("relay-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let now = Now {
            unix: 1_000,
            mono: tokio::time::Instant::now(),
        };
        let mut log = DeviceLog {
            records_kept: 2,
            spare_rows: 3,
            ..DeviceLog::load(store.clone()).unwrap()
        };
        log.ingest([8; 8], &chunk(1), now).unwrap();
        for (seq, records, others) in [
            (1, 2, 2),
            (2, 3, 3),
            (3, 4, 4),
            (4, 3, 2),
            (5, 4, 3),
            (6, 3, 4),
        ] {
            log.ingest(CAR, &chunk(seq), now).unwrap();
            let rows = [Kind::LogRecords, Kind::LogCursors, Kind::LogAnchors]
                .map(|kind| store.load(kind).unwrap().len());
            assert_eq!(rows, [records, others, others], "{seq}");
        }

        let restarted = DeviceLog::load(store).unwrap();
        for log in [log, restarted] {
            let held = |car| {
                let seqs: Vec<_> = log.records[&car].iter().map(|r| r.seq).collect();
                (seqs, log.acked_through(&car), log.anchors[&(car, 1)].mono_s)
            };
            assert_eq!(held([8; 8]), (vec![1], 1, 100));
            assert_eq!(held(CAR), (vec![5, 6], 6, 600));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_compaction_leaves_each_cursor_its_time() {
        let dir = std::env::temp_dir().join(format!("relay-cursors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let rows = [1, 2].map(|n| CursorRecord {
            device_id: encode_hex(&CAR),
            records_acked_through: n,
            updated_unix: i64::from(n) * 100,
        });
        store
            .append_many(Kind::LogCursors, &to_values(&rows))
            .unwrap();
        DeviceLog::load(store.clone()).unwrap();
        let kept = store.load_as::<CursorRecord>(Kind::LogCursors).unwrap();
        assert_eq!(kept, rows[1..]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
