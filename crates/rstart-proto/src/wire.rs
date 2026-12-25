//! Deterministic little-endian binary wire framing for protocol packets and UDP datagrams.

use crate::auth::{AuthenticatedCommand, Command, SignedCommandPayload};
use crate::errors::{AlertEvent, CommandOutcome, FaultCode, ProtoError, RefusalReason};
use crate::log::{read_log_chunk, write_log_chunk, LogAck, LogChunk, LogStream};
use crate::noise::{HandshakeInit, HandshakeResp, NoiseSession};
use crate::ota::{OtaChunkReq, OtaChunkResp, OtaManifest, OTA_CHUNK_MAX_LEN};
use crate::telemetry::{
    LocationReport, LockState, TelemetryBatch, TelemetrySnapshot, VehicleState, MAX_TELEMETRY_BATCH,
};
use crate::trip::{DistanceQuality, FuelMethod, GpsFix, ParkSource, TripRecord};

/// Wire frame magic byte.
pub const MAGIC: u8 = 0xF1;

/// Wire protocol version. Version 2 added `LogPush`/`LogAck` (tags 14/16) and the
/// `boot_id`/`age_s` fields of `AlertPush`.
///
/// Version 3 (fob rework):
/// - `TelemetrySnapshot::cabin_rh_pct` removed (snapshot is one byte shorter).
/// - `Command::PanicOn` renamed `PanicPress` (tag 7); `PanicOff` (tag 8) reserved.
/// - `ValidityFlags::PANIC_ACTIVE` (bit 5) reserved.
/// - Fault codes 3, 6, 12, 13, 15 and 19 reserved.
/// - Refusal reason 11 reserved; `Busy` (19) added.
/// - `AlertEvent::WatchdogReset` (tag 4) reserved.
/// - Packet tag 13 reserved.
pub const VERSION: u8 = 3;

/// Header size: `[MAGIC: 1][VERSION: 1][TAG: 1][PAYLOAD_LEN: 2]`.
pub const HEADER_LEN: usize = 5;

/// UDP datagram frame type byte for a Noise-IK [`HandshakeInit`] message.
pub const UDP_FRAME_HANDSHAKE_INIT: u8 = 0x01;

/// UDP datagram frame type byte for a Noise-IK [`HandshakeResp`] message.
pub const UDP_FRAME_HANDSHAKE_RESP: u8 = 0x02;

/// UDP datagram frame type byte for an encrypted [`NoiseSession`] transport frame.
pub const UDP_FRAME_TRANSPORT: u8 = 0x03;

/// Top-level protocol packet variants carried inside encrypted transport frames.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum Packet {
    /// Live or final cumulative remote-start measurement.
    IdlePush(crate::IdleRecord),
    /// Receipt of a completed run only.
    IdleAck { session_id: u64 },
    /// Periodic liveness heartbeat from the vehicle controller.
    Keepalive {
        /// Starter battery voltage in millivolts.
        vbat_mv: u16,
        /// Compact controller state discriminant.
        state: u8,
    },
    /// Request from the relay for a fresh single-use command challenge nonce.
    ChallengeReq {
        /// Correlation ID echoed in [`Packet::ChallengeResp`].
        req_id: u32,
    },
    /// Response from the vehicle controller carrying a 16-byte challenge nonce.
    ChallengeResp {
        /// Correlation ID matching [`Packet::ChallengeReq`].
        req_id: u32,
        /// Single-use 16-byte challenge nonce.
        nonce: [u8; 16],
    },
    /// Request from the relay to execute a signed [`AuthenticatedCommand`].
    CommandExec {
        /// Correlation ID echoed in [`Packet::CommandResult`].
        req_id: u32,
        /// Signed command payload and Ed25519 signature.
        cmd: AuthenticatedCommand,
    },
    /// Execution result and fresh telemetry snapshot returned by the vehicle controller.
    CommandResult {
        /// Correlation ID matching [`Packet::CommandExec`].
        req_id: u32,
        /// Outcome of executing the command.
        outcome: CommandOutcome,
        /// Current vehicle telemetry snapshot.
        snapshot: TelemetrySnapshot,
    },
    /// Batch of buffered telemetry snapshots pushed by the vehicle controller.
    TelemetryPush(TelemetryBatch),
    /// Acknowledgement from the relay for a received [`Packet::TelemetryPush`].
    BatchAck {
        /// Sequence number of the acknowledged telemetry batch.
        batch_seq: u32,
    },
    /// Unsolicited alert event pushed by the vehicle controller.
    AlertPush {
        /// Monotonic alert sequence number acknowledged via [`Packet::AlertAck`].
        alert_seq: u32,
        /// Boot counter at the time the alert was raised.
        boot_id: u16,
        /// Seconds between the alert being raised and this send (`0` = live).
        age_s: u32,
        /// Alert event payload.
        alert: AlertEvent,
        /// Vehicle telemetry snapshot captured when the alert fired.
        snapshot: TelemetrySnapshot,
    },
    /// Acknowledgement from the relay for a received [`Packet::AlertPush`].
    AlertAck {
        /// Sequence number of the acknowledged alert.
        alert_seq: u32,
    },
    /// An [`Packet::AlertPush`] whose alert number is reserved or unknown here, so the rest of
    /// it cannot be read. Only [`decode_udp_transport`] returns it, for the relay to store and
    /// acknowledge, so that the car's later alerts get through.
    UnreadAlert {
        /// Sequence number to acknowledge via [`Packet::AlertAck`].
        alert_seq: u32,
        /// Boot counter at the time the alert was raised.
        boot_id: u16,
        /// Seconds between the alert being raised and this send (`0` = live).
        age_s: u32,
        /// The alert number.
        number: u8,
    },
    /// Request from the vehicle controller for a firmware image chunk.
    OtaChunkReq(OtaChunkReq),
    /// Response from the relay carrying a firmware image chunk.
    OtaChunkResp(OtaChunkResp),
    /// Completed trip record pushed by the vehicle controller.
    TripPush(TripRecord),
    /// Ask whether the relay accepts trips with distance quality.
    DistanceProbe,
    /// Confirm support for trips with distance quality.
    DistanceSupported,
    /// Acknowledgement from the relay for a received [`Packet::TripPush`].
    TripAck {
        /// Identifier of the acknowledged trip.
        trip_id: u32,
    },
    /// Current time from the relay. The car sets its wall clock from it.
    TimeSync {
        /// Relay's Unix time in seconds.
        unix_s: u32,
    },
    /// Chunk of offline log records pushed by the vehicle controller (cumulatively
    /// acknowledged via [`Packet::LogAck`]).
    LogPush(LogChunk),
    /// Cumulative acknowledgement from the relay for an offline log stream.
    LogAck(LogAck),
}

