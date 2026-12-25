//! Offline log record, stored alert and log chunk types for flash-backed store-and-forward.
//!
//! A [`LogRecord`] has one encoding that serves both as the at-rest flash item and as the
//! wire form inside [`crate::Packet::LogPush`]. A [`StoredAlert`] is the at-rest item of
//! the alert stream; alerts still go on the wire as [`crate::Packet::AlertPush`].

use crate::errors::{AlertEvent, ProtoError};
use crate::telemetry::TelemetrySnapshot;
use crate::trip::GpsFix;
use crate::wire::{read_alert, read_snapshot, write_alert, write_snapshot, Reader, Writer};

/// Largest encoded [`TelemetrySnapshot`] in bytes (`RemoteRunning` state and a `ParkedFix`).
const MAX_SNAPSHOT_BYTES: usize = 37;

/// Largest encoded [`AlertEvent`] in bytes (`Parked` with a fix).
const MAX_ALERT_BYTES: usize = 20;

/// Common record header: `seq` u32, `boot_id` u16, `mono_s` u32, body kind u8.
const LOG_RECORD_HEADER_BYTES: usize = 4 + 2 + 4 + 1;

/// Maximum encoded size of one [`LogRecord`] in bytes (a `Telem` record with the largest
/// snapshot).
pub const MAX_LOG_RECORD_BYTES: usize = LOG_RECORD_HEADER_BYTES + MAX_SNAPSHOT_BYTES;

/// Maximum encoded size of one [`StoredAlert`] in bytes.
pub const MAX_STORED_ALERT_BYTES: usize = 4 + 2 + 4 + MAX_ALERT_BYTES + MAX_SNAPSHOT_BYTES;

/// Maximum payload of a [`crate::Packet::LogPush`] packet in bytes (excluding the 5-byte
/// wire header).
pub const MAX_LOG_PUSH_PAYLOAD: usize = 480;

/// Fixed [`LogChunk`] header on the wire: `boot_id` u16, `mono_now_s` u32,
/// `prev_last_seq` u32, `first_seq` u32, `count` u8.
pub const LOG_CHUNK_HEADER_BYTES: usize = 2 + 4 + 4 + 4 + 1;

/// Capacity of the encoded record area of a [`LogChunk`] in bytes.
pub const MAX_LOG_CHUNK_BYTES: usize = MAX_LOG_PUSH_PAYLOAD - LOG_CHUNK_HEADER_BYTES;

/// Event kinds recorded in the offline log.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LogEvent {
    /// Ignition switched on.
    IgnitionOn,
    /// Ignition switched off.
    IgnitionOff,
    /// The GNSS receiver failed to produce a fix or stopped responding.
    GnssFault,
    /// Ties this record's `boot_id` and `mono_s` to UTC, written when UTC first becomes
    /// known after boot.
    Anchor {
        /// UTC at `mono_s`, as Unix seconds.
        utc_unix: u32,
    },
}

/// Body of an offline [`LogRecord`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LogBody {
    /// Periodic telemetry snapshot (wire kind 0).
    Telem(TelemetrySnapshot),
    /// GNSS position with accuracy (wire kind 1).
    Fix(GpsFix),
    /// Discrete event (wire kind 2).
    Event(LogEvent),
}

/// One self-contained item of the records stream.
///
/// Encoding: `[seq u32][boot_id u16][mono_s u32][kind u8][body]`, little-endian.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LogRecord {
    /// Per-device record sequence number, strictly increasing across boots. `0` is
    /// reserved to mean "nothing yet" in cursors.
    pub seq: u32,
    /// Boot counter at the time the record was written.
    pub boot_id: u16,
    /// Monotonic seconds since boot `boot_id` when the record was written.
    pub mono_s: u32,
    /// Record payload.
    pub body: LogBody,
}

fn write_fix(w: &mut Writer<'_>, f: &GpsFix) -> Result<(), ProtoError> {
    w.write_i32(f.lat_e7)?;
    w.write_i32(f.lon_e7)?;
    w.write_u16(f.accuracy_m)?;
    w.write_u16(f.age_s)
}

fn read_fix(r: &mut Reader<'_>) -> Result<GpsFix, ProtoError> {
    Ok(GpsFix {
        lat_e7: r.read_i32()?,
        lon_e7: r.read_i32()?,
        accuracy_m: r.read_u16()?,
        age_s: r.read_u16()?,
    })
}

