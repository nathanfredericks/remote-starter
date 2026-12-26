//! `rstart-proto`: `no_std`, zero-allocation wire protocol, Ed25519 command/OTA auth,
//! telemetry types, BLE ATT fragmentation, and Noise-IK transport session for Remote Starter.

#![no_std]
#![forbid(unsafe_code)]

/// Authenticated command types and Ed25519 signing/verification.
pub mod auth;
/// BLE GATT UUID constants and zero-allocation ATT fragmenter/reassembler.
pub mod ble;
/// Protocol error, refusal, fault, command outcome, and alert event types.
pub mod errors;
/// Offline log record, stored alert, log chunk and log acknowledgement types.
pub mod log;
/// Noise-IK-inspired X25519 + BLAKE2s + XChaCha20Poly1305 transport session.
pub mod noise;
/// Over-the-air (OTA) update manifest and chunk transfer types.
pub mod ota;
/// Vehicle telemetry snapshot, batching, state, location, and validity flag types.
pub mod telemetry;
/// GNSS fix reference, park source, fuel method and trip record types.
pub mod trip;
/// Deterministic little-endian binary wire framing and UDP datagram helpers.
pub mod wire;

pub use auth::{
    sign_command, verify_command, AuthenticatedCommand, Command, SignedCommandPayload,
    CMD_DOMAIN_SEPARATOR,
};
pub use ble::{
    BleFragmenter, BleReassembler, BIT_END, BIT_START, BLE_FRAG_HEADER_LEN, BLE_OTA_RX_CHAR_UUID,
    BLE_OTA_SERVICE_UUID, BLE_OTA_TX_CHAR_UUID, DEFAULT_BLE_ATT_PAYLOAD, MAX_BLE_ATT_PAYLOAD,
    SEQ_MASK,
};
pub use errors::{AlertEvent, CommandOutcome, FaultCode, ProtoError, RefusalReason};
pub use log::{
    LogAck, LogBody, LogChunk, LogChunkIter, LogEvent, LogRecord, LogStream, StoredAlert,
    LOG_CHUNK_HEADER_BYTES, MAX_LOG_CHUNK_BYTES, MAX_LOG_PUSH_PAYLOAD, MAX_LOG_RECORD_BYTES,
    MAX_STORED_ALERT_BYTES,
};
pub use noise::{
    initiator_finish, initiator_finish_paced, initiator_start, initiator_start_paced,
    responder_accept, responder_accept_paced, responder_open, x25519_public_from_secret,
    HandshakeInit, HandshakeResp, InitiatorState, NoiseSession, ProvenInit, ReplayWindow,
    REKEY_INTERVAL_MS, REKEY_MSG_LIMIT, TRANSPORT_OVERHEAD,
};
pub use ota::{
    OtaChunkReq, OtaChunkResp, OtaManifest, CAR_BUILD_MARKER, OTA_CHUNK_MAX_LEN,
    OTA_DOMAIN_SEPARATOR, OTA_SIGNING_PREIMAGE_LEN,
};
pub use telemetry::{
    DoorMask, LocationReport, LockState, TelemetryBatch, TelemetrySnapshot, ValidityFlags,
    ValidityFlags2, VehicleState, MAX_TELEMETRY_BATCH, UNKNOWN_CABIN_C_X10, UNKNOWN_COOLANT_C,
    UNKNOWN_FUEL_PCT_X2, UNKNOWN_ODOMETER_KM, UNKNOWN_RANGE_KM,
};
pub use trip::{
    DistanceQuality, FuelMethod, GpsFix, IdleOutcome, IdleRecord, ParkSource, TripRecord,
    UNKNOWN_FUEL_X2,
};
pub use wire::{
    decode_udp_transport, encode_udp_handshake_init, encode_udp_handshake_resp,
    encode_udp_transport, Packet, HEADER_LEN, MAGIC, UDP_FRAME_HANDSHAKE_INIT,
    UDP_FRAME_HANDSHAKE_RESP, UDP_FRAME_TRANSPORT, VERSION,
};
