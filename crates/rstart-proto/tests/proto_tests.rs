use ed25519_dalek::SigningKey;
use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_init, encode_udp_handshake_resp,
    encode_udp_transport, initiator_finish, initiator_start, responder_accept, sign_command,
    verify_command, x25519_public_from_secret, AlertEvent, AuthenticatedCommand, BleFragmenter,
    BleReassembler, Command, CommandOutcome, DistanceQuality, DoorMask, FaultCode, FuelMethod,
    GpsFix, HandshakeInit, HandshakeResp, IdleOutcome, IdleRecord, LocationReport, LockState,
    OtaBoard, OtaChunkReq, OtaChunkResp, OtaManifest, Packet, ParkSource, ProtoError,
    RefusalReason, ReplayWindow, SignedCommandPayload, TelemetryBatch, TelemetrySnapshot,
    TripRecord, ValidityFlags, ValidityFlags2, VehicleState, BLE_OTA_RX_CHAR_UUID,
    BLE_OTA_SERVICE_UUID, BLE_OTA_TX_CHAR_UUID, DEFAULT_BLE_ATT_PAYLOAD, HEADER_LEN, MAGIC,
    MAX_BLE_ATT_PAYLOAD, OTA_CHUNK_MAX_LEN, REKEY_INTERVAL_MS, UDP_FRAME_HANDSHAKE_INIT,
    UDP_FRAME_HANDSHAKE_RESP, UDP_FRAME_TRANSPORT, UNKNOWN_CABIN_C_X10, UNKNOWN_COOLANT_C,
    UNKNOWN_FUEL_PCT_X2, UNKNOWN_ODOMETER_KM, UNKNOWN_RANGE_KM, VERSION,
};

fn sample_snapshot() -> TelemetrySnapshot {
    TelemetrySnapshot {
        vbat_mv: 12_450,
        fuel_pct_x2: 145,
        fuel_age_min: 12,
        doors_ajar_mask: DoorMask::DRIVER | DoorMask::REAR_LEFT,
        lock_state: LockState::Locked,
        vehicle_state: VehicleState::RemoteRunning { remaining_s: 540 },
        location: LocationReport::ParkedFix {
            lat_e7: 446_476_123,
            lon_e7: -635_806_321,
            acc_m: 8,
            age_min: 3,
        },
        flags: ValidityFlags::FUEL_VALID | ValidityFlags::DOORS_VALID,
        range_km: 412,
        odometer_km: 148_920,
        coolant_c: 82,
        cabin_c_x10: 215,
        flags2: ValidityFlags2::CABIN_VALID,
    }
}

fn roundtrip(pkt: &Packet) {
    let mut buf = [0u8; 2048];
    let n = pkt.encode(&mut buf).expect("encode should succeed");
    let decoded = Packet::decode(&buf[..n]).expect("decode should succeed");
    assert_eq!(&decoded, pkt);
}

#[test]
fn packet_roundtrip_all_variants() {
    let sk = SigningKey::from_bytes(&[0x11u8; 32]);
    let manifest = OtaManifest::sign(OtaBoard::LilyGo, 42, 131_072, [0xAB; 32], &sk);

    let cmd_start = sign_command(
        SignedCommandPayload {
            device_id: [1, 2, 3, 4, 5, 6, 7, 8],
            challenge_nonce: [0x99; 16],
            monotonic_counter: 100,
            command: Command::Start { run_s: 900 },
        },
        &sk,
    );
    let cmd_ota = sign_command(
        SignedCommandPayload {
            device_id: [8, 7, 6, 5, 4, 3, 2, 1],
            challenge_nonce: [0x55; 16],
            monotonic_counter: 101,
            command: Command::OtaBegin(manifest),
        },
        &sk,
    );

    let mut batch = TelemetryBatch::new(77);
    assert!(batch.push(sample_snapshot()));
    assert!(batch.push(TelemetrySnapshot {
        vbat_mv: 11_800,
        fuel_pct_x2: 40,
        fuel_age_min: 99,
        doors_ajar_mask: 0,
        lock_state: LockState::Unlocked,
        vehicle_state: VehicleState::FaultCooldown { remaining_s: 120 },
        location: LocationReport::StaleGarageFix {
            lat_e7: 100,
            lon_e7: -200,
            acc_m: 25,
            age_min: 600,
        },
        flags: ValidityFlags::LOW_BATT_WARN | ValidityFlags::HISTORY_GAP,
        range_km: 0xFFFF,
        odometer_km: 0xFFFF_FFFF,
        coolant_c: i16::MIN,
        cabin_c_x10: i16::MIN,
        flags2: 0,
    }));
    assert!(batch.push(TelemetrySnapshot {
        vbat_mv: 12_100,
        fuel_pct_x2: 0,
        fuel_age_min: 0,
        doors_ajar_mask: 0,
        lock_state: LockState::Unknown,
        vehicle_state: VehicleState::Cranking { attempt: 2 },
        location: LocationReport::MovingHidden,
        flags: ValidityFlags::START_LOCKOUT,
        range_km: 120,
        odometer_km: 95_000,
        coolant_c: -12,
        cabin_c_x10: -85,
        flags2: ValidityFlags2::CABIN_VALID,
    }));

    let mut chunk_data = [0u8; OTA_CHUNK_MAX_LEN];
    for (i, b) in chunk_data[..256].iter_mut().enumerate() {
        *b = (i & 0xFF) as u8;
    }

    let packets = [
        Packet::Keepalive {
            vbat_mv: 12_345,
            state: 2,
        },
        Packet::ChallengeReq { req_id: 1 },
        Packet::ChallengeResp {
            req_id: 1,
            nonce: [0x42; 16],
        },
        Packet::CommandExec {
            req_id: 2,
            cmd: cmd_start,
        },
        Packet::CommandExec {
            req_id: 3,
            cmd: cmd_ota,
        },
        Packet::CommandResult {
            req_id: 2,
            outcome: CommandOutcome::Confirmed,
            snapshot: sample_snapshot(),
        },
        Packet::CommandResult {
            req_id: 3,
            outcome: CommandOutcome::Refused(RefusalReason::OtaDowngradeRejected),
            snapshot: sample_snapshot(),
        },
        Packet::CommandResult {
            req_id: 4,
            outcome: CommandOutcome::FaultAborted(FaultCode::CrankFailedNoRpm),
            snapshot: sample_snapshot(),
        },
        Packet::TelemetryPush(batch),
        Packet::BatchAck { batch_seq: 77 },
        Packet::AlertPush {
            alert_seq: 9,
            boot_id: 0xBEEF,
            age_s: 3_600,
            alert: AlertEvent::Fault(FaultCode::MidRunStall),
            snapshot: sample_snapshot(),
        },
        Packet::AlertPush {
            alert_seq: 10,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::LowBatteryWarning { vbat_mv: 11_500 },
            snapshot: sample_snapshot(),
        },
        Packet::AlertPush {
            alert_seq: 11,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::RemoteStartExpired,
            snapshot: sample_snapshot(),
        },
        Packet::AlertPush {
            alert_seq: 12,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::OtaCompleted {
                firmware_version: 42,
            },
            snapshot: sample_snapshot(),
        },
        Packet::AlertPush {
            alert_seq: 13,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::RemoteStartExpired,
            snapshot: sample_snapshot(),
        },
        Packet::AlertAck { alert_seq: 13 },
        Packet::OtaChunkReq(OtaChunkReq {
            version: 42,
            offset: 1024,
            len: 256,
        }),
        Packet::OtaChunkResp(OtaChunkResp {
            version: 42,
            offset: 1024,
            len: 256,
            data: chunk_data,
        }),
    ];

    for pkt in &packets {
        roundtrip(pkt);
    }
}

#[test]
fn wire_rejects_truncated_and_corrupted_frames() {
    let pkt = Packet::ChallengeResp {
        req_id: 99,
        nonce: [0xAA; 16],
    };
    let mut buf = [0u8; 64];
    let n = pkt.encode(&mut buf).unwrap();

    // Too short header
    assert_eq!(Packet::decode(&buf[..4]), Err(ProtoError::BufferTooShort));

    // Truncated payload
    assert_eq!(
        Packet::decode(&buf[..n - 1]),
        Err(ProtoError::BufferTooShort)
    );

    // Trailing bytes
    buf[n] = 0xFF;
    assert_eq!(
        Packet::decode(&buf[..n + 1]),
        Err(ProtoError::TrailingBytes)
    );

    // Bad magic
    let mut bad_magic = buf;
    bad_magic[0] = 0x00;
    assert_eq!(
        Packet::decode(&bad_magic[..n]),
        Err(ProtoError::InvalidMagic(0x00))
    );

    // Bad version
    let mut bad_ver = buf;
    bad_ver[1] = VERSION + 1;
    assert_eq!(
        Packet::decode(&bad_ver[..n]),
        Err(ProtoError::UnsupportedVersion(VERSION + 1))
    );

    // Bad tag
    let mut bad_tag = buf;
    bad_tag[2] = 0xFE;
    assert_eq!(
        Packet::decode(&bad_tag[..n]),
        Err(ProtoError::InvalidTag(0xFE))
    );

    // Oversized OTA chunk len in wire frame
    let bad_ota = [
        MAGIC, VERSION, 9, // OtaChunkReq
        10, 0, // payload len = 10
        1, 0, 0, 0, // version
        0, 0, 0, 0, // offset
        0x01, 0x02, // len = 513 > 512
    ];
    assert_eq!(Packet::decode(&bad_ota), Err(ProtoError::InvalidLength));

    // Buffer too small on encode
    let mut tiny = [0u8; 4];
    assert_eq!(pkt.encode(&mut tiny), Err(ProtoError::BufferTooShort));
}