pub(crate) struct Writer<'a> {
    buf: &'a mut [u8],
    pub(crate) pos: usize,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn write_u8(&mut self, v: u8) -> Result<(), ProtoError> {
        if self.pos + 1 > self.buf.len() {
            return Err(ProtoError::BufferTooShort);
        }
        self.buf[self.pos] = v;
        self.pos += 1;
        Ok(())
    }

    pub(crate) fn write_u16(&mut self, v: u16) -> Result<(), ProtoError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_i16(&mut self, v: i16) -> Result<(), ProtoError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_u32(&mut self, v: u32) -> Result<(), ProtoError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_i32(&mut self, v: i32) -> Result<(), ProtoError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_u64(&mut self, v: u64) -> Result<(), ProtoError> {
        self.write_bytes(&v.to_le_bytes())
    }

    pub(crate) fn write_bytes(&mut self, src: &[u8]) -> Result<(), ProtoError> {
        if self.pos + src.len() > self.buf.len() {
            return Err(ProtoError::BufferTooShort);
        }
        self.buf[self.pos..self.pos + src.len()].copy_from_slice(src);
        self.pos += src.len();
        Ok(())
    }
}

pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn read_u8(&mut self) -> Result<u8, ProtoError> {
        if self.pos + 1 > self.buf.len() {
            return Err(ProtoError::BufferTooShort);
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub(crate) fn read_u16(&mut self) -> Result<u16, ProtoError> {
        let b = self.read_array::<2>()?;
        Ok(u16::from_le_bytes(b))
    }

    pub(crate) fn read_i16(&mut self) -> Result<i16, ProtoError> {
        let b = self.read_array::<2>()?;
        Ok(i16::from_le_bytes(b))
    }

    pub(crate) fn read_u32(&mut self) -> Result<u32, ProtoError> {
        let b = self.read_array::<4>()?;
        Ok(u32::from_le_bytes(b))
    }

    pub(crate) fn read_i32(&mut self) -> Result<i32, ProtoError> {
        let b = self.read_array::<4>()?;
        Ok(i32::from_le_bytes(b))
    }

    pub(crate) fn read_u64(&mut self) -> Result<u64, ProtoError> {
        let b = self.read_array::<8>()?;
        Ok(u64::from_le_bytes(b))
    }

    pub(crate) fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ProtoError> {
        if self.pos + N > self.buf.len() {
            return Err(ProtoError::BufferTooShort);
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf[self.pos..self.pos + N]);
        self.pos += N;
        Ok(out)
    }

    pub(crate) fn read_slice(&mut self, len: usize) -> Result<&'a [u8], ProtoError> {
        if self.pos + len > self.buf.len() {
            return Err(ProtoError::BufferTooShort);
        }
        let s = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(s)
    }

    /// Rejects any unconsumed trailing bytes to prevent parser-differential
    /// smuggling and ambiguous frame boundaries.
    pub(crate) fn ensure_exhausted(&self) -> Result<(), ProtoError> {
        if self.pos != self.buf.len() {
            return Err(ProtoError::TrailingBytes);
        }
        Ok(())
    }
}

fn write_ota_manifest(w: &mut Writer<'_>, m: &OtaManifest) -> Result<(), ProtoError> {
    w.write_u32(m.firmware_version)?;
    w.write_u32(m.image_size)?;
    w.write_bytes(&m.sha256)?;
    w.write_bytes(&m.signature)?;
    Ok(())
}

fn read_ota_manifest(r: &mut Reader<'_>) -> Result<OtaManifest, ProtoError> {
    let firmware_version = r.read_u32()?;
    let image_size = r.read_u32()?;
    let sha256 = r.read_array::<32>()?;
    let signature = r.read_array::<64>()?;
    Ok(OtaManifest {
        firmware_version,
        image_size,
        sha256,
        signature,
    })
}

fn write_command(w: &mut Writer<'_>, cmd: &Command) -> Result<(), ProtoError> {
    match cmd {
        Command::Start { run_s } => {
            w.write_u8(0)?;
            w.write_u16(*run_s)
        }
        Command::Stop => w.write_u8(1),
        Command::Lock => w.write_u8(2),
        Command::Unlock => w.write_u8(3),
        Command::RequestStatus => w.write_u8(4),
        Command::OtaBegin(m) => {
            w.write_u8(5)?;
            write_ota_manifest(w, m)
        }
        Command::OtaAbort => w.write_u8(6),
        Command::PanicPress => w.write_u8(7),
        // Tag 8 (formerly PanicOff) is reserved and must never be reused: the module cannot
        // know whether the alarm is sounding, so there is no "off" command.
        Command::TrunkRelease => w.write_u8(9),
        // Tag 10 (formerly SetRearDefrost) is reserved.
        Command::EnableBleOta => w.write_u8(11),
        Command::ExtendRun { add_s } => {
            w.write_u8(12)?;
            w.write_u16(*add_s)
        }
    }
}

