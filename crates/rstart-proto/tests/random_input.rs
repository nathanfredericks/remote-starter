//! Whatever arrives, a decoder gives a value or an error, and what was encoded comes back.
//!
//! The inputs are random but the same in every run. A failure prints the number of its case;
//! [`cases`] run from that number alone repeats it.

use std::collections::BTreeSet;
use std::ops::Range;

use rstart_proto::*;

/// More than the largest datagram, which has 2048 bytes.
const LONGEST: u32 = 2_100;

struct Random {
    case: u64,
    state: u64,
}

impl Drop for Random {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed in case {}", self.case);
        }
    }
}

fn cases(numbers: Range<u64>) -> impl Iterator<Item = Random> {
    numbers.map(|case| Random { case, state: case })
}

impl Random {
    /// SplitMix64.
    fn u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.state ^ (self.state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u32) -> u32 {
        (self.u64() % u64::from(end)) as u32
    }

    fn chance(&mut self) -> bool {
        self.below(2) == 0
    }

    /// Any number, and often one at the end of a range.
    fn number(&mut self) -> u64 {
        match self.below(4) {
            0 => 0,
            1 => u64::MAX,
            2 => 1 << self.below(64),
            _ => self.u64(),
        }
    }

    fn u8(&mut self) -> u8 {
        self.number() as u8
    }

    fn u16(&mut self) -> u16 {
        self.number() as u16
    }