#[test]
fn ed25519_command_and_ota_verification() {
    let sk = SigningKey::from_bytes(&[0x22; 32]);
    let vk = sk.verifying_key();
    let wrong_vk = SigningKey::from_bytes(&[0x33; 32]).verifying_key();

    // Command: valid, wrong key, mutated payload, mutated signature
    let mut cmd = sign_command(
        SignedCommandPayload {
            device_id: [0x10; 8],
            challenge_nonce: [0x20; 16],
            monotonic_counter: 55,
            command: Command::Lock,
        },
        &sk,
    );
    assert_eq!(verify_command(&cmd, &vk), Ok(()));
    assert_eq!(
        verify_command(&cmd, &wrong_vk),
        Err(ProtoError::InvalidSignature)
    );

    cmd.payload.monotonic_counter += 1;
    assert_eq!(verify_command(&cmd, &vk), Err(ProtoError::InvalidSignature));
    cmd.payload.monotonic_counter -= 1;
    assert_eq!(verify_command(&cmd, &vk), Ok(()));

    cmd.signature[0] ^= 0x01;
    assert_eq!(verify_command(&cmd, &vk), Err(ProtoError::InvalidSignature));

    // OTA Manifest: valid, wrong key, mutated byte
    let mut manifest = OtaManifest::sign(OtaBoard::LilyGo, 7, 65_536, [0xEE; 32], &sk);
    assert_eq!(manifest.verify(OtaBoard::LilyGo, &vk), Ok(()));
    assert_eq!(
        manifest.verify(OtaBoard::LilyGo, &wrong_vk),
        Err(ProtoError::InvalidSignature)
    );

    manifest.sha256[31] ^= 0x80;
    assert_eq!(
        manifest.verify(OtaBoard::LilyGo, &vk),
        Err(ProtoError::InvalidSignature)
    );
}

/// Installed modules check these bytes: a change makes every update for them invalid.
#[test]
fn the_signed_bytes_of_a_manifest_name_its_board() {
    let signed_bytes =
        |board| OtaManifest::canonical_signing_bytes(board, 0x0102_0304, 0x0506_0708, &[0xAB; 32]);
    let mut expected = b"RSTART-OTA-V1\x04\x03\x02\x01\x08\x07\x06\x05".to_vec();
    expected.extend([0xAB; 32]);
    assert_eq!(signed_bytes(OtaBoard::LilyGo).as_slice(), expected);
    expected[..13].copy_from_slice(b"RSTART-OTA-W1");
    assert_eq!(signed_bytes(OtaBoard::Waveshare).as_slice(), expected);

    let sk = SigningKey::from_bytes(&[0x11; 32]);
    let manifest = OtaManifest::sign(OtaBoard::Waveshare, 7, 65_536, [0xEE; 32], &sk);
    let verified = |board| manifest.verify(board, &sk.verifying_key());
    assert_eq!(verified(OtaBoard::Waveshare), Ok(()));
    let refused = Err(ProtoError::InvalidSignature);
    assert_eq!(verified(OtaBoard::LilyGo), refused);
}

#[test]
fn noise_ik_handshake_transport_replay_and_tamper() {
    let is_priv = [0x01u8; 32];
    let ie_priv = [0x02u8; 32];
    let rs_priv = [0x03u8; 32];
    let re_priv = [0x04u8; 32];

    let is_pub = x25519_public_from_secret(&is_priv);
    let rs_pub = x25519_public_from_secret(&rs_priv);

    let (init, init_state) = initiator_start(is_priv, ie_priv, rs_pub).unwrap();
    let mut init_wire = [0u8; HandshakeInit::WIRE_LEN];
    init.encode(&mut init_wire).unwrap();
    let init_dec = HandshakeInit::decode(&init_wire).unwrap();

    let (resp, peer_is_pub, mut r_sess) =
        responder_accept(rs_priv, re_priv, &init_dec, 1_000).unwrap();
    assert_eq!(peer_is_pub, is_pub);

    let mut resp_wire = [0u8; HandshakeResp::WIRE_LEN];
    resp.encode(&mut resp_wire).unwrap();
    let resp_dec = HandshakeResp::decode(&resp_wire).unwrap();

    let mut i_sess = initiator_finish(init_state, &resp_dec, 1_000).unwrap();

    // Bidirectional encrypt/decrypt
    let mut ct = [0u8; 128];
    let mut pt = [0u8; 128];
    let n = i_sess.encrypt(b"aad", b"hello responder", &mut ct).unwrap();
    let m = r_sess.decrypt(b"aad", &ct[..n], &mut pt).unwrap();
    assert_eq!(&pt[..m], b"hello responder");

    let n2 = r_sess
        .encrypt(b"aad2", b"hello initiator", &mut ct)
        .unwrap();
    let m2 = i_sess.decrypt(b"aad2", &ct[..n2], &mut pt).unwrap();
    assert_eq!(&pt[..m2], b"hello initiator");

    // Replay rejection
    let n3 = i_sess.encrypt(b"aad", b"msg1", &mut ct).unwrap();
    let m3 = r_sess.decrypt(b"aad", &ct[..n3], &mut pt).unwrap();
    assert_eq!(&pt[..m3], b"msg1");
    assert_eq!(
        r_sess.decrypt(b"aad", &ct[..n3], &mut pt),
        Err(ProtoError::ReplayDetected)
    );

    // Tamper rejection (ciphertext, tag, aad) does not poison replay window
    let n4 = i_sess.encrypt(b"aad", b"msg2", &mut ct).unwrap();
    let mut tampered = ct;
    tampered[9] ^= 0xFF;
    assert_eq!(
        r_sess.decrypt(b"aad", &tampered[..n4], &mut pt),
        Err(ProtoError::CryptoError)
    );
    assert_eq!(
        r_sess.decrypt(b"wrong-aad", &ct[..n4], &mut pt),
        Err(ProtoError::CryptoError)
    );
    // Genuine frame with same counter still succeeds
    let m4 = r_sess.decrypt(b"aad", &ct[..n4], &mut pt).unwrap();
    assert_eq!(&pt[..m4], b"msg2");

    // Rekey check
    assert!(!i_sess.needs_rekey(1_000 + REKEY_INTERVAL_MS - 1));
    assert!(i_sess.needs_rekey(1_000 + REKEY_INTERVAL_MS));
}

#[test]
fn replay_window_out_of_order_and_64_packet_boundary() {
    let mut rw = ReplayWindow::new();
    assert_eq!(rw.check_and_record(10), Ok(()));
    assert_eq!(rw.check_and_record(10), Err(ProtoError::ReplayDetected));
    // Out-of-order within window
    assert_eq!(rw.check_and_record(5), Ok(()));
    assert_eq!(rw.check_and_record(5), Err(ProtoError::ReplayDetected));
    // Advance to 100
    assert_eq!(rw.check_and_record(100), Ok(()));
    // 100 - 63 = 37 is still inside the 64-packet window
    assert_eq!(rw.check_and_record(37), Ok(()));
    // 100 - 64 = 36 is outside the window
    assert_eq!(rw.check_and_record(36), Err(ProtoError::ReplayDetected));
}

#[test]
fn panic_commands_and_flag_roundtrip_and_auth() {
    let sk = SigningKey::from_bytes(&[0x44; 32]);
    let vk = sk.verifying_key();

    for (counter, command) in [(1, Command::PanicPress), (3, Command::TrunkRelease)] {
        let cmd = sign_command(
            SignedCommandPayload {
                device_id: [0xAB; 8],
                challenge_nonce: [0xCD; 16],
                monotonic_counter: counter,
                command,
            },
            &sk,
        );
        assert_eq!(verify_command(&cmd, &vk), Ok(()));

        let pkt = Packet::CommandExec {
            req_id: counter as u32,
            cmd,
        };
        roundtrip(&pkt);
    }

    roundtrip(&Packet::CommandResult {
        req_id: 1,
        outcome: CommandOutcome::Confirmed,
        snapshot: sample_snapshot(),
    });
}