fn read_command(r: &mut Reader<'_>) -> Result<Command, ProtoError> {
    match r.read_u8()? {
        0 => Ok(Command::Start {
            run_s: r.read_u16()?,
        }),
        1 => Ok(Command::Stop),
        2 => Ok(Command::Lock),
        3 => Ok(Command::Unlock),
        4 => Ok(Command::RequestStatus),
        5 => Ok(Command::OtaBegin(read_ota_manifest(r)?)),
        6 => Ok(Command::OtaAbort),
        7 => Ok(Command::PanicPress),
        // Tag 8 (formerly PanicOff) is reserved and must never be reused (falls through to
        // the error arm). Tag 10 (formerly SetRearDefrost) likewise.
        9 => Ok(Command::TrunkRelease),
        11 => Ok(Command::EnableBleOta),
        12 => Ok(Command::ExtendRun {
            add_s: r.read_u16()?,
        }),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

fn write_auth_command(w: &mut Writer<'_>, cmd: &AuthenticatedCommand) -> Result<(), ProtoError> {
    w.write_bytes(&cmd.payload.device_id)?;
    w.write_bytes(&cmd.payload.challenge_nonce)?;
    w.write_u64(cmd.payload.monotonic_counter)?;
    write_command(w, &cmd.payload.command)?;
    w.write_bytes(&cmd.signature)?;
    Ok(())
}

fn read_auth_command(r: &mut Reader<'_>) -> Result<AuthenticatedCommand, ProtoError> {
    let device_id = r.read_array::<8>()?;
    let challenge_nonce = r.read_array::<16>()?;
    let monotonic_counter = r.read_u64()?;
    let command = read_command(r)?;
    let signature = r.read_array::<64>()?;
    Ok(AuthenticatedCommand {
        payload: SignedCommandPayload {
            device_id,
            challenge_nonce,
            monotonic_counter,
            command,
        },
        signature,
    })
}

impl AuthenticatedCommand {
    /// Encodes this [`AuthenticatedCommand`] using the canonical little-endian wire layout,
    /// returning the number of bytes written into `out`.
    pub fn encode_wire(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        let mut w = Writer::new(out);
        write_auth_command(&mut w, self)?;
        Ok(w.pos)
    }

    /// Decodes an [`AuthenticatedCommand`] from its canonical wire representation,
    /// rejecting truncated inputs and trailing bytes.
    pub fn decode_wire(input: &[u8]) -> Result<Self, ProtoError> {
        let mut r = Reader::new(input);
        let cmd = read_auth_command(&mut r)?;
        r.ensure_exhausted()?;
        Ok(cmd)
    }
}

fn write_outcome(w: &mut Writer<'_>, outcome: CommandOutcome) -> Result<(), ProtoError> {
    match outcome {
        CommandOutcome::Confirmed => w.write_u8(0),
        CommandOutcome::Refused(reason) => {
            w.write_u8(1)?;
            w.write_u8(reason.to_u8())
        }
        CommandOutcome::FaultAborted(code) => {
            w.write_u8(2)?;
            w.write_u8(code.to_u8())
        }
    }
}

fn read_outcome(r: &mut Reader<'_>) -> Result<CommandOutcome, ProtoError> {
    match r.read_u8()? {
        0 => Ok(CommandOutcome::Confirmed),
        1 => Ok(CommandOutcome::Refused(RefusalReason::from_u8(
            r.read_u8()?,
        )?)),
        2 => Ok(CommandOutcome::FaultAborted(FaultCode::from_u8(
            r.read_u8()?,
        )?)),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

pub(crate) fn write_alert(w: &mut Writer<'_>, alert: AlertEvent) -> Result<(), ProtoError> {
    match alert {
        AlertEvent::Fault(code) => {
            w.write_u8(0)?;
            w.write_u8(code.to_u8())
        }
        AlertEvent::LowBatteryWarning { vbat_mv } => {
            w.write_u8(1)?;
            w.write_u16(vbat_mv)
        }
        AlertEvent::RemoteStartExpired => w.write_u8(2),
        AlertEvent::OtaCompleted { firmware_version } => {
            w.write_u8(3)?;
            w.write_u32(firmware_version)
        }
        // Tag 4 (formerly WatchdogReset) is reserved and must never be reused.
        AlertEvent::WarmupReady { coolant_c } => {
            w.write_u8(5)?;
            w.write_i16(coolant_c)
        }
        AlertEvent::Parked {
            source,
            last_fix,
            fuel_pct_x2,
            odometer_km,
        } => {
            w.write_u8(7)?;
            w.write_u8(source.to_u8())?;
            write_opt_fix(w, last_fix)?;
            w.write_u8(fuel_pct_x2)?;
            w.write_u32(odometer_km)
        }
        AlertEvent::RefuelDetected {
            pct_before_x2,
            pct_after_x2,
            location,
        } => {
            w.write_u8(8)?;
            w.write_u8(pct_before_x2)?;
            w.write_u8(pct_after_x2)?;
            write_opt_fix(w, location)
        }
    }
}

fn write_opt_fix(w: &mut Writer<'_>, fix: Option<GpsFix>) -> Result<(), ProtoError> {
    match fix {
        None => w.write_u8(0),
        Some(f) => {
            w.write_u8(1)?;
            w.write_i32(f.lat_e7)?;
            w.write_i32(f.lon_e7)?;
            w.write_u16(f.accuracy_m)?;
            w.write_u16(f.age_s)
        }
    }
}

fn read_opt_fix(r: &mut Reader<'_>) -> Result<Option<GpsFix>, ProtoError> {
    match r.read_u8()? {
        0 => Ok(None),
        1 => Ok(Some(GpsFix {
            lat_e7: r.read_i32()?,
            lon_e7: r.read_i32()?,
            accuracy_m: r.read_u16()?,
            age_s: r.read_u16()?,
        })),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

fn write_trip(w: &mut Writer<'_>, t: &TripRecord) -> Result<(), ProtoError> {
    w.write_u32(t.trip_id)?;
    w.write_u32(t.start_unix)?;
    w.write_u32(t.end_unix)?;
    w.write_u32(t.duration_s)?;
    write_opt_fix(w, t.start_fix)?;
    write_opt_fix(w, t.end_fix)?;
    w.write_u32(t.odo_start_km)?;
    w.write_u32(t.odo_end_km)?;
    w.write_u32(t.distance_m)?;
    w.write_u32(t.fuel_used_ml)?;
    w.write_u8(t.fuel_method.to_u8())?;
    w.write_u8(t.fuel_start_pct_x2)?;
    w.write_u8(t.fuel_end_pct_x2)?;
    w.write_u8(t.max_speed_kmh)
}

fn read_trip(r: &mut Reader<'_>) -> Result<TripRecord, ProtoError> {
    Ok(TripRecord {
        trip_id: r.read_u32()?,
        start_unix: r.read_u32()?,
        end_unix: r.read_u32()?,
        duration_s: r.read_u32()?,
        start_fix: read_opt_fix(r)?,
        end_fix: read_opt_fix(r)?,
        odo_start_km: r.read_u32()?,
        odo_end_km: r.read_u32()?,
        distance_m: r.read_u32()?,
        distance_quality: DistanceQuality::Legacy,
        fuel_used_ml: r.read_u32()?,
        fuel_method: FuelMethod::from_u8(r.read_u8()?)?,
        fuel_start_pct_x2: r.read_u8()?,
        fuel_end_pct_x2: r.read_u8()?,
        max_speed_kmh: r.read_u8()?,
    })
}

pub(crate) fn read_alert(r: &mut Reader<'_>) -> Result<AlertEvent, ProtoError> {
    match r.read_u8()? {
        0 => Ok(AlertEvent::Fault(FaultCode::from_u8(r.read_u8()?)?)),
        1 => Ok(AlertEvent::LowBatteryWarning {
            vbat_mv: r.read_u16()?,
        }),
        2 => Ok(AlertEvent::RemoteStartExpired),
        3 => Ok(AlertEvent::OtaCompleted {
            firmware_version: r.read_u32()?,
        }),
        // Tag 4 (formerly WatchdogReset) is reserved and must never be reused (falls
        // through to the error arm).
        5 => Ok(AlertEvent::WarmupReady {
            coolant_c: r.read_i16()?,
        }),
        7 => Ok(AlertEvent::Parked {
            source: ParkSource::from_u8(r.read_u8()?)?,
            last_fix: read_opt_fix(r)?,
            fuel_pct_x2: r.read_u8()?,
            odometer_km: r.read_u32()?,
        }),
        8 => Ok(AlertEvent::RefuelDetected {
            pct_before_x2: r.read_u8()?,
            pct_after_x2: r.read_u8()?,
            location: read_opt_fix(r)?,
        }),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

fn write_vehicle_state(w: &mut Writer<'_>, state: VehicleState) -> Result<(), ProtoError> {
    w.write_u8(state.code())?;
    match state {
        VehicleState::Cranking { attempt } => w.write_u8(attempt),
        VehicleState::RemoteRunning { remaining_s }
        | VehicleState::FaultCooldown { remaining_s } => w.write_u16(remaining_s),
        VehicleState::Parked
        | VehicleState::DrivingHidden
        | VehicleState::LowBatteryLockout
        | VehicleState::Hibernating => Ok(()),
    }
}

fn read_vehicle_state(r: &mut Reader<'_>) -> Result<VehicleState, ProtoError> {
    match r.read_u8()? {
        0 => Ok(VehicleState::Parked),
        1 => Ok(VehicleState::Cranking {
            attempt: r.read_u8()?,
        }),
        2 => Ok(VehicleState::RemoteRunning {
            remaining_s: r.read_u16()?,
        }),
        3 => Ok(VehicleState::DrivingHidden),
        4 => Ok(VehicleState::FaultCooldown {
            remaining_s: r.read_u16()?,
        }),
        5 => Ok(VehicleState::LowBatteryLockout),
        6 => Ok(VehicleState::Hibernating),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

fn write_location(w: &mut Writer<'_>, loc: LocationReport) -> Result<(), ProtoError> {
    match loc {
        LocationReport::MovingHidden => w.write_u8(0),
        LocationReport::ParkedFix {
            lat_e7,
            lon_e7,
            acc_m,
            age_min,
        } => {
            w.write_u8(1)?;
            w.write_i32(lat_e7)?;
            w.write_i32(lon_e7)?;
            w.write_u16(acc_m)?;
            w.write_u32(age_min)
        }
        LocationReport::StaleGarageFix {
            lat_e7,
            lon_e7,
            acc_m,
            age_min,
        } => {
            w.write_u8(2)?;
            w.write_i32(lat_e7)?;
            w.write_i32(lon_e7)?;
            w.write_u16(acc_m)?;
            w.write_u32(age_min)
        }
        LocationReport::Unknown => w.write_u8(3),
    }
}

fn read_location(r: &mut Reader<'_>) -> Result<LocationReport, ProtoError> {
    match r.read_u8()? {
        0 => Ok(LocationReport::MovingHidden),
        1 => Ok(LocationReport::ParkedFix {
            lat_e7: r.read_i32()?,
            lon_e7: r.read_i32()?,
            acc_m: r.read_u16()?,
            age_min: r.read_u32()?,
        }),
        2 => Ok(LocationReport::StaleGarageFix {
            lat_e7: r.read_i32()?,
            lon_e7: r.read_i32()?,
            acc_m: r.read_u16()?,
            age_min: r.read_u32()?,
        }),
        3 => Ok(LocationReport::Unknown),
        other => Err(ProtoError::InvalidTag(other)),
    }
}

pub(crate) fn write_snapshot(
    w: &mut Writer<'_>,
    snap: &TelemetrySnapshot,
) -> Result<(), ProtoError> {
    w.write_u16(snap.vbat_mv)?;
    w.write_u8(snap.fuel_pct_x2)?;
    w.write_u16(snap.fuel_age_min)?;
    w.write_u8(snap.doors_ajar_mask)?;
    w.write_u8(snap.lock_state.to_u8())?;
    write_vehicle_state(w, snap.vehicle_state)?;
    write_location(w, snap.location)?;
    w.write_u8(snap.flags)?;
    w.write_u16(snap.range_km)?;
    w.write_u32(snap.odometer_km)?;
    w.write_i16(snap.coolant_c)?;
    w.write_i16(snap.cabin_c_x10)?;
    w.write_u8(snap.flags2)?;
    Ok(())
}

pub(crate) fn read_snapshot(r: &mut Reader<'_>) -> Result<TelemetrySnapshot, ProtoError> {
    let vbat_mv = r.read_u16()?;
    let fuel_pct_x2 = r.read_u8()?;
    let fuel_age_min = r.read_u16()?;
    let doors_ajar_mask = r.read_u8()?;
    let lock_state = LockState::from_u8(r.read_u8()?)?;
    let vehicle_state = read_vehicle_state(r)?;
    let location = read_location(r)?;
    let flags = r.read_u8()?;
    let range_km = r.read_u16()?;
    let odometer_km = r.read_u32()?;
    let coolant_c = r.read_i16()?;
    let cabin_c_x10 = r.read_i16()?;
    let flags2 = r.read_u8()?;
    Ok(TelemetrySnapshot {
        vbat_mv,
        fuel_pct_x2,
        fuel_age_min,
        doors_ajar_mask,
        lock_state,
        vehicle_state,
        location,
        flags,
        range_km,
        odometer_km,
        coolant_c,
        cabin_c_x10,
        flags2,
    })
}

impl Packet {
    /// Encodes the packet into `out` with versioned binary framing, returning bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        if out.len() < HEADER_LEN {
            return Err(ProtoError::BufferTooShort);
        }

        let tag: u8 = match self {
            Packet::Keepalive { .. } => 0,
            Packet::ChallengeReq { .. } => 1,
            Packet::ChallengeResp { .. } => 2,
            Packet::CommandExec { .. } => 3,
            Packet::CommandResult { .. } => 4,
            Packet::TelemetryPush(_) => 5,
            Packet::BatchAck { .. } => 6,
            Packet::AlertPush { .. } | Packet::UnreadAlert { .. } => 7,
            Packet::AlertAck { .. } => 8,
            Packet::OtaChunkReq(_) => 9,
            Packet::OtaChunkResp(_) => 10,
            Packet::TripPush(trip) if trip.distance_quality == DistanceQuality::Legacy => 11,
            Packet::TripPush(_) => 19,
            Packet::TripAck { .. } => 12,
            Packet::DistanceProbe => 20,
            Packet::DistanceSupported => 21,
            // Tag 13 is reserved and must never be reused.
            Packet::TimeSync { .. } => 15,
            Packet::LogPush(_) => 14,
            Packet::LogAck(_) => 16,
            Packet::IdlePush(_) => 17,
            Packet::IdleAck { .. } => 18,
        };

        let mut w = Writer::new(&mut out[HEADER_LEN..]);
        match self {
            Packet::Keepalive { vbat_mv, state } => {
                w.write_u16(*vbat_mv)?;
                w.write_u8(*state)?;
            }
            Packet::ChallengeReq { req_id } => {
                w.write_u32(*req_id)?;
            }
            Packet::ChallengeResp { req_id, nonce } => {
                w.write_u32(*req_id)?;
                w.write_bytes(nonce)?;
            }
            Packet::CommandExec { req_id, cmd } => {
                w.write_u32(*req_id)?;
                write_auth_command(&mut w, cmd)?;
            }
            Packet::CommandResult {
                req_id,
                outcome,
                snapshot,
            } => {
                w.write_u32(*req_id)?;
                write_outcome(&mut w, *outcome)?;
                write_snapshot(&mut w, snapshot)?;
            }
            Packet::TelemetryPush(batch) => {
                if usize::from(batch.count) > MAX_TELEMETRY_BATCH {
                    return Err(ProtoError::InvalidLength);
                }
                w.write_u32(batch.batch_seq)?;
                w.write_u8(batch.count)?;
                for snap in batch.as_slice() {
                    write_snapshot(&mut w, snap)?;
                }
            }
            Packet::BatchAck { batch_seq } => {
                w.write_u32(*batch_seq)?;
            }
            Packet::AlertPush {
                alert_seq,
                boot_id,
                age_s,
                alert,
                snapshot,
            } => {
                w.write_u32(*alert_seq)?;
                w.write_u16(*boot_id)?;
                w.write_u32(*age_s)?;
                write_alert(&mut w, *alert)?;
                write_snapshot(&mut w, snapshot)?;
            }
            Packet::UnreadAlert {
                alert_seq,
                boot_id,
                age_s,
                number,
            } => {
                w.write_u32(*alert_seq)?;
                w.write_u16(*boot_id)?;
                w.write_u32(*age_s)?;
                w.write_u8(*number)?;
            }
            Packet::AlertAck { alert_seq } => {
                w.write_u32(*alert_seq)?;
            }
            Packet::OtaChunkReq(req) => {
                if usize::from(req.len) > OTA_CHUNK_MAX_LEN {
                    return Err(ProtoError::InvalidLength);
                }
                w.write_u32(req.version)?;
                w.write_u32(req.offset)?;
                w.write_u16(req.len)?;
            }
            Packet::OtaChunkResp(resp) => {
                if usize::from(resp.len) > OTA_CHUNK_MAX_LEN {
                    return Err(ProtoError::InvalidLength);
                }
                w.write_u32(resp.version)?;
                w.write_u32(resp.offset)?;
                w.write_u16(resp.len)?;
                w.write_bytes(resp.data_slice())?;
            }
            Packet::IdleAck { session_id } => w.write_u64(*session_id)?,
            Packet::IdlePush(idle) => {
                validate_idle(idle)?;
                w.write_u64(idle.session_id)?;
                w.write_u32(idle.start_unix)?;
                w.write_u32(idle.duration_ms)?;
                w.write_u8(u8::from(idle.fuel_used_ml.is_some()))?;
                if let Some(ml) = idle.fuel_used_ml {
                    w.write_u32(ml)?;
                }
                w.write_u8(checked_pct(idle.coverage_pct, 100)?)?;
                w.write_u8(match idle.fuel_start_pct_x2 {
                    None => 255,
                    Some(level) => checked_pct(level, 200)?,
                })?;
                write_opt_fix(&mut w, idle.start_fix)?;
                w.write_u8(idle.outcome as u8)?;
            }
            Packet::TripPush(trip) => {
                write_trip(&mut w, trip)?;
                if tag == 19 {
                    w.write_u8(trip.distance_quality.to_u8())?;
                }
            }
            Packet::DistanceProbe | Packet::DistanceSupported => {}
            Packet::TripAck { trip_id } => {
                w.write_u32(*trip_id)?;
            }
            Packet::TimeSync { unix_s } => {
                w.write_u32(*unix_s)?;
            }
            Packet::LogPush(chunk) => {
                write_log_chunk(&mut w, chunk)?;
            }
            Packet::LogAck(ack) => {
                w.write_u8(ack.stream.to_u8())?;
                w.write_u32(ack.acked_through_seq)?;
                w.write_u8(u8::from(ack.gap_hint))?;
            }
        }

        let payload_len = w.pos;
        let payload_len_u16 = u16::try_from(payload_len).map_err(|_| ProtoError::InvalidLength)?;

        out[0] = MAGIC;
        out[1] = VERSION;
        out[2] = tag;
        out[3..5].copy_from_slice(&payload_len_u16.to_le_bytes());

        Ok(HEADER_LEN + payload_len)
    }

    /// Decodes a framed packet from `input`, enforcing strict bounds and no trailing bytes.
    pub fn decode(input: &[u8]) -> Result<Self, ProtoError> {
        if input.len() < HEADER_LEN {
            return Err(ProtoError::BufferTooShort);
        }
        let magic = input[0];
        if magic != MAGIC {
            return Err(ProtoError::InvalidMagic(magic));
        }
        let version = input[1];
        if version != VERSION {
            return Err(ProtoError::UnsupportedVersion(version));
        }
        let tag = input[2];
        let payload_len = usize::from(u16::from_le_bytes([input[3], input[4]]));

        let expected_total = HEADER_LEN
            .checked_add(payload_len)
            .ok_or(ProtoError::InvalidLength)?;
        if input.len() < expected_total {
            return Err(ProtoError::BufferTooShort);
        }
        if input.len() > expected_total {
            return Err(ProtoError::TrailingBytes);
        }

        let mut r = Reader::new(&input[HEADER_LEN..expected_total]);
        let packet = match tag {
            0 => {
                let vbat_mv = r.read_u16()?;
                let state = r.read_u8()?;
                Packet::Keepalive { vbat_mv, state }
            }
            1 => {
                let req_id = r.read_u32()?;
                Packet::ChallengeReq { req_id }
            }
            2 => {
                let req_id = r.read_u32()?;
                let nonce = r.read_array::<16>()?;
                Packet::ChallengeResp { req_id, nonce }
            }
            3 => {
                let req_id = r.read_u32()?;
                let cmd = read_auth_command(&mut r)?;
                Packet::CommandExec { req_id, cmd }
            }
            4 => {
                let req_id = r.read_u32()?;
                let outcome = read_outcome(&mut r)?;
                let snapshot = read_snapshot(&mut r)?;
                Packet::CommandResult {
                    req_id,
                    outcome,
                    snapshot,
                }
            }
            5 => {
                let batch_seq = r.read_u32()?;
                let count = r.read_u8()?;
                if usize::from(count) > MAX_TELEMETRY_BATCH {
                    return Err(ProtoError::InvalidLength);
                }
                let mut batch = TelemetryBatch::new(batch_seq);
                for _ in 0..count {
                    let snap = read_snapshot(&mut r)?;
                    batch.push(snap);
                }
                Packet::TelemetryPush(batch)
            }
            6 => {
                let batch_seq = r.read_u32()?;
                Packet::BatchAck { batch_seq }
            }
            7 => {
                let alert_seq = r.read_u32()?;
                let boot_id = r.read_u16()?;
                let age_s = r.read_u32()?;
                let alert = read_alert(&mut r)?;
                let snapshot = read_snapshot(&mut r)?;
                Packet::AlertPush {
                    alert_seq,
                    boot_id,
                    age_s,
                    alert,
                    snapshot,
                }
            }
            8 => {
                let alert_seq = r.read_u32()?;
                Packet::AlertAck { alert_seq }
            }
            9 => {
                let version = r.read_u32()?;
                let offset = r.read_u32()?;
                let len = r.read_u16()?;
                if usize::from(len) > OTA_CHUNK_MAX_LEN {
                    return Err(ProtoError::InvalidLength);
                }
                Packet::OtaChunkReq(OtaChunkReq {
                    version,
                    offset,
                    len,
                })
            }
            10 => {
                let version = r.read_u32()?;
                let offset = r.read_u32()?;
                let len = r.read_u16()?;
                if usize::from(len) > OTA_CHUNK_MAX_LEN {
                    return Err(ProtoError::InvalidLength);
                }
                let slice = r.read_slice(usize::from(len))?;
                let mut data = [0u8; OTA_CHUNK_MAX_LEN];
                data[..usize::from(len)].copy_from_slice(slice);
                Packet::OtaChunkResp(OtaChunkResp {
                    version,
                    offset,
                    len,
                    data,
                })
            }
            18 => Packet::IdleAck {
                session_id: r.read_u64()?,
            },
            17 => {
                use crate::IdleOutcome::*;
                let record = crate::IdleRecord {
                    session_id: r.read_u64()?,
                    start_unix: r.read_u32()?,
                    duration_ms: r.read_u32()?,
                    fuel_used_ml: match r.read_u8()? {
                        0 => None,
                        1 => Some(r.read_u32()?),
                        tag => return Err(ProtoError::InvalidTag(tag)),
                    },
                    coverage_pct: checked_pct(r.read_u8()?, 100)?,
                    fuel_start_pct_x2: match r.read_u8()? {
                        255 => None,
                        level => Some(checked_pct(level, 200)?),
                    },
                    start_fix: read_opt_fix(&mut r)?,
                    outcome: match r.read_u8()? {
                        0 => Running,
                        1 => Takeover,
                        2 => Stopped,
                        3 => Expired,
                        4 => Stalled,
                        5 => Fault,
                        6 => Aborted,
                        tag => return Err(ProtoError::InvalidTag(tag)),
                    },
                };
                validate_idle(&record)?;
                Packet::IdlePush(record)
            }
            11 | 19 => {
                let mut trip = read_trip(&mut r)?;
                if tag == 19 {
                    trip.distance_quality = DistanceQuality::from_u8(r.read_u8()?)?;
                }
                Packet::TripPush(trip)
            }
            20 => Packet::DistanceProbe,
            21 => Packet::DistanceSupported,
            12 => {
                let trip_id = r.read_u32()?;
                Packet::TripAck { trip_id }
            }
            // Tag 13 is reserved and must never be reused (falls through to the error arm).
            15 => {
                let unix_s = r.read_u32()?;
                Packet::TimeSync { unix_s }
            }
            14 => Packet::LogPush(read_log_chunk(&mut r, &input[HEADER_LEN..expected_total])?),
            16 => {
                let stream = LogStream::from_u8(r.read_u8()?)?;
                let acked_through_seq = r.read_u32()?;
                let gap_hint = match r.read_u8()? {
                    0 => false,
                    1 => true,
                    other => return Err(ProtoError::InvalidTag(other)),
                };
                Packet::LogAck(LogAck {
                    stream,
                    acked_through_seq,
                    gap_hint,
                })
            }
            other => return Err(ProtoError::InvalidTag(other)),
        };

        // Reject any unconsumed bytes inside the declared payload length.
        r.ensure_exhausted()?;
        Ok(packet)
    }
}

/// Encodes a [`HandshakeInit`] into a UDP datagram: `[UDP_FRAME_HANDSHAKE_INIT][HandshakeInit]`.
pub fn encode_udp_handshake_init(
    init: &HandshakeInit,
    out: &mut [u8],
) -> Result<usize, ProtoError> {
    if out.len() < 1 + HandshakeInit::WIRE_LEN {
        return Err(ProtoError::BufferTooShort);
    }
    out[0] = UDP_FRAME_HANDSHAKE_INIT;
    let n = init.encode(&mut out[1..])?;
    Ok(1 + n)
}

/// Encodes a [`HandshakeResp`] into a UDP datagram: `[UDP_FRAME_HANDSHAKE_RESP][HandshakeResp]`.
pub fn encode_udp_handshake_resp(
    resp: &HandshakeResp,
    out: &mut [u8],
) -> Result<usize, ProtoError> {
    if out.len() < 1 + HandshakeResp::WIRE_LEN {
        return Err(ProtoError::BufferTooShort);
    }
    out[0] = UDP_FRAME_HANDSHAKE_RESP;
    let n = resp.encode(&mut out[1..])?;
    Ok(1 + n)
}

/// Encodes and encrypts `pkt` into a UDP transport datagram:
/// `[UDP_FRAME_TRANSPORT][device_id: 8][NoiseSession::encrypt(aad = device_id)]`.
pub fn encode_udp_transport(
    device_id: &[u8; 8],
    session: &mut NoiseSession,
    pkt: &Packet,
    scratch: &mut [u8],
    out: &mut [u8],
) -> Result<usize, ProtoError> {
    if out.len() < 9 {
        return Err(ProtoError::BufferTooShort);
    }
    let pt_len = pkt.encode(scratch)?;
    out[0] = UDP_FRAME_TRANSPORT;
    out[1..9].copy_from_slice(device_id);
    let ct_len = session.encrypt(device_id, &scratch[..pt_len], &mut out[9..])?;
    Ok(9 + ct_len)
}

/// Decrypts and decodes a UDP transport datagram bound to `device_id`.
pub fn decode_udp_transport(
    device_id: &[u8; 8],
    session: &mut NoiseSession,
    datagram: &[u8],
    scratch: &mut [u8],
) -> Result<Packet, ProtoError> {
    if datagram.len() < 9 {
        return Err(ProtoError::BufferTooShort);
    }
    if datagram[0] != UDP_FRAME_TRANSPORT {
        return Err(ProtoError::InvalidTag(datagram[0]));
    }
    if &datagram[1..9] != device_id {
        return Err(ProtoError::CryptoError);
    }
    let pt_len = session.decrypt(device_id, &datagram[9..], scratch)?;
    let plain = &scratch[..pt_len];
    Packet::decode(plain).or_else(|error| unread_alert(plain).ok_or(error))
}

/// The header of an alert push whose alert number cannot be read.
fn unread_alert(plain: &[u8]) -> Option<Packet> {
    if plain.get(..3)? != [MAGIC, VERSION, 7] {
        return None;
    }
    let mut r = Reader::new(plain.get(HEADER_LEN..)?);
    let alert_seq = r.read_u32().ok()?;
    let boot_id = r.read_u16().ok()?;
    let age_s = r.read_u32().ok()?;
    let number = r.read_u8().ok()?;
    // Numbers that can be read are in `read_alert`.
    (!matches!(number, 0..=3 | 5 | 7 | 8)).then_some(Packet::UnreadAlert {
        alert_seq,
        boot_id,
        age_s,
        number,
    })
}

fn checked_pct(value: u8, max: u8) -> Result<u8, ProtoError> {
    if value > max {
        return Err(ProtoError::InvalidTag(value));
    }
    Ok(value)
}

// Mirror the supervisor cap plus five seconds of scheduling margin, a
// full tank of fuel and the MAF threshold. Core depends on this crate.
const MAX_IDLE_MS: u32 = 1_805_000;
const MAX_IDLE_ML: u32 = 53_300;

fn validate_idle(record: &crate::IdleRecord) -> Result<(), ProtoError> {
    if record.duration_ms > MAX_IDLE_MS || record.fuel_used_ml.is_some_and(|ml| ml > MAX_IDLE_ML) {
        return Err(ProtoError::InvalidLength);
    }
    // Missing fuel is valid even with good coverage if calibration is unavailable.
    if (record.duration_ms == 0 && record.coverage_pct != 0)
        || (record.fuel_used_ml.is_some() && record.coverage_pct < 70)
    {
        return Err(ProtoError::InvalidTag(record.coverage_pct));
    }
    Ok(())
}

#[cfg(test)]
mod idle_tests {
    use super::*;
    use crate::{IdleOutcome::*, IdleRecord};

    #[test]
    fn idle_bounds_both_directions() {
        let valid = IdleRecord {
            session_id: 1,
            start_unix: 0,
            duration_ms: MAX_IDLE_MS,
            fuel_used_ml: Some(MAX_IDLE_ML),
            coverage_pct: 70,
            fuel_start_pct_x2: None,
            start_fix: None,
            outcome: Stopped,
        };
        let mut buf = [0; 128];
        for (bad, offset, value) in [
            (
                IdleRecord {
                    duration_ms: MAX_IDLE_MS + 1,
                    ..valid
                },
                12,
                MAX_IDLE_MS + 1,
            ),
            (
                IdleRecord {
                    duration_ms: 0,
                    ..valid
                },
                12,
                0,
            ),
            (
                IdleRecord {
                    fuel_used_ml: Some(MAX_IDLE_ML + 1),
                    ..valid
                },
                17,
                MAX_IDLE_ML + 1,
            ),
            (
                IdleRecord {
                    coverage_pct: 0,
                    ..valid
                },
                21,
                0,
            ),
            (
                IdleRecord {
                    coverage_pct: 69,
                    ..valid
                },
                21,
                69,
            ),
            (
                IdleRecord {
                    coverage_pct: 101,
                    ..valid
                },
                21,
                101,
            ),
        ] {
            assert!(Packet::IdlePush(bad).encode(&mut buf).is_err());
            let n = Packet::IdlePush(valid).encode(&mut buf).unwrap();
            assert_eq!(Packet::decode(&buf[..n]), Ok(Packet::IdlePush(valid)));
            let i = HEADER_LEN + offset;
            if offset == 21 {
                buf[i] = value as u8;
            } else {
                buf[i..i + 4].copy_from_slice(&value.to_le_bytes());
            }
            assert!(Packet::decode(&buf[..n]).is_err());
        }
    }

    #[test]
    fn idle_wire() {
        let mut buf = [0; 128];
        let ack = Packet::IdleAck {
            session_id: u64::MAX,
        };
        let n = ack.encode(&mut buf).unwrap();
        assert_eq!(Packet::decode(&buf[..n]), Ok(ack));
        for outcome in [Running, Takeover, Stopped, Expired, Stalled, Fault, Aborted] {
            let known = outcome != Running;
            let packet = Packet::IdlePush(IdleRecord {
                session_id: u64::MAX,
                start_unix: 0,
                duration_ms: 332000,
                coverage_pct: 85,
                fuel_start_pct_x2: known.then_some(200),
                fuel_used_ml: known.then_some(160),
                start_fix: known.then_some(GpsFix {
                    lat_e7: 42,
                    lon_e7: -17,
                    age_s: 5,
                    accuracy_m: 8,
                }),
                outcome,
            });
            let n = packet.encode(&mut buf).unwrap();
            assert_eq!(Packet::decode(&buf[..n]), Ok(packet));
            assert!(Packet::decode(&buf[..n - 1]).is_err());
            buf[n - 1] = 7;
            assert!(Packet::decode(&buf[..n]).is_err());
        }
    }
}