    fn u32(&mut self) -> u32 {
        self.number() as u32
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.u64() as u8)
    }

    fn bytes(&mut self, len: u32) -> Vec<u8> {
        (0..len).map(|_| self.u64() as u8).collect()
    }

    /// The value of a random tag that `decode` knows.
    fn known<T>(&mut self, decode: fn(u8) -> Result<T, ProtoError>) -> T {
        loop {
            if let Ok(value) = decode(self.below(32) as u8) {
                return value;
            }
        }
    }

    fn fix(&mut self) -> GpsFix {
        GpsFix {
            lat_e7: self.u32() as i32,
            lon_e7: self.u32() as i32,
            accuracy_m: self.u16(),
            age_s: self.u16(),
        }
    }

    fn maybe_fix(&mut self) -> Option<GpsFix> {
        self.chance().then(|| self.fix())
    }

    fn vehicle_state(&mut self) -> VehicleState {
        let remaining_s = self.u16();
        match self.below(7) {
            0 => VehicleState::Parked,
            1 => VehicleState::Cranking { attempt: self.u8() },
            2 => VehicleState::RemoteRunning { remaining_s },
            3 => VehicleState::DrivingHidden,
            4 => VehicleState::FaultCooldown { remaining_s },
            5 => VehicleState::LowBatteryLockout,
            _ => VehicleState::Hibernating,
        }
    }

    fn location(&mut self) -> LocationReport {
        let (fix, age_min) = (self.fix(), self.u32());
        let (lat_e7, lon_e7, acc_m) = (fix.lat_e7, fix.lon_e7, fix.accuracy_m);
        match self.below(4) {
            0 => LocationReport::MovingHidden,
            1 => LocationReport::ParkedFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            },
            2 => LocationReport::StaleGarageFix {
                lat_e7,
                lon_e7,
                acc_m,
                age_min,
            },
            _ => LocationReport::Unknown,
        }
    }

    fn snapshot(&mut self) -> TelemetrySnapshot {
        TelemetrySnapshot {
            vbat_mv: self.u16(),
            fuel_pct_x2: self.u8(),
            fuel_age_min: self.u16(),
            doors_ajar_mask: self.u8(),
            lock_state: self.known(LockState::from_u8),
            vehicle_state: self.vehicle_state(),
            location: self.location(),
            flags: self.u8(),
            range_km: self.u16(),
            odometer_km: self.u32(),
            coolant_c: self.u16() as i16,
            cabin_c_x10: self.u16() as i16,
            flags2: self.u8(),
        }
    }

    fn alert(&mut self) -> AlertEvent {
        match self.below(8) {
            0 => AlertEvent::Fault(self.known(FaultCode::from_u8)),
            1 => AlertEvent::LowBatteryWarning {
                vbat_mv: self.u16(),
            },
            2 => AlertEvent::RemoteStartExpired,
            3 => AlertEvent::OtaCompleted {
                firmware_version: self.u32(),
            },
            4 => AlertEvent::WarmupReady {
                coolant_c: self.u16() as i16,
            },
            5 => AlertEvent::Parked {
                source: self.known(ParkSource::from_u8),
                last_fix: self.maybe_fix(),
                fuel_pct_x2: self.u8(),
                odometer_km: self.u32(),
            },
            _ => AlertEvent::RefuelDetected {
                pct_before_x2: self.u8(),
                pct_after_x2: self.u8(),
                location: self.maybe_fix(),
            },
        }
    }

    fn command(&mut self) -> AuthenticatedCommand {
        let command = match self.below(11) {
            0 => Command::Start { run_s: self.u16() },
            1 => Command::Stop,
            2 => Command::Lock,
            3 => Command::Unlock,
            4 => Command::RequestStatus,
            5 => Command::OtaBegin(OtaManifest {
                firmware_version: self.u32(),
                image_size: self.u32(),
                sha256: self.array(),
                signature: self.array(),
            }),
            6 => Command::OtaAbort,
            7 => Command::PanicPress,
            8 => Command::TrunkRelease,
            9 => Command::EnableBleOta,
            _ => Command::ExtendRun { add_s: self.u16() },
        };
        AuthenticatedCommand {
            payload: SignedCommandPayload {
                device_id: self.array(),
                challenge_nonce: self.array(),
                monotonic_counter: self.number(),
                command,
            },
            signature: self.array(),
        }
    }

    fn trip(&mut self) -> TripRecord {
        TripRecord {
            trip_id: self.u32(),
            start_unix: self.u32(),
            end_unix: self.u32(),
            duration_s: self.u32(),
            start_fix: self.maybe_fix(),
            end_fix: self.maybe_fix(),
            odo_start_km: self.u32(),
            odo_end_km: self.u32(),
            distance_m: self.u32(),
            distance_quality: self.known(DistanceQuality::from_u8),
            fuel_used_ml: self.u32(),
            fuel_method: self.known(FuelMethod::from_u8),
            fuel_start_pct_x2: self.u8(),
            fuel_end_pct_x2: self.u8(),
            max_speed_kmh: self.u8(),
        }
    }

    /// A record that keeps the limits of a run.
    fn idle(&mut self) -> IdleRecord {
        use IdleOutcome::*;
        let coverage_pct = self.below(101) as u8;
        let outcomes = [Running, Takeover, Stopped, Expired, Stalled, Fault, Aborted];
        IdleRecord {
            session_id: self.number(),
            start_unix: self.u32(),
            duration_ms: 1 + self.below(1_805_000),
            fuel_used_ml: (coverage_pct >= 70).then(|| self.below(53_301)),
            coverage_pct,
            fuel_start_pct_x2: self.chance().then(|| self.below(201) as u8),
            start_fix: self.maybe_fix(),
            outcome: outcomes[self.below(7) as usize],
        }
    }

    fn record(&mut self, seq: u32) -> LogRecord {
        let body = match self.below(6) {
            0 | 1 => LogBody::Telem(self.snapshot()),
            2 => LogBody::Fix(self.fix()),
            3 => LogBody::Event(LogEvent::IgnitionOn),
            4 => {
                LogBody::Event([LogEvent::IgnitionOff, LogEvent::GnssFault][self.below(2) as usize])
            }
            _ => LogBody::Event(LogEvent::Anchor {
                utc_unix: self.u32(),
            }),
        };
        LogRecord {
            seq,
            boot_id: self.u16(),
            mono_s: self.u32(),
            body,
        }
    }

    fn stored_alert(&mut self) -> StoredAlert {
        StoredAlert {
            alert_seq: self.u32(),
            boot_id: self.u16(),
            mono_s: self.u32(),
            alert: self.alert(),
            snapshot: self.snapshot(),
        }
    }

    /// Up to as many records as fit.
    fn log_chunk(&mut self) -> LogChunk {
        let mut seq = self.below(1_000_000);
        let mut chunk = LogChunk::new(self.u16(), self.u32(), seq);
        for _ in 0..self.below(40) {
            seq += 1 + self.below(3);
            let record = self.record(seq);
            if chunk.push(&record).is_err() {
                break;
            }
        }
        chunk
    }

    fn update_chunk(&mut self) -> OtaChunkResp {
        let len = self.below(OTA_CHUNK_MAX_LEN as u32 + 1);
        let mut data = [0; OTA_CHUNK_MAX_LEN];
        data[..len as usize].copy_from_slice(&self.bytes(len));
        OtaChunkResp {
            version: self.u32(),
            offset: self.u32(),
            len: len as u16,
            data,
        }
    }

    fn batch(&mut self) -> TelemetryBatch {
        let mut batch = TelemetryBatch::new(self.u32());
        for _ in 0..self.below(MAX_TELEMETRY_BATCH as u32 + 1) {
            batch.push(self.snapshot());
        }
        batch
    }

    fn packet(&mut self) -> Packet {
        let req_id = self.u32();
        match self.below(20) {
            0 => Packet::Keepalive {
                vbat_mv: self.u16(),
                state: self.u8(),
            },
            1 => Packet::ChallengeReq { req_id },
            2 => Packet::ChallengeResp {
                req_id,
                nonce: self.array(),
            },
            3 => Packet::CommandExec {
                req_id,
                cmd: self.command(),
            },
            4 => Packet::CommandResult {
                req_id,
                outcome: match self.below(3) {
                    0 => CommandOutcome::Confirmed,
                    1 => CommandOutcome::Refused(self.known(RefusalReason::from_u8)),
                    _ => CommandOutcome::FaultAborted(self.known(FaultCode::from_u8)),
                },
                snapshot: self.snapshot(),
            },
            5 => Packet::TelemetryPush(self.batch()),
            6 => Packet::BatchAck {
                batch_seq: self.u32(),
            },
            7 => Packet::AlertPush {
                alert_seq: self.u32(),
                boot_id: self.u16(),
                age_s: self.u32(),
                alert: self.alert(),
                snapshot: self.snapshot(),
            },
            8 => Packet::AlertAck {
                alert_seq: self.u32(),
            },
            9 => Packet::OtaChunkReq(OtaChunkReq {
                version: self.u32(),
                offset: self.u32(),
                len: self.below(OTA_CHUNK_MAX_LEN as u32 + 1) as u16,
            }),
            10 => Packet::OtaChunkResp(self.update_chunk()),
            11 => Packet::TripPush(self.trip()),
            12 => Packet::TripAck {
                trip_id: self.u32(),
            },
            13 => Packet::DistanceProbe,
            14 => Packet::DistanceSupported,
            15 => Packet::TimeSync { unix_s: self.u32() },
            16 => Packet::LogPush(self.log_chunk()),
            17 => Packet::LogAck(LogAck {
                stream: self.known(LogStream::from_u8),
                acked_through_seq: self.u32(),
                gap_hint: self.chance(),
            }),
            18 => Packet::IdlePush(self.idle()),
            _ => Packet::IdleAck {
                session_id: self.number(),
            },
        }
    }

    /// Changes, cuts or adds a few bytes.
    fn damage(&mut self, bytes: &mut Vec<u8>) {
        for _ in 0..=self.below(3) {
            let at = self.below(bytes.len() as u32 + 1) as usize;
            match self.below(4) {
                0 => bytes.truncate(at),
                1 => bytes.insert(at, self.u8()),
                2 if at < bytes.len() => drop(bytes.remove(at)),
                _ if at < bytes.len() => bytes[at] = self.u8(),
                _ => {}
            }
        }
    }
}

