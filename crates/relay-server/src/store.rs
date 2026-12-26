//! Append-only JSON-lines persistence (one file per record kind).
//!
//! Every record is one JSON object on one line. Appends are written in a single `write_all`,
//! flushed, and `fsync`ed before returning, so an acknowledged record survives a crash. On load,
//! unparsable lines (for example a torn final line after power loss) are skipped with a log
//! message and a missing trailing newline is healed so the next append starts on a fresh line.
//! The caller resolves last-write-wins kinds: it sees the lines in file order.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::ops::Deref;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

/// Record kind; each kind has its own `<kind>.jsonl` file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// First reliable gauge and price per vehicle.
    Opening,
    /// Start times observed live for later offline uploads.
    IdleAnchors,
    /// Final remote start measurements.
    Idle,
    /// Manual purchases and their idempotency keys.
    Manual,
    RemovedRefuels,
    /// Completed drives.
    Trips,
    /// Detected fill-ups.
    Refuels,
    /// User corrections to fill-ups (actual litres and total).
    RefuelEdits,
    /// Per-zone price history from NSERB.
    Prices,
    /// Per-device settings (last write wins).
    Settings,
    /// Per-device maintenance record (last write wins).
    Maintenance,
    /// Cached forecast per device (last write wins).
    Weather,
    /// APNs device tokens per device (add and remove records, replayed in order).
    PushTokens,
    /// Offline log records uploaded via `LogPush` (deduplicated by seq on load).
    LogRecords,
    /// Alerts received via `AlertPush`, one line per new alert (by `alert_seq` and content).
    LogAlerts,
    /// Per-device records acked-through cursor (last write wins).
    LogCursors,
    /// Per-device, per-boot UTC anchors (last write wins).
    LogAnchors,
    /// Handshakes already accepted, so that a copy is never accepted again.
    Handshakes,
}

impl Kind {
    fn file_name(self) -> &'static str {
        match self {
            Kind::Opening => "fuel_openings.jsonl",
            Kind::IdleAnchors => "idle_anchors.jsonl",
            Kind::Idle => "idle.jsonl",
            Kind::Manual => "manual_refuels.jsonl",
            Kind::RemovedRefuels => "removed_refuels.jsonl",
            Kind::Trips => "trips.jsonl",
            Kind::Refuels => "refuels.jsonl",
            Kind::RefuelEdits => "refuel_edits.jsonl",
            Kind::Prices => "prices.jsonl",
            Kind::Settings => "settings.jsonl",
            Kind::Maintenance => "maintenance.jsonl",
            Kind::Weather => "weather.jsonl",
            Kind::PushTokens => "push_tokens.jsonl",
            Kind::LogRecords => "log_records.jsonl",
            Kind::LogAlerts => "log_alerts.jsonl",
            Kind::LogCursors => "log_cursors.jsonl",
            Kind::LogAnchors => "log_anchors.jsonl",
            Kind::Handshakes => "handshakes.jsonl",
        }
    }
}

/// One JSON object per line, each line ended.
fn to_lines(values: &[Value]) -> std::io::Result<Vec<u8>> {
    let mut lines = Vec::new();
    for v in values {
        serde_json::to_writer(&mut lines, v).map_err(std::io::Error::other)?;
        lines.push(b'\n');
    }
    Ok(lines)
}

pub(crate) fn to_values<T: Serialize>(items: impl IntoIterator<Item = T>) -> Vec<Value> {
    items
        .into_iter()
        .filter_map(|t| serde_json::to_value(t).ok())
        .collect()
}

/// Options that create a file only the relay's own user can read.
fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.create(true).mode(0o600);
    options
}

/// The contents of a data file, empty when there is none yet. A torn final line gets its end, so
/// the next append starts on its own line.
fn read_and_heal(path: &Path) -> std::io::Result<Vec<u8>> {
    let raw = match fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        read => read?,
    };
    if raw.last().is_some_and(|last| *last != b'\n') {
        let mut f = OpenOptions::new().append(true).open(path)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
    }
    Ok(raw)
}

/// JSON-lines store rooted at a data directory, or a no-op in-memory store.
#[derive(Clone, Debug, Default)]
pub struct Store {
    dir: Option<PathBuf>,
}

/// A record that is in its file. Only this module makes one, so whoever holds it knows that the
/// write worked.
#[derive(Debug, Serialize)]
pub(crate) struct Saved<T>(T);

impl<T> Deref for Saved<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl Store {
    /// A store that persists nothing (tests and simulators).
    pub(crate) fn memory() -> Self {
        Self { dir: None }
    }