#[test]
fn forged_handshake_init_without_static_priv_is_rejected() {
    use blake2::{Blake2s256, Digest};
    use chacha20poly1305::{AeadInPlace, Key, KeyInit, XChaCha20Poly1305, XNonce};
    use x25519_dalek::{PublicKey, StaticSecret};

    let victim_is_priv = [0x11u8; 32];
    let victim_is_pub = x25519_public_from_secret(&victim_is_priv);
    let rs_priv = [0x33u8; 32];
    let rs_pub = x25519_public_from_secret(&rs_priv);
    let re_priv = [0x44u8; 32];

    // Attacker knows rs_pub and victim_is_pub, generates own ephemeral key,
    // computes valid es and k1, encrypts victim_is_pub with valid tag,
    // but does NOT know victim_is_priv so cannot compute ss or valid ss_tag.
    let att_e_priv = [0x99u8; 32];
    let att_e_pub = x25519_public_from_secret(&att_e_priv);
    let es = StaticSecret::from(att_e_priv)
        .diffie_hellman(&PublicKey::from(rs_pub))
        .to_bytes();

    let mut h = Blake2s256::new();
    h.update(b"RSTART-IK-K1");
    h.update(es);
    h.update(att_e_pub);
    h.update(rs_pub);
    let k1: [u8; 32] = h.finalize().into();

    const PREFIX: &[u8] = b"RSTART-NOISE-IK-V1";
    let mut ad = [0u8; PREFIX.len() + 64];
    ad[0..PREFIX.len()].copy_from_slice(PREFIX);
    ad[PREFIX.len()..PREFIX.len() + 32].copy_from_slice(&att_e_pub);
    ad[PREFIX.len() + 32..PREFIX.len() + 64].copy_from_slice(&rs_pub);

    let cipher = XChaCha20Poly1305::new(Key::from_slice(&k1));
    let mut encrypted_s_pub = victim_is_pub;
    let tag = cipher
        .encrypt_in_place_detached(&XNonce::from([0u8; 24]), &ad, &mut encrypted_s_pub)
        .unwrap();
    let mut tag_bytes = [0u8; 16];
    tag_bytes.copy_from_slice(tag.as_slice());

    let forged = HandshakeInit {
        e_pub: att_e_pub,
        encrypted_s_pub,
        tag: tag_bytes,
        ss_tag: [0u8; 16],
    };

    assert!(matches!(
        responder_accept(rs_priv, re_priv, &forged, 1_000),
        Err(ProtoError::CryptoError)
    ));

    // Non-contributory (all-zero) public key is rejected by dh()
    assert!(matches!(
        initiator_start(victim_is_priv, att_e_priv, [0u8; 32]),
        Err(ProtoError::CryptoError)
    ));
}

#[test]
fn new_commands_alerts_and_telemetry_fields_roundtrip() {
    let sk = SigningKey::from_bytes(&[0x55; 32]);
    let vk = sk.verifying_key();

    for (counter, command) in [
        (1, Command::Start { run_s: 60 }),
        (2, Command::ExtendRun { add_s: 1800 }),
        (3, Command::EnableBleOta),
    ] {
        let cmd = sign_command(
            SignedCommandPayload {
                device_id: [0x12; 8],
                challenge_nonce: [0x34; 16],
                monotonic_counter: counter,
                command,
            },
            &sk,
        );
        assert_eq!(verify_command(&cmd, &vk), Ok(()));
        roundtrip(&Packet::CommandExec {
            req_id: counter as u32,
            cmd,
        });
    }

    // Default snapshot uses unknown sentinels
    let def = TelemetrySnapshot::default();
    assert_eq!(def.range_km, UNKNOWN_RANGE_KM);
    assert_eq!(def.odometer_km, UNKNOWN_ODOMETER_KM);
    assert_eq!(def.coolant_c, UNKNOWN_COOLANT_C);
    assert_eq!(UNKNOWN_FUEL_PCT_X2, 0xFF);

    let mut snap = sample_snapshot();
    snap.doors_ajar_mask = DoorMask::DRIVER
        | DoorMask::PASSENGER
        | DoorMask::REAR_LEFT
        | DoorMask::REAR_RIGHT
        | DoorMask::TRUNK_AJAR;
    snap.flags |= ValidityFlags::RANGE_ESTIMATED;
    snap.range_km = 305;
    snap.odometer_km = 201_500;
    snap.coolant_c = -18;

    let packets = [
        Packet::CommandResult {
            req_id: 10,
            outcome: CommandOutcome::Refused(RefusalReason::LowFuelLockout),
            snapshot: snap,
        },
        Packet::CommandResult {
            req_id: 11,
            outcome: CommandOutcome::Refused(RefusalReason::Busy),
            snapshot: def,
        },
        Packet::CommandResult {
            req_id: 12,
            outcome: CommandOutcome::FaultAborted(FaultCode::LowFuelCutoff),
            snapshot: snap,
        },
        Packet::AlertPush {
            alert_seq: 20,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::WarmupReady { coolant_c: 65 },
            snapshot: snap,
        },
    ];

    for pkt in &packets {
        roundtrip(pkt);
    }
}