fn encoded(packet: &Packet) -> Vec<u8> {
    let mut buf = [0; LONGEST as usize];
    let len = packet.encode(&mut buf).unwrap();
    buf[..len].to_vec()
}

/// Makes the header fit, so that the bytes after it are looked at.
fn put_header(bytes: &mut [u8], tag: u8) {
    if let Some(len) = bytes.len().checked_sub(HEADER_LEN) {
        let [low, high] = (len as u16).to_le_bytes();
        bytes[..HEADER_LEN].copy_from_slice(&[MAGIC, VERSION, tag, low, high]);
    }
}

/// Anything the decoder lets through is a value that can be sent on.
fn check_decoded(bytes: &[u8]) {
    if let Ok(packet) = Packet::decode(bytes) {
        assert_eq!(Packet::decode(&encoded(&packet)), Ok(packet));
        if let Packet::LogPush(chunk) = packet {
            assert_eq!(chunk.records().count(), usize::from(chunk.count()));
        }
    }
}

#[test]
fn every_packet_comes_back_as_it_was_encoded() {
    let mut tags = BTreeSet::new();
    for mut random in cases(0..5_000) {
        let packet = random.packet();
        let bytes = encoded(&packet);
        assert_eq!(Packet::decode(&bytes), Ok(packet));
        let mut too_short = vec![0; bytes.len() - 1];
        assert_eq!(
            packet.encode(&mut too_short),
            Err(ProtoError::BufferTooShort)
        );
        tags.insert(bytes[2]);
    }
    // 13 is reserved.
    let all: BTreeSet<u8> = (0..=21).filter(|tag| *tag != 13).collect();
    assert_eq!(tags, all);
}

#[test]
fn every_item_of_the_log_comes_back_as_it_was_encoded() {
    for mut random in cases(0..5_000) {
        let mut buf = [0; MAX_LOG_RECORD_BYTES];
        let seq = random.u32();
        let record = random.record(seq);
        let len = record.encode(&mut buf).unwrap();
        assert_eq!(LogRecord::decode(&buf[..len]), Ok((record, len)));

        let mut buf = [0; MAX_STORED_ALERT_BYTES];
        let alert = random.stored_alert();
        let len = alert.encode(&mut buf).unwrap();
        assert_eq!(StoredAlert::decode(&buf[..len]), Ok((alert, len)));
    }
}