fn write_log_event(w: &mut Writer<'_>, ev: LogEvent) -> Result<(), ProtoError> {
    match ev {
        LogEvent::IgnitionOn => w.write_u8(0),
        LogEvent::IgnitionOff => w.write_u8(1),
        LogEvent::GnssFault => w.write_u8(2),
        LogEvent::Anchor { utc_unix } => {
            w.write_u8(3)?;
            w.write_u32(utc_unix)
        }
    }
}

fn read_log_event(r: &mut Reader<'_>) -> Result<LogEvent, ProtoError> {
    match r.read_u8()? {
        0 => Ok(LogEvent::IgnitionOn),
        1 => Ok(LogEvent::IgnitionOff),
        2 => Ok(LogEvent::GnssFault),
        3 => Ok(LogEvent::Anchor {
            utc_unix: r.read_u32()?,
        }),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

pub(crate) fn write_log_record(w: &mut Writer<'_>, rec: &LogRecord) -> Result<(), ProtoError> {
    w.write_u32(rec.seq)?;
    w.write_u16(rec.boot_id)?;
    w.write_u32(rec.mono_s)?;
    match &rec.body {
        LogBody::Telem(snap) => {
            w.write_u8(0)?;
            write_snapshot(w, snap)
        }
        LogBody::Fix(fix) => {
            w.write_u8(1)?;
            write_fix(w, fix)
        }
        LogBody::Event(ev) => {
            w.write_u8(2)?;
            write_log_event(w, *ev)
        }
    }
}

pub(crate) fn read_log_record(r: &mut Reader<'_>) -> Result<LogRecord, ProtoError> {
    let seq = r.read_u32()?;
    let boot_id = r.read_u16()?;
    let mono_s = r.read_u32()?;
    let body = match r.read_u8()? {
        0 => LogBody::Telem(read_snapshot(r)?),
        1 => LogBody::Fix(read_fix(r)?),
        2 => LogBody::Event(read_log_event(r)?),
        other => return Err(ProtoError::InvalidTag(other)),
    };
    Ok(LogRecord {
        seq,
        boot_id,
        mono_s,
        body,
    })
}

impl LogRecord {
    /// Encodes the record into `out`, returning the number of bytes written
    /// (at most [`MAX_LOG_RECORD_BYTES`]).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        let mut w = Writer::new(out);
        write_log_record(&mut w, self)?;
        Ok(w.pos)
    }

    /// Decodes one record from the start of `input`, returning it and the number of bytes
    /// consumed. Bytes after the record are left alone, so records can be read back to back.
    pub fn decode(input: &[u8]) -> Result<(Self, usize), ProtoError> {
        let mut r = Reader::new(input);
        let rec = read_log_record(&mut r)?;
        Ok((rec, r.pos))
    }
}

/// At-rest item of the alerts stream: an alert plus when and in which boot it was raised.
///
/// Encoding: `[alert_seq u32][boot_id u16][mono_s u32][alert][snapshot]`, little-endian,
/// with `alert` and `snapshot` in their [`crate::Packet::AlertPush`] encodings.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StoredAlert {
    /// Per-device alert sequence number, acknowledged via [`crate::Packet::AlertAck`].
    pub alert_seq: u32,
    /// Boot counter at the time the alert was raised.
    pub boot_id: u16,
    /// Monotonic seconds since boot `boot_id` when the alert was raised.
    pub mono_s: u32,
    /// Alert event payload.
    pub alert: AlertEvent,
    /// Telemetry snapshot captured when the alert fired.
    pub snapshot: TelemetrySnapshot,
}

impl StoredAlert {
    /// Encodes the stored alert into `out`, returning the number of bytes written
    /// (at most [`MAX_STORED_ALERT_BYTES`]).
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        let mut w = Writer::new(out);
        w.write_u32(self.alert_seq)?;
        w.write_u16(self.boot_id)?;
        w.write_u32(self.mono_s)?;
        write_alert(&mut w, self.alert)?;
        write_snapshot(&mut w, &self.snapshot)?;
        Ok(w.pos)
    }

    /// Decodes one stored alert from the start of `input`, returning it and the number of
    /// bytes consumed.
    pub fn decode(input: &[u8]) -> Result<(Self, usize), ProtoError> {
        let mut r = Reader::new(input);
        let alert_seq = r.read_u32()?;
        let boot_id = r.read_u16()?;
        let mono_s = r.read_u32()?;
        let alert = read_alert(&mut r)?;
        let snapshot = read_snapshot(&mut r)?;
        Ok((
            Self {
                alert_seq,
                boot_id,
                mono_s,
                alert,
                snapshot,
            },
            r.pos,
        ))
    }
}