#[test]
fn ble_fragmenter_and_reassembler_single_multi_drop_and_oversize() {
    assert_ne!(BLE_OTA_SERVICE_UUID, BLE_OTA_TX_CHAR_UUID);
    assert_ne!(BLE_OTA_SERVICE_UUID, BLE_OTA_RX_CHAR_UUID);
    assert_ne!(BLE_OTA_TX_CHAR_UUID, BLE_OTA_RX_CHAR_UUID);
    assert_eq!(MAX_BLE_ATT_PAYLOAD, 512);

    // 1. Single-fragment frame
    let small = b"hello rstart ble";
    let mut frag = BleFragmenter::new(small, 1, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let mut rx = BleReassembler::<1024>::new();
    let mut att_buf = [0u8; DEFAULT_BLE_ATT_PAYLOAD];

    let n = frag.next_fragment(&mut att_buf).unwrap();
    assert!(frag.next_fragment(&mut att_buf).is_none());
    let out = rx.push(&att_buf[..n]).unwrap().unwrap();
    assert_eq!(out, small);

    // 2. Multi-fragment 600 B frame across 180 B MTU (176 B payload/frag => 4 fragments)
    let mut big = [0u8; 600];
    for (i, b) in big.iter_mut().enumerate() {
        *b = ((i * 31) & 0xFF) as u8;
    }
    let mut frag = BleFragmenter::new(&big, 7, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let mut count = 0usize;
    let mut reassembled_len = None;
    while let Some(n) = frag.next_fragment(&mut att_buf) {
        count += 1;
        assert!(n <= DEFAULT_BLE_ATT_PAYLOAD);
        if let Some(frame) = rx.push(&att_buf[..n]).unwrap() {
            assert_eq!(frame, &big[..]);
            reassembled_len = Some(frame.len());
        }
    }
    assert_eq!(count, 4);
    assert_eq!(reassembled_len, Some(600));

    // 3. Dropped middle fragment recovery
    let mut frag = BleFragmenter::new(&big, 8, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let mut frags = [[0u8; DEFAULT_BLE_ATT_PAYLOAD]; 4];
    let mut lens = [0usize; 4];
    for i in 0..4 {
        lens[i] = frag.next_fragment(&mut frags[i]).unwrap();
    }
    assert_eq!(rx.push(&frags[0][..lens[0]]), Ok(None));
    // Drop frags[1], push frags[2] -> error + clean reset
    assert_eq!(
        rx.push(&frags[2][..lens[2]]),
        Err(ProtoError::InvalidLength)
    );
    // Subsequent valid frame succeeds cleanly
    let mut frag_ok = BleFragmenter::new(small, 9, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let n = frag_ok.next_fragment(&mut att_buf).unwrap();
    assert_eq!(rx.push(&att_buf[..n]).unwrap().unwrap(), small);

    // 4. Oversized frame rejection (total_len > MAX_FRAME)
    let mut small_rx = BleReassembler::<128>::new();
    let mut big_frag = BleFragmenter::new(&big, 10, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
    let n = big_frag.next_fragment(&mut att_buf).unwrap();
    assert_eq!(small_rx.push(&att_buf[..n]), Err(ProtoError::InvalidLength));
}

#[test]
fn udp_framing_helpers_roundtrip_and_error_cases() {
    let is_priv = [0x11u8; 32];
    let ie_priv = [0x22u8; 32];
    let rs_priv = [0x33u8; 32];
    let re_priv = [0x44u8; 32];
    let rs_pub = x25519_public_from_secret(&rs_priv);
    let device_id = [0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04];

    let (init, init_state) = initiator_start(is_priv, ie_priv, rs_pub).unwrap();
    let mut init_dgram = [0u8; 1 + HandshakeInit::WIRE_LEN];
    let init_len = encode_udp_handshake_init(&init, &mut init_dgram).unwrap();
    assert_eq!(init_len, 1 + HandshakeInit::WIRE_LEN);
    assert_eq!(init_dgram[0], UDP_FRAME_HANDSHAKE_INIT);
    assert_eq!(
        HandshakeInit::decode(&init_dgram[1..init_len]).unwrap(),
        init
    );

    let (resp, _peer_pub, mut r_sess) = responder_accept(rs_priv, re_priv, &init, 5_000).unwrap();
    let mut resp_dgram = [0u8; 1 + HandshakeResp::WIRE_LEN];
    let resp_len = encode_udp_handshake_resp(&resp, &mut resp_dgram).unwrap();
    assert_eq!(resp_len, 1 + HandshakeResp::WIRE_LEN);
    assert_eq!(resp_dgram[0], UDP_FRAME_HANDSHAKE_RESP);
    assert_eq!(
        HandshakeResp::decode(&resp_dgram[1..resp_len]).unwrap(),
        resp
    );

    let mut i_sess = initiator_finish(init_state, &resp, 5_000).unwrap();

    let pkt = Packet::Keepalive {
        vbat_mv: 12_600,
        state: 1,
    };
    let mut scratch = [0u8; 256];
    let mut dgram = [0u8; 256];
    let n = encode_udp_transport(&device_id, &mut i_sess, &pkt, &mut scratch, &mut dgram).unwrap();
    assert_eq!(dgram[0], UDP_FRAME_TRANSPORT);
    assert_eq!(&dgram[1..9], &device_id);

    // Wrong frame tag rejected
    let mut bad_tag = dgram;
    bad_tag[0] = UDP_FRAME_HANDSHAKE_INIT;
    assert_eq!(
        decode_udp_transport(&device_id, &mut r_sess, &bad_tag[..n], &mut scratch),
        Err(ProtoError::InvalidTag(UDP_FRAME_HANDSHAKE_INIT))
    );

    // Wrong device_id rejected without poisoning replay window
    let wrong_dev = [0xFFu8; 8];
    assert_eq!(
        decode_udp_transport(&wrong_dev, &mut r_sess, &dgram[..n], &mut scratch),
        Err(ProtoError::CryptoError)
    );

    // Truncated datagram rejected
    assert_eq!(
        decode_udp_transport(&device_id, &mut r_sess, &dgram[..8], &mut scratch),
        Err(ProtoError::BufferTooShort)
    );

    // Valid decode succeeds
    let decoded = decode_udp_transport(&device_id, &mut r_sess, &dgram[..n], &mut scratch).unwrap();
    assert_eq!(decoded, pkt);
}

#[test]
fn authenticated_command_wire_codec_roundtrip() {
    let sk = SigningKey::from_bytes(&[0x77; 32]);
    let vk = sk.verifying_key();
    let manifest = OtaManifest::sign(OtaBoard::LilyGo, 9, 4096, [0x42; 32], &sk);

    for (counter, command) in [
        (1, Command::Start { run_s: 900 }),
        (2, Command::ExtendRun { add_s: 300 }),
        (3, Command::OtaBegin(manifest)),
        (4, Command::EnableBleOta),
    ] {
        let cmd = sign_command(
            SignedCommandPayload {
                device_id: [1, 2, 3, 4, 5, 6, 7, 8],
                challenge_nonce: [0xEE; 16],
                monotonic_counter: counter,
                command,
            },
            &sk,
        );
        let mut buf = [0u8; 256];
        let n = cmd.encode_wire(&mut buf).unwrap();
        let decoded = AuthenticatedCommand::decode_wire(&buf[..n]).unwrap();
        assert_eq!(decoded, cmd);
        assert_eq!(decoded.verify(&vk), Ok(()));

        // Truncated input rejected
        assert_eq!(
            AuthenticatedCommand::decode_wire(&buf[..n - 1]),
            Err(ProtoError::BufferTooShort)
        );
        // Trailing bytes rejected
        buf[n] = 0xAA;
        assert_eq!(
            AuthenticatedCommand::decode_wire(&buf[..n + 1]),
            Err(ProtoError::TrailingBytes)
        );
    }
}

fn sample_fix() -> GpsFix {
    GpsFix {
        lat_e7: 449_000_000,
        lon_e7: -635_000_000,
        accuracy_m: 7,
        age_s: 12,
    }
}

fn sample_trip() -> TripRecord {
    TripRecord {
        trip_id: 42,
        start_unix: 1_800_000_000,
        end_unix: 1_800_001_200,
        duration_s: 1_200,
        start_fix: Some(sample_fix()),
        end_fix: None,
        odo_start_km: 148_000,
        odo_end_km: 148_021,
        distance_m: 20_850,
        distance_quality: rstart_proto::DistanceQuality::Legacy,
        fuel_used_ml: 1_730,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: 150,
        fuel_end_pct_x2: 0xFF,
        max_speed_kmh: 104,
    }
}

#[test]
fn run_duration_commands_defrost_tag_reserved_and_new_refusals() {
    let sk = SigningKey::from_bytes(&[0x66; 32]);
    let mk = |command| {
        sign_command(
            SignedCommandPayload {
                device_id: [9; 8],
                challenge_nonce: [3; 16],
                monotonic_counter: 5,
                command,
            },
            &sk,
        )
    };
    // run_s / add_s are covered by the signature preimage.
    let a = mk(Command::Start { run_s: 600 });
    let b = mk(Command::Start { run_s: 601 });
    assert_ne!(a.signature, b.signature);
    let c = mk(Command::ExtendRun { add_s: 60 });
    let mut buf = [0u8; 256];
    let n = c.encode_wire(&mut buf).unwrap();
    assert_eq!(AuthenticatedCommand::decode_wire(&buf[..n]).unwrap(), c);
    // Tag byte of the command sits after device_id(8) + nonce(16) + counter(8).
    assert_eq!(buf[32], 12);

    // Legacy SetRearDefrost tag 10 is reserved and must fail to decode.
    let mut legacy = buf;
    legacy[32] = 10;
    assert_eq!(
        AuthenticatedCommand::decode_wire(&legacy[..n]),
        Err(ProtoError::InvalidTag(10))
    );

    assert_eq!(
        RefusalReason::from_u8(12),
        Ok(RefusalReason::RunLimitReached)
    );
    assert_eq!(RefusalReason::from_u8(13), Ok(RefusalReason::NotParked));
    assert_eq!(
        RefusalReason::from_u8(14),
        Ok(RefusalReason::InvalidArgument)
    );
    assert_eq!(RefusalReason::from_u8(15), Ok(RefusalReason::NotRunning));
    assert_eq!(RefusalReason::from_u8(16), Ok(RefusalReason::CarAwake));
    assert_eq!(RefusalReason::from_u8(17), Ok(RefusalReason::FaultLatched));
    assert_eq!(RefusalReason::from_u8(18), Ok(RefusalReason::FuelUnknown));
    assert_eq!(RefusalReason::from_u8(19), Ok(RefusalReason::Busy));
    assert!(RefusalReason::from_u8(20).is_err());
    assert_eq!(FaultCode::from_u8(10), Ok(FaultCode::StartStuck));
    assert_eq!(FaultCode::from_u8(17), Ok(FaultCode::BrakeSenseFault));
    assert_eq!(
        FaultCode::from_u8(18),
        Ok(FaultCode::StartAbandonedCarAwake)
    );
    assert!(FaultCode::from_u8(19).is_err());
    assert!(FaultCode::from_u8(20).is_err());
    assert_eq!(ValidityFlags2::FAULT_LATCHED, 1 << 2);
    assert_eq!(ValidityFlags::RANGE_ESTIMATED, 1 << 7);
}

#[test]
fn parked_refuel_alerts_and_trip_packets_roundtrip() {
    let snap = sample_snapshot();
    for alert in [
        AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: Some(sample_fix()),
            fuel_pct_x2: 120,
            odometer_km: 148_021,
        },
        AlertEvent::Parked {
            source: ParkSource::KeyOff,
            last_fix: None,
            fuel_pct_x2: 0xFF,
            odometer_km: 0,
        },
        AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 180,
            location: Some(sample_fix()),
        },
        AlertEvent::RefuelDetected {
            pct_before_x2: 40,
            pct_after_x2: 180,
            location: None,
        },
    ] {
        roundtrip(&Packet::AlertPush {
            alert_seq: 3,
            boot_id: 0,
            age_s: 0,
            alert,
            snapshot: snap,
        });
    }
    roundtrip(&Packet::TripPush(sample_trip()));
    let mut t2 = sample_trip();
    t2.start_fix = None;
    t2.end_fix = Some(sample_fix());
    t2.fuel_method = FuelMethod::Estimate;
    roundtrip(&Packet::TripPush(t2));
    roundtrip(&Packet::TripAck { trip_id: 42 });

    // Invalid fuel method tag rejected.
    let mut buf = [0u8; 256];
    let n = Packet::TripPush(sample_trip()).encode(&mut buf).unwrap();
    let fm_idx = n - 4;
    assert_eq!(buf[fm_idx], FuelMethod::Maf as u8);
    buf[fm_idx] = 9;
    assert_eq!(Packet::decode(&buf[..n]), Err(ProtoError::InvalidTag(9)));

    // Cabin sentinels in defaults.
    let def = TelemetrySnapshot::default();
    assert_eq!(def.cabin_c_x10, UNKNOWN_CABIN_C_X10);
    assert_eq!(def.flags2, 0);
}

#[test]
fn time_sync_roundtrip_and_tag() {
    for unix_s in [0, 1, 1_797_000_000, u32::MAX] {
        roundtrip(&Packet::TimeSync { unix_s });
    }
    let mut buf = [0u8; 16];
    let n = Packet::TimeSync {
        unix_s: 0x0102_0304,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(n, HEADER_LEN + 4);
    assert_eq!(buf[2], 15);
    assert_eq!(&buf[HEADER_LEN..n], &[0x04, 0x03, 0x02, 0x01]);
    // Short payload is rejected.
    buf[3] = 3;
    assert_eq!(
        Packet::decode(&buf[..HEADER_LEN + 3]),
        Err(ProtoError::BufferTooShort)
    );
}

// ---- Offline log: LogRecord, StoredAlert, LogPush, LogAck (wire version 2) ----

use rstart_proto::{
    LogAck, LogBody, LogChunk, LogEvent, LogRecord, LogStream, StoredAlert, LOG_CHUNK_HEADER_BYTES,
    MAX_LOG_CHUNK_BYTES, MAX_LOG_PUSH_PAYLOAD, MAX_LOG_RECORD_BYTES, MAX_STORED_ALERT_BYTES,
};

fn rec(seq: u32, body: LogBody) -> LogRecord {
    LogRecord {
        seq,
        boot_id: 7,
        mono_s: 1_000 + seq,
        body,
    }
}

fn all_log_bodies() -> [LogBody; 6] {
    [
        LogBody::Telem(sample_snapshot()),
        LogBody::Fix(sample_fix()),
        LogBody::Event(LogEvent::IgnitionOn),
        LogBody::Event(LogEvent::IgnitionOff),
        LogBody::Event(LogEvent::GnssFault),
        LogBody::Event(LogEvent::Anchor {
            utc_unix: 1_797_000_000,
        }),
    ]
}

/// Frames a raw payload under `tag` with the current header.
fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![MAGIC, VERSION, tag];
    v.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    v.extend_from_slice(payload);
    v
}

fn chunk_payload(prev: u32, first: u32, count: u8, records: &[LogRecord]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&7u16.to_le_bytes());
    p.extend_from_slice(&5_000u32.to_le_bytes());
    p.extend_from_slice(&prev.to_le_bytes());
    p.extend_from_slice(&first.to_le_bytes());
    p.push(count);
    for r in records {
        let mut b = [0u8; MAX_LOG_RECORD_BYTES];
        let n = r.encode(&mut b).unwrap();
        p.extend_from_slice(&b[..n]);
    }
    p
}

#[test]
fn wire_version_is_3() {
    assert_eq!(VERSION, 3);
}

#[test]
fn log_record_roundtrip_sizes_and_errors() {
    for (i, body) in all_log_bodies().into_iter().enumerate() {
        let r = rec(i as u32 + 1, body);
        let mut buf = [0u8; 64];
        let n = r.encode(&mut buf).unwrap();
        assert!(n <= MAX_LOG_RECORD_BYTES);
        // Trailing bytes are left for the next record.
        buf[n] = 0xAA;
        assert_eq!(LogRecord::decode(&buf[..n + 1]), Ok((r, n)));
        // Every truncation fails cleanly.
        for cut in 0..n {
            assert_eq!(
                LogRecord::decode(&buf[..cut]),
                Err(ProtoError::BufferTooShort)
            );
        }
        // Encoding into a buffer one byte short fails.
        let mut small = [0u8; 64];
        assert_eq!(
            r.encode(&mut small[..n - 1]),
            Err(ProtoError::BufferTooShort)
        );
    }

    // The largest snapshot gives the maximum record size.
    let max = rec(1, LogBody::Telem(sample_snapshot()));
    let mut buf = [0u8; 64];
    assert_eq!(max.encode(&mut buf).unwrap(), MAX_LOG_RECORD_BYTES);
    assert_eq!(MAX_LOG_RECORD_BYTES, 48);

    // Exact layout of an event record.
    let anchor = LogRecord {
        seq: 0x0102_0304,
        boot_id: 0x0506,
        mono_s: 0x0708_090A,
        body: LogBody::Event(LogEvent::Anchor {
            utc_unix: 0x0B0C_0D0E,
        }),
    };
    let n = anchor.encode(&mut buf).unwrap();
    assert_eq!(
        &buf[..n],
        &[4, 3, 2, 1, 6, 5, 0x0A, 9, 8, 7, 2, 3, 0x0E, 0x0D, 0x0C, 0x0B]
    );

    // Bad body kind and bad event tag.
    let mut bad = buf;
    bad[10] = 3;
    assert_eq!(LogRecord::decode(&bad[..n]), Err(ProtoError::InvalidTag(3)));
    let mut bad = buf;
    bad[11] = 4;
    assert_eq!(LogRecord::decode(&bad[..n]), Err(ProtoError::InvalidTag(4)));
}

#[test]
fn stored_alert_roundtrip_max_size_and_errors() {
    let max = StoredAlert {
        alert_seq: 42,
        boot_id: 3,
        mono_s: 86_400,
        alert: AlertEvent::Parked {
            source: ParkSource::GearPark,
            last_fix: Some(sample_fix()),
            fuel_pct_x2: 120,
            odometer_km: 150_000,
        },
        snapshot: sample_snapshot(),
    };
    let mut buf = [0u8; 128];
    let n = max.encode(&mut buf).unwrap();
    assert_eq!(n, MAX_STORED_ALERT_BYTES);
    assert_eq!(MAX_STORED_ALERT_BYTES, 67);
    assert_eq!(StoredAlert::decode(&buf[..n + 3]), Ok((max, n)));
    for cut in 0..n {
        assert_eq!(
            StoredAlert::decode(&buf[..cut]),
            Err(ProtoError::BufferTooShort)
        );
    }
    assert_eq!(max.encode(&mut [0u8; 66]), Err(ProtoError::BufferTooShort));

    let small = StoredAlert {
        alert_seq: 1,
        boot_id: 0,
        mono_s: 0,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    };
    let n = small.encode(&mut buf).unwrap();
    assert_eq!(StoredAlert::decode(&buf[..n]), Ok((small, n)));
    // Bad alert tag.
    buf[10] = 99;
    assert_eq!(
        StoredAlert::decode(&buf[..n]),
        Err(ProtoError::InvalidTag(99))
    );
}

#[test]
fn log_push_roundtrip_iterator_and_max_size() {
    let mut chunk = LogChunk::new(7, 5_000, 100);
    assert!(chunk.is_empty());
    assert_eq!(chunk.remaining(), MAX_LOG_CHUNK_BYTES);
    assert_eq!(
        MAX_LOG_CHUNK_BYTES + LOG_CHUNK_HEADER_BYTES,
        MAX_LOG_PUSH_PAYLOAD
    );

    // Fill with max-size records (gaps between seqs are allowed), then a small one.
    let mut pushed = Vec::new();
    let mut seq = 101;
    loop {
        let r = rec(seq, LogBody::Telem(sample_snapshot()));
        match chunk.push(&r) {
            Ok(()) => pushed.push(r),
            Err(e) => {
                assert_eq!(e, ProtoError::BufferTooShort);
                break;
            }
        }
        seq += 3;
    }
    assert_eq!(pushed.len(), MAX_LOG_CHUNK_BYTES / MAX_LOG_RECORD_BYTES);
    let fix = rec(seq, LogBody::Fix(sample_fix()));
    chunk.push(&fix).unwrap();
    pushed.push(fix);
    // A full chunk rejects a record and is left unchanged.
    let before = chunk;
    assert_eq!(
        chunk.push(&rec(seq + 1, LogBody::Event(LogEvent::GnssFault))),
        Err(ProtoError::BufferTooShort)
    );
    assert_eq!(chunk, before);

    assert_eq!(chunk.count() as usize, pushed.len());
    assert_eq!(chunk.first_seq(), 101);
    assert_eq!(chunk.last_seq(), seq);
    assert!(chunk.records().eq(pushed.iter().copied()));

    let pkt = Packet::LogPush(chunk);
    let mut buf = [0u8; 600];
    let n = pkt.encode(&mut buf).unwrap();
    assert_eq!(buf[2], 14);
    assert!(n - HEADER_LEN <= MAX_LOG_PUSH_PAYLOAD);
    assert_eq!(
        n - HEADER_LEN,
        LOG_CHUNK_HEADER_BYTES + chunk.record_bytes().len()
    );
    let decoded = Packet::decode(&buf[..n]).unwrap();
    assert_eq!(decoded, pkt);
    match decoded {
        Packet::LogPush(c) => assert!(c.records().eq(pushed.iter().copied())),
        _ => panic!("wrong variant"),
    }

    // Truncation anywhere in the payload is rejected.
    for cut in HEADER_LEN..n {
        let mut t = buf[..cut].to_vec();
        let len = (cut - HEADER_LEN) as u16;
        t[3..5].copy_from_slice(&len.to_le_bytes());
        assert!(Packet::decode(&t).is_err(), "cut at {cut} decoded");
    }

    // Encoding into a short output buffer fails.
    assert_eq!(
        pkt.encode(&mut buf[..n - 1]),
        Err(ProtoError::BufferTooShort)
    );
}

#[test]
fn log_push_count_zero_and_push_encoded() {
    let empty = LogChunk::new(1, 2, 3);
    roundtrip(&Packet::LogPush(empty));
    let mut buf = [0u8; 64];
    let n = Packet::LogPush(empty).encode(&mut buf).unwrap();
    assert_eq!(n, HEADER_LEN + LOG_CHUNK_HEADER_BYTES);
    assert_eq!(empty.records().count(), 0);

    // push_encoded accepts a verbatim flash item and matches push.
    let r = rec(4, LogBody::Event(LogEvent::IgnitionOn));
    let mut item = [0u8; MAX_LOG_RECORD_BYTES + 1];
    let len = r.encode(&mut item).unwrap();
    let mut a = LogChunk::new(1, 2, 3);
    let mut b = LogChunk::new(1, 2, 3);
    a.push(&r).unwrap();
    b.push_encoded(&item[..len]).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        LogChunk::new(1, 2, 3).push_encoded(&item[..len + 1]),
        Err(ProtoError::TrailingBytes)
    );
    assert_eq!(
        LogChunk::new(1, 2, 3).push_encoded(&item[..len - 1]),
        Err(ProtoError::BufferTooShort)
    );
}

#[test]
fn log_push_sequence_rules() {
    let ev = |s| rec(s, LogBody::Event(LogEvent::GnssFault));

    // Builder: first seq must exceed prev_last_seq, later seqs must strictly increase.
    let mut c = LogChunk::new(7, 0, 10);
    assert_eq!(c.push(&ev(10)), Err(ProtoError::InvalidSequence));
    assert_eq!(c.push(&ev(9)), Err(ProtoError::InvalidSequence));
    c.push(&ev(15)).unwrap();
    assert_eq!(c.push(&ev(15)), Err(ProtoError::InvalidSequence));
    assert_eq!(c.push(&ev(14)), Err(ProtoError::InvalidSequence));
    c.push(&ev(16)).unwrap();
    assert_eq!(c.count(), 2);

    // Decoder: valid hand-built frame.
    let ok = frame(14, &chunk_payload(10, 11, 2, &[ev(11), ev(40)]));
    let Packet::LogPush(d) = Packet::decode(&ok).unwrap() else {
        panic!("wrong variant")
    };
    assert_eq!((d.prev_last_seq, d.first_seq(), d.last_seq()), (10, 11, 40));

    // Duplicate seq, decreasing seq, seq not above prev_last_seq, first_seq mismatch.
    for (prev, first, recs) in [
        (10, 11, vec![ev(11), ev(11)]),
        (10, 12, vec![ev(12), ev(11)]),
        (10, 10, vec![ev(10)]),
        (10, 12, vec![ev(11)]),
        (0, 5, vec![]),
    ] {
        let f = frame(14, &chunk_payload(prev, first, recs.len() as u8, &recs));
        assert_eq!(Packet::decode(&f), Err(ProtoError::InvalidSequence));
    }

    // Count larger than the records present, and smaller (leftover bytes).
    let f = frame(14, &chunk_payload(10, 11, 2, &[ev(11)]));
    assert_eq!(Packet::decode(&f), Err(ProtoError::BufferTooShort));
    let f = frame(14, &chunk_payload(10, 11, 1, &[ev(11), ev(12)]));
    assert_eq!(Packet::decode(&f), Err(ProtoError::TrailingBytes));

    // Bad record kind inside a chunk.
    let mut p = chunk_payload(10, 11, 1, &[ev(11)]);
    p[LOG_CHUNK_HEADER_BYTES + 10] = 9;
    assert_eq!(
        Packet::decode(&frame(14, &p)),
        Err(ProtoError::InvalidTag(9))
    );
}

#[test]
fn log_push_oversize_payload_rejected() {
    // 481-byte payload made of valid records: rejected by the payload cap.
    let mut recs = Vec::new();
    let mut p = chunk_payload(0, 1, 0, &[]);
    let mut seq = 1;
    while p.len() <= MAX_LOG_PUSH_PAYLOAD {
        let r = rec(seq, LogBody::Event(LogEvent::IgnitionOff));
        recs.push(r);
        p = chunk_payload(0, 1, recs.len() as u8, &recs);
        seq += 1;
    }
    assert!(p.len() > MAX_LOG_PUSH_PAYLOAD);
    assert_eq!(
        Packet::decode(&frame(14, &p)),
        Err(ProtoError::InvalidLength)
    );
    // One record fewer fits.
    recs.pop();
    let p = chunk_payload(0, 1, recs.len() as u8, &recs);
    assert!(p.len() <= MAX_LOG_PUSH_PAYLOAD);
    assert!(Packet::decode(&frame(14, &p)).is_ok());
}

#[test]
fn log_ack_roundtrip_layout_and_errors() {
    for stream in [LogStream::Records, LogStream::Alerts] {
        for gap_hint in [false, true] {
            for acked_through_seq in [0, 1, u32::MAX] {
                roundtrip(&Packet::LogAck(LogAck {
                    stream,
                    acked_through_seq,
                    gap_hint,
                }));
            }
        }
    }
    let mut buf = [0u8; 32];
    let n = Packet::LogAck(LogAck {
        stream: LogStream::Alerts,
        acked_through_seq: 0x0102_0304,
        gap_hint: true,
    })
    .encode(&mut buf)
    .unwrap();
    assert_eq!(&buf[..n], &[MAGIC, VERSION, 16, 6, 0, 1, 4, 3, 2, 1, 1]);

    let mut bad = buf;
    bad[HEADER_LEN] = 2;
    assert_eq!(Packet::decode(&bad[..n]), Err(ProtoError::InvalidTag(2)));
    let mut bad = buf;
    bad[n - 1] = 2;
    assert_eq!(Packet::decode(&bad[..n]), Err(ProtoError::InvalidTag(2)));
    assert_eq!(
        Packet::decode(&frame(16, &buf[HEADER_LEN..n - 1])),
        Err(ProtoError::BufferTooShort)
    );
    let mut long = buf[HEADER_LEN..n].to_vec();
    long.push(0);
    assert_eq!(
        Packet::decode(&frame(16, &long)),
        Err(ProtoError::TrailingBytes)
    );
    assert_eq!(LogStream::from_u8(1), Ok(LogStream::Alerts));
    assert_eq!(LogStream::Records.to_u8(), 0);

    // IdlePush, IdleAck and extended TripPush require payloads. Tags 20 and 21 negotiate support.
    for tag in [17, 18, 19] {
        assert_eq!(
            Packet::decode(&frame(tag, &[])),
            Err(ProtoError::BufferTooShort)
        );
    }
    assert_eq!(
        Packet::decode(&frame(22, &[])),
        Err(ProtoError::InvalidTag(22))
    );
}

#[test]
fn alert_push_v2_layout_and_legacy_batch_packets() {
    let pkt = Packet::AlertPush {
        alert_seq: 0x0102_0304,
        boot_id: 0x0506,
        age_s: 0x0708_090A,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    };
    roundtrip(&pkt);
    let mut buf = [0u8; 128];
    let n = pkt.encode(&mut buf).unwrap();
    assert_eq!(buf[2], 7);
    assert_eq!(
        &buf[HEADER_LEN..HEADER_LEN + 11],
        &[4, 3, 2, 1, 6, 5, 0x0A, 9, 8, 7, 2]
    );
    // A v1 frame (no boot_id/age_s) is rejected by version.
    let mut v1 = buf;
    v1[1] = 1;
    assert_eq!(
        Packet::decode(&v1[..n]),
        Err(ProtoError::UnsupportedVersion(1))
    );

    // TelemetryPush and BatchAck stay decodable.
    let mut batch = TelemetryBatch::new(77);
    batch.push(sample_snapshot());
    batch.push(TelemetrySnapshot::default());
    roundtrip(&Packet::TelemetryPush(batch));
    roundtrip(&Packet::TelemetryPush(TelemetryBatch::new(0)));
    roundtrip(&Packet::BatchAck { batch_seq: 77 });
}

// ---------------------------------------------------------------------------------------
// Version 3: reserved numbers, exact numbering, snapshot size, version gate.
// ---------------------------------------------------------------------------------------

/// Byte offset of the command tag inside an encoded `AuthenticatedCommand`.
const CMD_TAG_OFFSET: usize = 8 + 16 + 8;

fn encoded_command(command: Command) -> ([u8; 256], usize) {
    let sk = SigningKey::from_bytes(&[0x21; 32]);
    let cmd = sign_command(
        SignedCommandPayload {
            device_id: [1; 8],
            challenge_nonce: [2; 16],
            monotonic_counter: 3,
            command,
        },
        &sk,
    );
    let mut buf = [0u8; 256];
    let n = cmd.encode_wire(&mut buf).unwrap();
    (buf, n)
}

#[test]
fn v3_reserved_command_tags_fail_to_decode() {
    let (buf, n) = encoded_command(Command::Stop);
    for reserved in [8u8, 10] {
        let mut b = buf;
        b[CMD_TAG_OFFSET] = reserved;
        assert_eq!(
            AuthenticatedCommand::decode_wire(&b[..n]),
            Err(ProtoError::InvalidTag(reserved))
        );
    }
}

#[test]
fn v3_reserved_fault_refusal_and_alert_numbers_fail_to_decode() {
    for reserved in [3u8, 6, 12, 13, 15, 19] {
        assert_eq!(
            FaultCode::from_u8(reserved),
            Err(ProtoError::InvalidTag(reserved))
        );
    }
    assert_eq!(RefusalReason::from_u8(11), Err(ProtoError::InvalidTag(11)));

    // Alert tag 4 (WatchdogReset) is reserved: decode through a full AlertPush frame.
    let pkt = Packet::AlertPush {
        alert_seq: 1,
        boot_id: 0,
        age_s: 0,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    };
    let mut buf = [0u8; 128];
    let n = pkt.encode(&mut buf).unwrap();
    // Alert tag sits after seq u32 + boot_id u16 + age_s u32.
    let alert_idx = HEADER_LEN + 4 + 2 + 4;
    assert_eq!(buf[alert_idx], 2);
    buf[alert_idx] = 4;
    assert_eq!(Packet::decode(&buf[..n]), Err(ProtoError::InvalidTag(4)));

    // Fault and refusal reserved numbers also fail inside real packets.
    let mut buf = [0u8; 128];
    let n = Packet::CommandResult {
        req_id: 1,
        outcome: CommandOutcome::FaultAborted(FaultCode::CanBusFault),
        snapshot: TelemetrySnapshot::default(),
    }
    .encode(&mut buf)
    .unwrap();
    // outcome kind at HEADER_LEN + 4, fault number right after.
    assert_eq!(buf[HEADER_LEN + 5], 5);
    for reserved in [3u8, 6, 12, 13, 15, 19] {
        let mut b = buf;
        b[HEADER_LEN + 5] = reserved;
        assert_eq!(
            Packet::decode(&b[..n]),
            Err(ProtoError::InvalidTag(reserved))
        );
    }
    let mut buf = [0u8; 128];
    let n = Packet::CommandResult {
        req_id: 1,
        outcome: CommandOutcome::Refused(RefusalReason::NotParked),
        snapshot: TelemetrySnapshot::default(),
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(buf[HEADER_LEN + 5], 13);
    buf[HEADER_LEN + 5] = 11;
    assert_eq!(Packet::decode(&buf[..n]), Err(ProtoError::InvalidTag(11)));
}

#[test]
fn an_unknown_alert_number_from_a_car_is_read_as_unread() {
    const CAR_ID: [u8; 8] = [7; 8];
    let pkt = Packet::AlertPush {
        alert_seq: 9,
        boot_id: 3,
        age_s: 5,
        alert: AlertEvent::RemoteStartExpired,
        snapshot: TelemetrySnapshot::default(),
    };
    let mut plain = [0u8; 128];
    let n = pkt.encode(&mut plain).unwrap();
    let relay_pub = x25519_public_from_secret(&[0x33; 32]);
    let (init, state) = initiator_start([0x11; 32], [0x22; 32], relay_pub).unwrap();
    let (resp, _, mut relay) = responder_accept([0x33; 32], [0x44; 32], &init, 5_000).unwrap();
    let mut car = initiator_finish(state, &resp, 5_000).unwrap();
    // Reserved (4 and 6), and newer than this version.
    for number in [4u8, 6, 9, 255] {
        plain[HEADER_LEN + 4 + 2 + 4] = number;
        let mut datagram = [0u8; 256];
        datagram[0] = UDP_FRAME_TRANSPORT;
        datagram[1..9].copy_from_slice(&CAR_ID);
        let len = car
            .encrypt(&CAR_ID, &plain[..n], &mut datagram[9..])
            .unwrap();
        let mut scratch = [0u8; 256];
        assert_eq!(
            decode_udp_transport(&CAR_ID, &mut relay, &datagram[..9 + len], &mut scratch),
            Ok(Packet::UnreadAlert {
                alert_seq: 9,
                boot_id: 3,
                age_s: 5,
                number,
            })
        );
    }
}

#[test]
fn v3_packet_tag_13_is_reserved() {
    assert_eq!(
        Packet::decode(&frame(13, &[])),
        Err(ProtoError::InvalidTag(13))
    );
    assert_eq!(
        Packet::decode(&frame(13, &[0, 0, 0, 0])),
        Err(ProtoError::InvalidTag(13))
    );
}

#[test]
fn v3_every_variant_keeps_its_exact_number() {
    // Commands: tag byte on the wire, expected numbers written out literally.
    let sk = SigningKey::from_bytes(&[0x33; 32]);
    let manifest = OtaManifest::sign(OtaBoard::LilyGo, 5, 1024, [0x01; 32], &sk);
    let commands = [
        (0u8, Command::Start { run_s: 900 }),
        (1, Command::Stop),
        (2, Command::Lock),
        (3, Command::Unlock),
        (4, Command::RequestStatus),
        (5, Command::OtaBegin(manifest)),
        (6, Command::OtaAbort),
        (7, Command::PanicPress),
        (9, Command::TrunkRelease),
        (11, Command::EnableBleOta),
        (12, Command::ExtendRun { add_s: 60 }),
    ];
    for (tag, command) in commands {
        let (buf, n) = encoded_command(command);
        assert_eq!(buf[CMD_TAG_OFFSET], tag);
        let decoded = AuthenticatedCommand::decode_wire(&buf[..n]).unwrap();
        assert_eq!(decoded.payload.command, command);
    }

    // Fault codes.
    let faults = [
        (0u8, FaultCode::UnauthorizedBrakeAbort),
        (1, FaultCode::MidRunStall),
        (2, FaultCode::CrankFailedNoRpm),
        (4, FaultCode::ExpanderBusFault),
        (5, FaultCode::CanBusFault),
        (7, FaultCode::OtaVerifyFailed),
        (8, FaultCode::OtaRolledBack),
        (9, FaultCode::LowFuelCutoff),
        (10, FaultCode::StartStuck),
        (11, FaultCode::StartSenseFault),
        (14, FaultCode::FailSafeSelfTestFailed),
        (16, FaultCode::EngineStillRunning),
        (17, FaultCode::BrakeSenseFault),
        (18, FaultCode::StartAbandonedCarAwake),
    ];
    for (num, code) in faults {
        assert_eq!(code.to_u8(), num);
        assert_eq!(FaultCode::from_u8(num), Ok(code));
        roundtrip(&Packet::CommandResult {
            req_id: 1,
            outcome: CommandOutcome::FaultAborted(code),
            snapshot: TelemetrySnapshot::default(),
        });
    }

    // Refusal reasons.
    let refusals = [
        (0u8, RefusalReason::BrakePressed),
        (1, RefusalReason::AlreadyDriving),
        (2, RefusalReason::AlreadyRemoteRunning),
        (3, RefusalReason::LowBatteryLockout),
        (4, RefusalReason::CooldownActive),
        (5, RefusalReason::ReplayOrStaleCounter),
        (6, RefusalReason::ExpiredOrUnknownNonce),
        (7, RefusalReason::InvalidSignature),
        (8, RefusalReason::OtaUnsafeState),
        (9, RefusalReason::OtaDowngradeRejected),
        (10, RefusalReason::LowFuelLockout),
        (12, RefusalReason::RunLimitReached),
        (13, RefusalReason::NotParked),
        (14, RefusalReason::InvalidArgument),
        (15, RefusalReason::NotRunning),
        (16, RefusalReason::CarAwake),
        (17, RefusalReason::FaultLatched),
        (18, RefusalReason::FuelUnknown),
        (19, RefusalReason::Busy),
    ];
    for (num, reason) in refusals {
        assert_eq!(reason.to_u8(), num);
        assert_eq!(RefusalReason::from_u8(num), Ok(reason));
        roundtrip(&Packet::CommandResult {
            req_id: 1,
            outcome: CommandOutcome::Refused(reason),
            snapshot: TelemetrySnapshot::default(),
        });
    }

    // Alerts: tag byte after seq u32 + boot_id u16 + age_s u32.
    let fix = Some(sample_fix());
    let alerts = [
        (0u8, AlertEvent::Fault(FaultCode::MidRunStall)),
        (1, AlertEvent::LowBatteryWarning { vbat_mv: 11_000 }),
        (2, AlertEvent::RemoteStartExpired),
        (
            3,
            AlertEvent::OtaCompleted {
                firmware_version: 7,
            },
        ),
        (5, AlertEvent::WarmupReady { coolant_c: 65 }),
        (
            7,
            AlertEvent::Parked {
                source: ParkSource::GearPark,
                last_fix: fix,
                fuel_pct_x2: 100,
                odometer_km: 1234,
            },
        ),
        (
            8,
            AlertEvent::RefuelDetected {
                pct_before_x2: 20,
                pct_after_x2: 180,
                location: None,
            },
        ),
    ];
    for (tag, alert) in alerts {
        let pkt = Packet::AlertPush {
            alert_seq: 1,
            boot_id: 0,
            age_s: 0,
            alert,
            snapshot: TelemetrySnapshot::default(),
        };
        roundtrip(&pkt);
        let mut buf = [0u8; 128];
        pkt.encode(&mut buf).unwrap();
        assert_eq!(buf[HEADER_LEN + 4 + 2 + 4], tag);
    }
}

#[test]
fn v3_snapshot_roundtrips_and_is_one_byte_shorter() {
    // The snapshot in a CommandResult: version 2 encoded it as 38 bytes (the largest
    // snapshot, with RemoteRunning and a ParkedFix, was 38 and is now 37).
    let snap = sample_snapshot();
    let pkt = Packet::CommandResult {
        req_id: 7,
        outcome: CommandOutcome::Confirmed,
        snapshot: snap,
    };
    roundtrip(&pkt);
    let mut buf = [0u8; 128];
    let n = pkt.encode(&mut buf).unwrap();
    // sample_snapshot: RemoteRunning (3) + ParkedFix (15) variants; v2 total frame length was
    // 5 header + 4 req_id + 1 outcome + 38 snapshot = 48, v3 is 47.
    assert_eq!(n, 47);
    assert_eq!(n, 48 - 1);

    // Largest-snapshot constants moved with it.
    assert_eq!(MAX_LOG_RECORD_BYTES, 48);
    assert_eq!(MAX_STORED_ALERT_BYTES, 67);
}

#[test]
fn v3_rejects_version_2_header() {
    let mut buf = [0u8; 64];
    let n = Packet::Keepalive {
        vbat_mv: 12_000,
        state: 1,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(buf[1], 3);
    buf[1] = 2;
    assert_eq!(
        Packet::decode(&buf[..n]),
        Err(ProtoError::UnsupportedVersion(2))
    );
}

#[test]
fn trip_distance_quality_tags() {
    use rstart_proto::DistanceQuality::*;
    let mut trip = sample_trip();
    let mut old = [0; 256];
    let n = Packet::TripPush(trip).encode(&mut old).unwrap();
    assert_eq!(old[2], 11);
    assert_eq!(Packet::decode(&old[..n]), Ok(Packet::TripPush(trip)));
    for (i, quality) in [Odometer, Estimated, Incomplete, Unavailable]
        .into_iter()
        .enumerate()
    {
        trip.distance_quality = quality;
        let mut buf = [0; 256];
        assert_eq!(Packet::TripPush(trip).encode(&mut buf), Ok(n + 1));
        assert_eq!(buf[2], 19);
        assert_eq!(buf[HEADER_LEN..n], old[HEADER_LEN..n]);
        assert_eq!(buf[n], i as u8 + 1);
        assert_eq!(Packet::decode(&buf[..=n]), Ok(Packet::TripPush(trip)));
        buf[n] = 5;
        assert_eq!(Packet::decode(&buf[..=n]), Err(ProtoError::InvalidTag(5)));
    }
}

// ---------------------------------------------------------------------------------------
// The exact bytes of what the car reports. A round trip does not notice a change that is made
// to both the writer and the reader.
// ---------------------------------------------------------------------------------------

/// `packet` is written as `payload` under `tag`, and read back from it.
fn assert_bytes(packet: Packet, tag: u8, payload: &[&[u8]]) {
    let expected = frame(tag, &payload.concat());
    let mut buf = [0; 256];
    let n = packet.encode(&mut buf).unwrap();
    assert_eq!(buf[..n], expected);
    assert_eq!(Packet::decode(&expected), Ok(packet));
}

#[test]
fn a_snapshot_keeps_its_bytes() {
    let mut batch = TelemetryBatch::new(0x0102_0304);
    batch.push(TelemetrySnapshot {
        vbat_mv: 0x0506,
        fuel_pct_x2: 0x07,
        fuel_age_min: 0x0809,
        doors_ajar_mask: 0x0A,
        lock_state: LockState::Locked,
        vehicle_state: VehicleState::RemoteRunning {
            remaining_s: 0x0B0C,
        },
        location: LocationReport::ParkedFix {
            lat_e7: 0x0D0E_0F10,
            lon_e7: -2,
            acc_m: 0x1112,
            age_min: 0x1314_1516,
        },
        flags: 0x17,
        range_km: 0x1819,
        odometer_km: 0x1A1B_1C1D,
        coolant_c: -3,
        cabin_c_x10: 0x1E1F,
        flags2: 0x20,
    });
    let payload: [&[u8]; 15] = [
        &[4, 3, 2, 1],
        &[1], // one snapshot
        &[0x06, 0x05],
        &[0x07],
        &[0x09, 0x08],
        &[0x0A],
        &[1],             // locked
        &[2, 0x0C, 0x0B], // running remotely
        &[
            1, 0x10, 0x0F, 0x0E, 0x0D, 0xFE, 0xFF, 0xFF, 0xFF, 0x12, 0x11, 0x16, 0x15, 0x14, 0x13,
        ],
        &[0x17],
        &[0x19, 0x18],
        &[0x1D, 0x1C, 0x1B, 0x1A],
        &[0xFD, 0xFF],
        &[0x1F, 0x1E],
        &[0x20],
    ];
    assert_bytes(Packet::TelemetryPush(batch), 5, &payload);
}

const FIX: GpsFix = GpsFix {
    lat_e7: 0x2122_2324,
    lon_e7: -2,
    accuracy_m: 0x2526,
    age_s: 0x2728,
};
/// A fix that is there, and [`FIX`].
const FIX_BYTES: [u8; 13] = [
    1, 0x24, 0x23, 0x22, 0x21, 0xFE, 0xFF, 0xFF, 0xFF, 0x26, 0x25, 0x28, 0x27,
];

#[test]
fn a_remote_run_keeps_its_bytes() {
    let run = IdleRecord {
        session_id: 0x0102_0304_0506_0708,
        start_unix: 0x090A_0B0C,
        duration_ms: 0x000E_0F10,
        fuel_used_ml: Some(0x0000_1314),
        coverage_pct: 0x55,
        fuel_start_pct_x2: Some(0x16),
        start_fix: Some(FIX),
        outcome: IdleOutcome::Expired,
    };
    let start: [&[u8]; 3] = [
        &[8, 7, 6, 5, 4, 3, 2, 1],
        &[0x0C, 0x0B, 0x0A, 9],
        &[0x10, 0x0F, 0x0E, 0],
    ];
    let known: [&[u8]; 5] = [&[1, 0x14, 0x13, 0, 0], &[0x55], &[0x16], &FIX_BYTES, &[3]];
    assert_bytes(
        Packet::IdlePush(run),
        17,
        &[start.as_slice(), &known].concat(),
    );

    let run = IdleRecord {
        fuel_used_ml: None,
        fuel_start_pct_x2: None,
        start_fix: None,
        ..run
    };
    let unknown: [&[u8]; 5] = [&[0], &[0x55], &[255], &[0], &[3]];
    assert_bytes(
        Packet::IdlePush(run),
        17,
        &[start.as_slice(), &unknown].concat(),
    );
}

#[test]
fn a_trip_keeps_its_bytes() {
    let trip = TripRecord {
        trip_id: 0x0102_0304,
        start_unix: 0x0506_0708,
        end_unix: 0x090A_0B0C,
        duration_s: 0x0D0E_0F10,
        start_fix: None,
        end_fix: Some(FIX),
        odo_start_km: 0x1112_1314,
        odo_end_km: 0x1516_1718,
        distance_m: 0x191A_1B1C,
        distance_quality: DistanceQuality::Estimated,
        fuel_used_ml: 0x1D1E_1F20,
        fuel_method: FuelMethod::Estimate,
        fuel_start_pct_x2: 0x29,
        fuel_end_pct_x2: 0x2A,
        max_speed_kmh: 0x2B,
    };
    let mut payload: Vec<&[u8]> = vec![
        &[4, 3, 2, 1],
        &[8, 7, 6, 5],
        &[0x0C, 0x0B, 0x0A, 9],
        &[0x10, 0x0F, 0x0E, 0x0D],
        &[0], // no fix at the start
        &FIX_BYTES,
        &[0x14, 0x13, 0x12, 0x11],
        &[0x18, 0x17, 0x16, 0x15],
        &[0x1C, 0x1B, 0x1A, 0x19],
        &[0x20, 0x1F, 0x1E, 0x1D],
        &[3],
        &[0x29],
        &[0x2A],
        &[0x2B],
    ];
    // Without a distance quality the packet is the older one, which has no byte for it.
    let legacy = TripRecord {
        distance_quality: DistanceQuality::Legacy,
        ..trip
    };
    assert_bytes(Packet::TripPush(legacy), 11, &payload);
    payload.push(&[2]);
    assert_bytes(Packet::TripPush(trip), 19, &payload);
}