    /// Opens (creating if needed) a store in `dir`. What it creates only the relay's own user can
    /// read: the files hold where the car has been.
    pub fn open(dir: impl AsRef<Path>) -> std::io::Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir.as_ref())?;
        Ok(Self {
            dir: Some(dir.as_ref().to_path_buf()),
        })
    }

    fn path(&self, kind: Kind) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(kind.file_name()))
    }

    /// Appends one record: write, flush, fsync.
    pub(crate) fn append(&self, kind: Kind, value: &Value) -> std::io::Result<()> {
        self.append_many(kind, std::slice::from_ref(value))
    }

    /// Appends several records in one `write_all`, then flush and fsync. A crash can leave a
    /// prefix of them (plus a torn line, skipped on load), never a reordering.
    pub(crate) fn append_many(&self, kind: Kind, values: &[Value]) -> std::io::Result<()> {
        self.append_with(kind, values, |file, lines| file.write_all(lines))
    }

    /// A failed write is cut off again, so a torn line cannot swallow the next append. The
    /// caller must not append to one kind from two threads at once: the relay does so only
    /// under its state lock, and [`crate::push_tokens::PushTokens`] under its own.
    fn append_with(
        &self,
        kind: Kind,
        values: &[Value],
        write: impl FnOnce(&mut fs::File, &[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let Some(path) = self.path(kind) else {
            return Ok(());
        };
        if values.is_empty() {
            return Ok(());
        }
        let lines = to_lines(values)?;
        let mut f = private_file().append(true).open(path)?;
        let before = f.metadata()?.len();
        let result = write(&mut f, &lines)
            .and_then(|()| f.flush())
            .and_then(|()| f.sync_all());
        if result.is_err() {
            f.set_len(before)?;
            f.sync_all()?;
        }
        result
    }

    /// Replaces every record of `kind` with `values` (compaction): writes a temporary file,
    /// fsyncs it, renames it over the old file and fsyncs the directory. A crash leaves either
    /// the old or the new file whole.
    pub(crate) fn rewrite(&self, kind: Kind, values: &[Value]) -> std::io::Result<()> {
        let (Some(dir), Some(path)) = (self.dir.as_ref(), self.path(kind)) else {
            return Ok(());
        };
        let tmp = dir.join(format!("{}.tmp", kind.file_name()));
        let lines = to_lines(values)?;
        {
            let mut f = private_file().write(true).truncate(true).open(&tmp)?;
            f.write_all(&lines)?;
            f.flush()?;
            f.sync_all()?;
        }
        fs::rename(&tmp, &path)?;
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    /// Rewrites the file of `kind` with the rows that are `held`, if it has at least `spare` more
    /// than those. Returns how many rows it has now. A failure is only logged: the file then keeps
    /// the rows that nothing needs.
    pub(crate) fn compact<T: Serialize>(
        &self,
        kind: Kind,
        held: impl Iterator<Item = T> + Clone,
        rows: usize,
        spare: usize,
    ) -> usize {
        let needed = held.clone().count();
        if rows < needed + spare {
            return rows;
        }
        match self.rewrite(kind, &to_values(held)) {
            Ok(()) => needed,
            Err(e) => {
                eprintln!("relay store: compaction of {kind:?} failed: {e}");
                rows
            }
        }
    }

    /// Appends a serializable record. A failure is logged here as well as returned, so a caller
    /// that can do nothing about it may ignore the result.
    pub(crate) fn append_logged<T: Serialize>(
        &self,
        kind: Kind,
        record: &T,
    ) -> std::io::Result<()> {
        serde_json::to_value(record)
            .map_err(std::io::Error::other)
            .and_then(|v| self.append(kind, &v))
            .inspect_err(|e| eprintln!("relay store: append to {} failed: {e}", kind.file_name()))
    }

    /// Appends `record`. After an error, which names the file, it is not in there.
    pub(crate) fn save<T: Serialize>(&self, kind: Kind, record: T) -> std::io::Result<Saved<T>> {
        let value = serde_json::to_value(&record).map_err(std::io::Error::other)?;
        self.append(kind, &value)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", kind.file_name())))?;
        Ok(Saved(record))
    }

    /// Loads every parsable record of `kind` in file order. A file that is not there yet has no
    /// records. One that cannot be read is an error, never "no records": the relay would hand out
    /// numbers that are taken and forget what it has already seen.
    pub(crate) fn load(&self, kind: Kind) -> std::io::Result<Vec<Value>> {
        let Some(path) = self.path(kind) else {
            return Ok(Vec::new());
        };
        let raw = read_and_heal(&path)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let mut out = Vec::new();
        for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            match serde_json::from_slice::<Value>(line) {
                Ok(v) => out.push(v),
                Err(e) => eprintln!(
                    "relay store: skipping corrupt line {} of {}: {e}",
                    i + 1,
                    kind.file_name()
                ),
            }
        }
        Ok(out)
    }

    /// Loads and deserializes every record of `kind`, skipping records that do not match `T`.
    pub(crate) fn load_as<T: DeserializeOwned>(&self, kind: Kind) -> std::io::Result<Vec<T>> {
        Ok(self
            .load(kind)?
            .into_iter()
            .filter_map(|v| match serde_json::from_value::<T>(v) {
                Ok(t) => Some(t),
                Err(e) => {
                    eprintln!("relay store: skipping bad {} record: {e}", kind.file_name());
                    None
                }
            })
            .collect())
    }

    /// As [`Store::load_as`], for records that an answer to the car is made from.
    pub(crate) fn load_saved<T: DeserializeOwned>(
        &self,
        kind: Kind,
    ) -> std::io::Result<Vec<Saved<T>>> {
        Ok(self.load_as(kind)?.into_iter().map(Saved).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "relay-store-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn a_partly_written_append_is_cut_off_before_the_retry() {
        let first = [json!({"n": 1})];
        let next = [json!({"n": 2, "text": "a longer line"}), json!({"n": 3})];
        for kind in [Kind::Trips, Kind::Idle, Kind::RefuelEdits, Kind::LogRecords] {
            let dir = temp_dir(kind.file_name());
            let store = Store::open(&dir).unwrap();
            store.append_many(kind, &first).unwrap();
            let result = store.append_with(kind, &next, |file, lines| {
                file.write_all(&lines[..10])?;
                Err(std::io::Error::other("disk full"))
            });
            assert!(result.is_err());
            store.append_many(kind, &next).unwrap();
            let loaded = Store::open(&dir).unwrap().load(kind).unwrap();
            assert_eq!(loaded, [&first[..], &next[..]].concat(), "{kind:?}");
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_record_is_saved_only_when_it_is_in_its_file() {
        let dir = temp_dir("saved");
        let store = Store::open(&dir).unwrap();
        let file = dir.join("trips.jsonl");
        fs::create_dir(&file).unwrap();
        let error = store.save(Kind::Trips, 7).unwrap_err().to_string();
        assert!(error.starts_with("trips.jsonl: "), "{error}");
        fs::remove_dir(&file).unwrap();
        assert_eq!(*store.save(Kind::Trips, 8).unwrap(), 8);
        let loaded = store.load_saved::<i32>(Kind::Trips).unwrap();
        assert_eq!(loaded.iter().map(|n| **n).collect::<Vec<_>>(), [8]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_is_compacted_once_it_has_enough_rows_to_spare() {
        let dir = temp_dir("compact");
        let store = Store::open(&dir).unwrap();
        let rows = || store.load_as::<i32>(Kind::LogAnchors).unwrap();
        store
            .append_many(Kind::LogAnchors, &to_values([1, 2, 3, 4]))
            .unwrap();
        let compact = |spare| store.compact(Kind::LogAnchors, [3, 4].iter(), 4, spare);
        assert_eq!(compact(3), 4);
        assert_eq!(rows(), [1, 2, 3, 4]);

        let temporary = dir.join("log_anchors.jsonl.tmp");
        fs::create_dir(&temporary).unwrap();
        assert_eq!(compact(2), 4, "the rewrite failed");
        assert_eq!(rows(), [1, 2, 3, 4]);
        fs::remove_dir(&temporary).unwrap();
        assert_eq!(compact(2), 2);
        assert_eq!(rows(), [3, 4]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn append_load_roundtrip_and_torn_line_recovery() {
        let dir = temp_dir("rt");
        let store = Store::open(&dir).unwrap();
        store.append(Kind::Trips, &json!({"a": 1})).unwrap();
        store.append(Kind::Trips, &json!({"a": 2})).unwrap();
        assert_eq!(store.load(Kind::Trips).unwrap().len(), 2);
        assert!(store.load(Kind::Prices).unwrap().is_empty());

        // Simulate a crash mid-write: partial JSON without a newline.
        let path = dir.join("trips.jsonl");
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(br#"{"a": 3"#).unwrap();
        drop(f);
        let loaded = Store::open(&dir).unwrap().load(Kind::Trips).unwrap();
        assert_eq!(loaded.len(), 2, "torn line skipped");
        // Healed: the next append lands on its own line and is readable.
        store.append(Kind::Trips, &json!({"a": 4})).unwrap();
        let loaded = store.load(Kind::Trips).unwrap();
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[2], json!({"a": 4}));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_relay_user_can_read_the_data() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let parent = temp_dir("private");
        let dir = parent.join("data");
        let store = Store::open(&dir).unwrap();
        store.append(Kind::Trips, &json!({})).unwrap();
        store.rewrite(Kind::LogRecords, &[json!({})]).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("trips.jsonl")), 0o600);
        assert_eq!(mode(&dir.join("log_records.jsonl")), 0o600);
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn memory_store_is_a_noop() {
        let s = Store::memory();
        s.append(Kind::Trips, &json!({})).unwrap();
        assert!(s.load(Kind::Trips).unwrap().is_empty());
    }
}