/// Which offline log stream a [`LogAck`] refers to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LogStream {
    /// The records stream uploaded via [`crate::Packet::LogPush`].
    Records = 0,
    /// The alerts stream uploaded via [`crate::Packet::AlertPush`].
    Alerts = 1,
}

impl LogStream {
    /// Returns the canonical wire tag (`u8`).
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a log stream from its canonical wire tag.
    pub const fn from_u8(v: u8) -> Result<Self, ProtoError> {
        match v {
            0 => Ok(Self::Records),
            1 => Ok(Self::Alerts),
            other => Err(ProtoError::InvalidTag(other)),
        }
    }
}

/// Cumulative acknowledgement from the relay, carried by [`crate::Packet::LogAck`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LogAck {
    /// Stream being acknowledged.
    pub stream: LogStream,
    /// Every item with a sequence number up to and including this one is durably stored.
    pub acked_through_seq: u32,
    /// Informational: the relay accepted a chunk whose `prev_last_seq` was above its cursor,
    /// so it had lost data before this chunk. Not a rejection; the sender continues from
    /// `acked_through_seq` as for any other ack.
    pub gap_hint: bool,
}

/// Fixed-capacity chunk of [`LogRecord`]s in order, carried by [`crate::Packet::LogPush`].
///
/// Wire payload: `[boot_id u16][mono_now_s u32][prev_last_seq u32][first_seq u32][count u8]`
/// then `count` encoded records back to back, at most [`MAX_LOG_PUSH_PAYLOAD`] bytes in all.
///
/// Invariants (enforced by [`LogChunk::push`], [`LogChunk::push_encoded`] and on decode):
/// record seqs are strictly increasing, the first is greater than `prev_last_seq` and equals
/// `first_seq`; an empty chunk has `first_seq == 0`. Seqs need not be contiguous.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LogChunk {
    /// Boot counter of the sender at send time.
    pub boot_id: u16,
    /// Monotonic seconds since boot `boot_id` at send time.
    pub mono_now_s: u32,
    /// Seq of the last record the sender believes the relay holds (its acked-through
    /// cursor). Above the relay's own cursor, records are lost: the relay takes the chunk and
    /// sets [`LogAck::gap_hint`]. Below it, the relay only repeats its ack.
    pub prev_last_seq: u32,
    first_seq: u32,
    last_seq: u32,
    count: u8,
    len: u16,
    buf: [u8; MAX_LOG_CHUNK_BYTES],
}

impl LogChunk {
    /// Creates an empty chunk.
    pub const fn new(boot_id: u16, mono_now_s: u32, prev_last_seq: u32) -> Self {
        Self {
            boot_id,
            mono_now_s,
            prev_last_seq,
            first_seq: 0,
            last_seq: 0,
            count: 0,
            len: 0,
            buf: [0u8; MAX_LOG_CHUNK_BYTES],
        }
    }

    /// Seq of the first record (`0` when empty).
    pub const fn first_seq(&self) -> u32 {
        self.first_seq
    }

    /// Seq of the last record (`0` when empty).
    pub const fn last_seq(&self) -> u32 {
        self.last_seq
    }

    /// Number of records in the chunk.
    pub const fn count(&self) -> u8 {
        self.count
    }

    /// Returns `true` when the chunk holds no records.
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The encoded records, back to back, exactly as carried on the wire.
    pub fn record_bytes(&self) -> &[u8] {
        &self.buf[..usize::from(self.len)]
    }

    /// Bytes still free for records.
    pub const fn remaining(&self) -> usize {
        MAX_LOG_CHUNK_BYTES - self.len as usize
    }