#[test]
fn a_damaged_packet_gives_an_error_or_a_valid_packet() {
    for mut random in cases(0..20_000) {
        let mut bytes = encoded(&random.packet());
        let tag = bytes[2];
        random.damage(&mut bytes);
        check_decoded(&bytes);
        put_header(&mut bytes, tag);
        check_decoded(&bytes);
    }
}

#[test]
fn no_bytes_make_a_decoder_panic() {
    let relay_pub = x25519_public_from_secret(&[1; 32]);
    let (init, _) = initiator_start([2; 32], [3; 32], relay_pub).unwrap();
    let (_, _, mut session) = responder_accept([1; 32], [4; 32], &init, 0).unwrap();
    let car = [7; 8];
    let mut scratch = [0; LONGEST as usize];

    for mut random in cases(0..20_000) {
        // Half of them as short as most packets are.
        let longest = if random.chance() { 100 } else { LONGEST };
        let len = random.below(longest + 1);
        let mut bytes = random.bytes(len);

        let _ = AuthenticatedCommand::decode_wire(&bytes);
        let _ = LogRecord::decode(&bytes);
        let _ = StoredAlert::decode(&bytes);
        let _ = LogChunk::new(0, 0, 0).push_encoded(&bytes);
        let _ = HandshakeResp::decode(&bytes);
        let _ = HandshakeInit::decode(&bytes);
        check_decoded(&bytes);
        let tag = random.below(24) as u8;
        put_header(&mut bytes, tag);
        check_decoded(&bytes);

        if bytes.len() >= 9 {
            bytes[0] = UDP_FRAME_TRANSPORT;
            bytes[1..9].copy_from_slice(&car);
        }
        // Nobody without the keys can make one that is taken.
        assert!(decode_udp_transport(&car, &mut session, &bytes, &mut scratch).is_err());
    }
}

/// The frame in pieces, or `None` when it needs more than the 64 that can be numbered.
fn fragments(frame: &[u8], id: u8, att_payload: usize) -> Option<Vec<Vec<u8>>> {
    let mut fragmenter = BleFragmenter::new(frame, id, att_payload).ok()?;
    let mut buf = vec![0; att_payload];
    let next = || {
        fragmenter
            .next_fragment(&mut buf)
            .map(|len| buf[..len].to_vec())
    };
    Some(std::iter::from_fn(next).collect())
}

/// The largest frame of the update over Bluetooth.
const MAX_FRAME: usize = 1024;

#[test]
fn a_frame_over_bluetooth_arrives_whole_or_not_at_all() {
    for mut random in cases(0..5_000) {
        let len = random.below(MAX_FRAME as u32 + 1);
        let (frame, id) = (random.bytes(len), random.u8());
        let att_payload = 5 + random.below(MAX_BLE_ATT_PAYLOAD as u32 - 4) as usize;
        let Some(sent) = fragments(&frame, id, att_payload) else {
            assert!(frame.len() > 64 * (att_payload - BLE_FRAG_HEADER_LEN));
            continue;
        };
        let mut receiver = BleReassembler::<MAX_FRAME>::new();

        // Some are lost, come twice, or change places.
        let mut arriving = sent.clone();
        for _ in 0..=random.below(3) {
            let (a, b) = (
                random.below(arriving.len() as u32),
                random.below(arriving.len() as u32),
            );
            let (a, b) = (a as usize, b as usize);
            match random.below(3) {
                0 if arriving.len() > 1 => drop(arriving.remove(a)),
                1 => arriving.insert(a, arriving[b].clone()),
                _ => arriving.swap(a, b),
            }
        }
        for fragment in &arriving {
            if let Ok(Some(received)) = receiver.push(fragment) {
                assert_eq!(received, frame);
            }
        }

        // Whatever came before, the next frame gets through.
        let (last, others) = sent.split_last().unwrap();
        for fragment in others {
            assert_eq!(receiver.push(fragment), Ok(None));
        }
        assert_eq!(receiver.push(last), Ok(Some(&frame[..])));
    }
}

#[test]
fn no_fragment_makes_the_bluetooth_receiver_panic() {
    for mut random in cases(0..5_000) {
        let mut receiver = BleReassembler::<MAX_FRAME>::new();
        for _ in 0..4 {
            let len = random.below(MAX_FRAME as u32 + 1);
            let frame = random.bytes(len);
            for mut fragment in fragments(&frame, 1, 200).unwrap() {
                if random.below(4) == 0 {
                    random.damage(&mut fragment);
                }
                if let Ok(Some(received)) = receiver.push(&fragment) {
                    assert!(received.len() <= MAX_FRAME);
                }
            }
            let len = random.below(MAX_BLE_ATT_PAYLOAD as u32 + 1);
            let _ = receiver.push(&random.bytes(len));
        }
    }
}