    /// Iterates over the records in order.
    pub fn records(&self) -> LogChunkIter<'_> {
        LogChunkIter {
            bytes: self.record_bytes(),
            left: self.count,
        }
    }

    fn check_seq(&self, seq: u32) -> Result<(), ProtoError> {
        let floor = if self.count == 0 {
            self.prev_last_seq
        } else {
            self.last_seq
        };
        if seq <= floor {
            return Err(ProtoError::InvalidSequence);
        }
        Ok(())
    }

    fn append(&mut self, seq: u32, n: usize) {
        if self.count == 0 {
            self.first_seq = seq;
        }
        self.last_seq = seq;
        self.count += 1;
        // `n` fits: callers checked it against `remaining()`, which is below `u16::MAX`.
        self.len += n as u16;
    }

    /// Appends a record. Fails with [`ProtoError::BufferTooShort`] when it does not fit
    /// (the chunk is left unchanged; send it and start a new one), with
    /// [`ProtoError::InvalidLength`] when the chunk already holds 255 records, and with
    /// [`ProtoError::InvalidSequence`] when `rec.seq` is not greater than the previous seq
    /// (or `prev_last_seq` for the first record).
    pub fn push(&mut self, rec: &LogRecord) -> Result<(), ProtoError> {
        self.check_seq(rec.seq)?;
        if self.count == u8::MAX {
            return Err(ProtoError::InvalidLength);
        }
        let mut tmp = [0u8; MAX_LOG_RECORD_BYTES];
        let n = rec.encode(&mut tmp)?;
        if n > self.remaining() {
            return Err(ProtoError::BufferTooShort);
        }
        let start = usize::from(self.len);
        self.buf[start..start + n].copy_from_slice(&tmp[..n]);
        self.append(rec.seq, n);
        Ok(())
    }

    /// Appends one already-encoded record (for example a flash item read back verbatim).
    /// `item` must hold exactly one valid record; errors as for [`LogChunk::push`], plus
    /// decode errors and [`ProtoError::TrailingBytes`].
    pub fn push_encoded(&mut self, item: &[u8]) -> Result<(), ProtoError> {
        let (rec, n) = LogRecord::decode(item)?;
        if n != item.len() {
            return Err(ProtoError::TrailingBytes);
        }
        self.check_seq(rec.seq)?;
        if self.count == u8::MAX {
            return Err(ProtoError::InvalidLength);
        }
        if n > self.remaining() {
            return Err(ProtoError::BufferTooShort);
        }
        let start = usize::from(self.len);
        self.buf[start..start + n].copy_from_slice(item);
        self.append(rec.seq, n);
        Ok(())
    }
}

/// Iterator over the records of a [`LogChunk`].
pub struct LogChunkIter<'a> {
    bytes: &'a [u8],
    left: u8,
}

impl Iterator for LogChunkIter<'_> {
    type Item = LogRecord;

    fn next(&mut self) -> Option<LogRecord> {
        if self.left == 0 {
            return None;
        }
        // The bytes were validated when the chunk was built or decoded.
        let (rec, n) = LogRecord::decode(self.bytes).ok()?;
        self.bytes = &self.bytes[n..];
        self.left -= 1;
        Some(rec)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (usize::from(self.left), Some(usize::from(self.left)))
    }
}

pub(crate) fn write_log_chunk(w: &mut Writer<'_>, c: &LogChunk) -> Result<(), ProtoError> {
    w.write_u16(c.boot_id)?;
    w.write_u32(c.mono_now_s)?;
    w.write_u32(c.prev_last_seq)?;
    w.write_u32(c.first_seq)?;
    w.write_u8(c.count)?;
    w.write_bytes(c.record_bytes())
}

/// Reads a chunk from `payload`, the whole packet payload; `r` must be a fresh reader
/// over `payload`. The caller rejects trailing bytes.
pub(crate) fn read_log_chunk(r: &mut Reader<'_>, payload: &[u8]) -> Result<LogChunk, ProtoError> {
    if payload.len() > MAX_LOG_PUSH_PAYLOAD {
        return Err(ProtoError::InvalidLength);
    }
    let boot_id = r.read_u16()?;
    let mono_now_s = r.read_u32()?;
    let prev_last_seq = r.read_u32()?;
    let first_seq = r.read_u32()?;
    let count = r.read_u8()?;
    let mut chunk = LogChunk::new(boot_id, mono_now_s, prev_last_seq);
    for _ in 0..count {
        let start = r.pos;
        let rec = read_log_record(r)?;
        chunk.check_seq(rec.seq)?;
        let n = r.pos - start;
        if n > chunk.remaining() {
            return Err(ProtoError::InvalidLength);
        }
        let at = usize::from(chunk.len);
        chunk.buf[at..at + n].copy_from_slice(&payload[start..r.pos]);
        chunk.append(rec.seq, n);
    }
    if chunk.first_seq != first_seq {
        return Err(ProtoError::InvalidSequence);
    }
    Ok(chunk)
}
