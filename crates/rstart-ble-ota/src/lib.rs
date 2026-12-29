//! BLE OTA client and macOS CoreBluetooth transport for Remote Starter BLE OTA.
//!
//! # Noise-over-GATT Protocol Overview
//!
//! Firmware updates run over a custom BLE GATT service ([`rstart_proto::BLE_OTA_SERVICE_UUID`])
//! with two characteristics:
//!
//! - **TX** ([`rstart_proto::BLE_OTA_TX_CHAR_UUID`]): central-to-peripheral writes carrying
//!   fragmented protocol frames.
//! - **RX** ([`rstart_proto::BLE_OTA_RX_CHAR_UUID`]): peripheral-to-central notifications carrying
//!   fragmented protocol frames.
//!
//! Because individual BLE ATT payloads are smaller than encrypted protocol packets, every frame
//! (both handshake messages and post-handshake ciphertext) is split with [`BleFragmenter`] using
//! the configured ATT payload MTU (clamped to `5..=MAX_BLE_ATT_PAYLOAD`) and reassembled on the
//! receiving side with [`BleReassembler`].
//!
//! ## Session Lifecycle
//!
//! 1. **Noise-IK Handshake**: The central sends a [`HandshakeInit`] frame using its static X25519
//!    key, an OS-random ephemeral X25519 key, and the device's static X25519 public key. The
//!    peripheral replies with [`HandshakeResp`], establishing a [`NoiseSession`] for AEAD
//!    encryption of all subsequent [`Packet`] frames.
//! 2. **Challenge-Response Authorization**: The central requests a fresh nonce via
//!    [`Packet::ChallengeReq`], signs an [`OtaManifest`] with the Ed25519 OTA signing key, wraps
//!    it in a [`SignedCommandPayload`] signed with the mobile/client Ed25519 key, and sends
//!    [`Packet::CommandExec`] (`Command::OtaBegin`).
//! 3. **Device-Pulled Chunk Transfer**: Once the device confirms `OtaBegin`, it pulls firmware
//!    slices via [`Packet::OtaChunkReq`] and the central responds with [`Packet::OtaChunkResp`].
//! 4. **Completion**: The transfer finishes when the device emits [`AlertEvent::OtaCompleted`]
//!    (acknowledged via [`Packet::AlertAck`]) or a confirming [`Packet::CommandResult`].

pub mod btle;

use std::fs::File;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use rstart_proto::{
    initiator_finish, initiator_start, AlertEvent, BleFragmenter, BleReassembler, Command,
    CommandOutcome, HandshakeInit, HandshakeResp, NoiseSession, OtaBoard, OtaChunkResp,
    OtaManifest, Packet, SignedCommandPayload, BLE_FRAG_HEADER_LEN, MAX_BLE_ATT_PAYLOAD,
    OTA_CHUNK_MAX_LEN, TRANSPORT_OVERHEAD,
};
use sha2::{Digest, Sha256};

/// Maximum plaintext/ciphertext wire frame size handled over BLE.
const MAX_BLE_FRAME: usize = 1024;

/// Minimum usable BLE ATT payload size: the smallest at which a full 1024-byte frame still
/// fits in the 64 fragments the protocol allows. The device clamps to the same floor.
pub const MIN_BLE_ATT_PAYLOAD: usize = 20;
const _: () = assert!(MAX_BLE_FRAME.div_ceil(MIN_BLE_ATT_PAYLOAD - BLE_FRAG_HEADER_LEN) <= 64);

/// How long to wait for the device's next fragment. The device answers nothing at all to a
/// wrong key, a failed handshake or a lost fragment, so without this the tool hangs.
const RECV_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Clamps a requested BLE ATT payload MTU to the valid protocol range (`20..=MAX_BLE_ATT_PAYLOAD`).
pub const fn clamp_att_mtu(att_mtu: usize) -> usize {
    if att_mtu < MIN_BLE_ATT_PAYLOAD {
        MIN_BLE_ATT_PAYLOAD
    } else if att_mtu > MAX_BLE_ATT_PAYLOAD {
        MAX_BLE_ATT_PAYLOAD
    } else {
        att_mtu
    }
}

/// Async BLE central GATT transport abstraction.
///
/// Implemented by [`btle::BtleplugTransport`] for real macOS CoreBluetooth and
/// by in-memory transports in `rstart-sim` for deterministic protocol testing.
#[allow(async_fn_in_trait)]
pub trait BleCentralTransport {
    /// Writes a single fragmented ATT payload to the peripheral's TX characteristic.
    async fn write_tx(&mut self, fragment: &[u8]) -> Result<(), String>;

    /// Receives the next fragmented ATT notification from the peripheral's RX characteristic.
    async fn recv_rx(&mut self) -> Result<Vec<u8>, String>;
}

/// The board that a firmware image is for, from the marker in it. An image without one is for the
/// LilyGo: every image for another board has its marker.
pub fn image_board(image: &[u8]) -> Result<OtaBoard, String> {
    let has = |text: &str| image.windows(text.len()).any(|w| w == text.as_bytes());
    let mut boards = OtaBoard::ALL.into_iter().filter(|b| has(b.marker()));
    match (boards.next(), boards.next()) {
        (Some(board), None) => Ok(board),
        (Some(_), Some(_)) => Err("the image names two boards".into()),
        (None, _) if has("RSTART-BOARD:") => Err("the image is for an unknown board".into()),
        (None, _) => Ok(OtaBoard::LilyGo),
    }
}

/// Builds and signs an [`OtaManifest`] for `image_bytes` using the Ed25519 OTA signing key. Only
/// the board that the image is for ([`image_board`]) accepts it.
///
/// # Panics
///
/// Panics if `image_bytes.len()` exceeds `u32::MAX`.
pub fn build_signed_manifest(
    version: u32,
    image_bytes: &[u8],
    ota_ed25519_priv: &[u8; 32],
) -> Result<OtaManifest, String> {
    let board = image_board(image_bytes)?;
    let image_size = u32::try_from(image_bytes.len()).expect("firmware image exceeds u32::MAX");
    let sha256: [u8; 32] = Sha256::digest(image_bytes).into();
    let signing_key = SigningKey::from_bytes(ota_ed25519_priv);
    Ok(OtaManifest::sign(
        board,
        version,
        image_size,
        sha256,
        &signing_key,
    ))
}

/// Decodes a hex string (with optional `0x` or `0X` prefix) into an exact-length byte array.
pub fn parse_hex_exact<const N: usize>(hex: &str) -> Result<[u8; N], String> {
    let trimmed = hex.trim();
    let s = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);

    if s.len() != N * 2 {
        return Err(format!(
            "expected {} hex chars ({} bytes), got {} chars",
            N * 2,
            N,
            s.len()
        ));
    }

    let bytes = s.as_bytes();
    let mut out = [0u8; N];
    for i in 0..N {
        let hi = decode_nibble(bytes[2 * i])?;
        let lo = decode_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

/// Encodes `bytes` as a lowercase hexadecimal string.
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes a single ASCII hexadecimal nibble.
fn decode_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        other => Err(format!("invalid hex character: {:?}", other as char)),
    }
}

/// Reads 32 cryptographically random bytes from `/dev/urandom` for Noise ephemeral keys.
fn read_os_random_32() -> Result<[u8; 32], String> {
    let mut f =
        File::open("/dev/urandom").map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
    let mut buf = [0u8; 32];
    f.read_exact(&mut buf)
        .map_err(|e| format!("failed to read /dev/urandom: {e}"))?;
    Ok(buf)
}

/// Returns the current UNIX timestamp in milliseconds for Noise session creation.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Fragments a raw wire frame into ATT-sized writes and transmits them over GATT TX.
///
/// Uses a stack-allocated [`MAX_BLE_ATT_PAYLOAD`] scratch buffer so any clamped `att_mtu`
/// up to the protocol maximum is supported without heap allocation.
async fn send_raw_frame<T: BleCentralTransport>(
    transport: &mut T,
    frame: &[u8],
    frame_id: &mut u8,
    att_mtu: usize,
) -> Result<(), String> {
    let effective_mtu = clamp_att_mtu(att_mtu);
    let id = *frame_id;
    *frame_id = frame_id.wrapping_add(1);
    let mut fragger = BleFragmenter::new(frame, id, effective_mtu)
        .map_err(|e| format!("BLE fragmenter error: {e:?}"))?;
    let mut frag_buf = [0u8; MAX_BLE_ATT_PAYLOAD];
    while let Some(n) = fragger.next_fragment(&mut frag_buf[..effective_mtu]) {
        transport.write_tx(&frag_buf[..n]).await?;
    }
    Ok(())
}

/// Receives GATT RX notifications until a complete fragmented wire frame is reassembled.
async fn recv_raw_frame<T: BleCentralTransport>(
    transport: &mut T,
    reassembler: &mut BleReassembler<MAX_BLE_FRAME>,
) -> Result<Vec<u8>, String> {
    loop {
        let frag = tokio::time::timeout(RECV_TIMEOUT, transport.recv_rx())
            .await
            .map_err(|_| {
                format!(
                    "no reply from the device for {} s (wrong key, lost fragment, or out of range)",
                    RECV_TIMEOUT.as_secs()
                )
            })??;
        if let Some(frame) = reassembler
            .push(&frag)
            .map_err(|e| format!("BLE reassembly error: {e:?}"))?
        {
            return Ok(frame.to_vec());
        }
    }
}

/// One update of a module: the module, the keys that open and sign it, and the image.
pub struct FirmwarePush<'a> {
    pub device_id: [u8; 8],
    /// The Mac's own X25519 key, which the module knows.
    pub client_x25519_priv: [u8; 32],
    /// The module's static X25519 key.
    pub device_x25519_pub: [u8; 32],
    /// Signs the command, as the phone does.
    pub ios_ed25519_priv: [u8; 32],
    /// Signs the manifest of the image.
    pub ota_ed25519_priv: [u8; 32],
    /// Counter of the command: above the last one the module accepted.
    pub monotonic_counter: u64,
    pub firmware_version: u32,
    pub image: &'a [u8],
    /// Largest ATT write per fragment, clamped by [`clamp_att_mtu`]. Usually
    /// [`rstart_proto::DEFAULT_BLE_ATT_PAYLOAD`].
    pub att_mtu: usize,
}

/// BLE OTA protocol client: an encrypted session with the module over a [`BleCentralTransport`].
pub struct BleOtaClient<'t, T> {
    transport: &'t mut T,
    session: NoiseSession,
    reassembler: BleReassembler<MAX_BLE_FRAME>,
    frame_id: u8,
    att_mtu: usize,
}

impl<'t, T: BleCentralTransport> BleOtaClient<'t, T> {
    /// Executes the full BLE Noise-IK handshake, challenge-response `OtaBegin`,
    /// and chunked firmware transfer until the device confirms completion.
    ///
    /// `progress_cb` is invoked as `(bytes_sent, total_bytes)` after each served chunk.
    pub async fn push_firmware(
        transport: &'t mut T,
        push: &FirmwarePush<'_>,
        progress_cb: impl FnMut(usize, usize),
    ) -> Result<(), String> {
        let mut client = Self::connect(transport, push).await?;
        client.begin(push).await?;
        client.serve_chunks(push, progress_cb).await
    }

    /// Noise-IK handshake over fragmented BLE GATT.
    async fn connect(transport: &'t mut T, push: &FirmwarePush<'_>) -> Result<Self, String> {
        let att_mtu = clamp_att_mtu(push.att_mtu);
        let mut frame_id: u8 = 0;
        let mut reassembler = BleReassembler::new();

        let ephemeral_priv = read_os_random_32()?;
        let (hs_init, init_state) = initiator_start(
            push.client_x25519_priv,
            ephemeral_priv,
            push.device_x25519_pub,
        )
        .map_err(|e| format!("Noise initiator_start failed: {e:?}"))?;
        let mut init_buf = [0u8; HandshakeInit::WIRE_LEN];
        hs_init
            .encode(&mut init_buf)
            .map_err(|e| format!("HandshakeInit encode failed: {e:?}"))?;
        send_raw_frame(transport, &init_buf, &mut frame_id, att_mtu).await?;

        let resp_bytes = recv_raw_frame(transport, &mut reassembler).await?;
        let hs_resp = HandshakeResp::decode(&resp_bytes)
            .map_err(|e| format!("HandshakeResp decode failed: {e:?}"))?;
        let session = initiator_finish(init_state, &hs_resp, now_ms())
            .map_err(|e| format!("Noise initiator_finish failed: {e:?}"))?;
        Ok(Self {
            transport,
            session,
            reassembler,
            frame_id,
            att_mtu,
        })
    }

    /// Sends the signed `OtaBegin` and waits until the device confirms it.
    async fn begin(&mut self, push: &FirmwarePush<'_>) -> Result<(), String> {
        let challenge_nonce = self.request_challenge().await?;
        let manifest =
            build_signed_manifest(push.firmware_version, push.image, &push.ota_ed25519_priv)?;
        let cmd = SignedCommandPayload {
            device_id: push.device_id,
            challenge_nonce,
            monotonic_counter: push.monotonic_counter,
            command: Command::OtaBegin(manifest),
        }
        .sign(&SigningKey::from_bytes(&push.ios_ed25519_priv));

        const OTA_BEGIN_REQ_ID: u32 = 2;
        self.send(&Packet::CommandExec {
            req_id: OTA_BEGIN_REQ_ID,
            cmd,
        })
        .await?;

        loop {
            match self.recv().await? {
                Packet::CommandResult {
                    req_id, outcome, ..
                } if req_id == OTA_BEGIN_REQ_ID => match outcome {
                    CommandOutcome::Confirmed => return Ok(()),
                    other => return Err(format!("OtaBegin rejected: {other:?}")),
                },
                Packet::Keepalive { .. } | Packet::TelemetryPush(_) => continue,
                other => {
                    return Err(format!(
                        "unexpected packet waiting for OtaBegin CommandResult: {other:?}"
                    ));
                }
            }
        }
    }

    /// Asks the device for the nonce that the next command must carry.
    async fn request_challenge(&mut self) -> Result<[u8; 16], String> {
        const CHALLENGE_REQ_ID: u32 = 1;
        self.send(&Packet::ChallengeReq {
            req_id: CHALLENGE_REQ_ID,
        })
        .await?;
        loop {
            match self.recv().await? {
                Packet::ChallengeResp { req_id, nonce } if req_id == CHALLENGE_REQ_ID => {
                    return Ok(nonce);
                }
                Packet::Keepalive { .. } | Packet::TelemetryPush(_) => continue,
                other => {
                    return Err(format!(
                        "unexpected packet waiting for ChallengeResp: {other:?}"
                    ));
                }
            }
        }
    }

    /// Serves the [`Packet::OtaChunkReq`]s of the device until it confirms completion.
    async fn serve_chunks(
        &mut self,
        push: &FirmwarePush<'_>,
        mut progress_cb: impl FnMut(usize, usize),
    ) -> Result<(), String> {
        let firmware_version = push.firmware_version;
        let total_bytes = push.image.len();
        let mut bytes_sent: usize = 0;

        loop {
            match self.recv().await? {
                Packet::OtaChunkReq(req) => {
                    if req.version != firmware_version {
                        return Err(format!(
                            "OtaChunkReq version mismatch: expected {}, got {}",
                            firmware_version, req.version
                        ));
                    }
                    let offset = req.offset as usize;
                    if offset > total_bytes {
                        return Err(format!(
                            "OtaChunkReq offset {} exceeds image size {}",
                            offset, total_bytes
                        ));
                    }
                    let req_len = usize::from(req.len).min(OTA_CHUNK_MAX_LEN);
                    let end = offset.saturating_add(req_len).min(total_bytes);
                    let slice = &push.image[offset..end];

                    let mut data = [0u8; OTA_CHUNK_MAX_LEN];
                    data[..slice.len()].copy_from_slice(slice);
                    let resp = OtaChunkResp {
                        version: req.version,
                        offset: req.offset,
                        len: slice.len() as u16,
                        data,
                    };
                    self.send(&Packet::OtaChunkResp(resp)).await?;

                    bytes_sent = bytes_sent.max(end);
                    progress_cb(bytes_sent, total_bytes);
                }
                Packet::AlertPush {
                    alert_seq, alert, ..
                } => {
                    // The module does not wait for it, and may already have restarted with the image.
                    let _ = self.send(&Packet::AlertAck { alert_seq }).await;
                    match alert {
                        AlertEvent::OtaCompleted {
                            firmware_version: v,
                        } if v == firmware_version => return Ok(()),
                        AlertEvent::OtaCompleted {
                            firmware_version: v,
                        } => {
                            return Err(format!(
                                "OtaCompleted version mismatch: expected {firmware_version}, got {v}"
                            ));
                        }
                        AlertEvent::Fault(code) => {
                            return Err(format!("device reported OTA fault: {code:?}"));
                        }
                        _ => continue,
                    }
                }
                Packet::CommandResult { outcome, .. } => match outcome {
                    CommandOutcome::Confirmed => return Ok(()),
                    other => return Err(format!("OTA aborted by device: {other:?}")),
                },
                Packet::Keepalive { .. } | Packet::TelemetryPush(_) => continue,
                other => {
                    return Err(format!("unexpected packet during OTA transfer: {other:?}"));
                }
            }
        }
    }

    /// Encodes, Noise-encrypts, fragments, and transmits a [`Packet`] over GATT TX.
    async fn send(&mut self, packet: &Packet) -> Result<(), String> {
        let mut plain = [0u8; MAX_BLE_FRAME - TRANSPORT_OVERHEAD];
        let pt_len = packet
            .encode(&mut plain)
            .map_err(|e| format!("packet encode error: {e:?}"))?;
        let mut ct = [0u8; MAX_BLE_FRAME];
        let ct_len = self
            .session
            .encrypt(&[], &plain[..pt_len], &mut ct)
            .map_err(|e| format!("Noise encrypt error: {e:?}"))?;
        send_raw_frame(
            self.transport,
            &ct[..ct_len],
            &mut self.frame_id,
            self.att_mtu,
        )
        .await
    }

    /// Reassembles, Noise-decrypts, and decodes the next [`Packet`] from GATT RX.
    async fn recv(&mut self) -> Result<Packet, String> {
        let frame = recv_raw_frame(self.transport, &mut self.reassembler).await?;
        let mut plain = [0u8; MAX_BLE_FRAME];
        let pt_len = self
            .session
            .decrypt(&[], &frame, &mut plain)
            .map_err(|e| format!("Noise decrypt error: {e:?}"))?;
        Packet::decode(&plain[..pt_len]).map_err(|e| format!("packet decode error: {e:?}"))
    }
}

#[cfg(test)]
mod tests {
    use rstart_proto::DEFAULT_BLE_ATT_PAYLOAD;

    use super::*;

    #[test]
    fn build_signed_manifest_verifies_with_matching_key() {
        let priv_bytes = [0x42u8; 32];
        let signing_key = SigningKey::from_bytes(&priv_bytes);
        let verifying_key = signing_key.verifying_key();
        let image = b"rstart-firmware-v2-payload";

        let manifest = build_signed_manifest(2, image, &priv_bytes).unwrap();
        assert_eq!(manifest.firmware_version, 2);
        assert_eq!(manifest.image_size, image.len() as u32);
        assert_eq!(manifest.sha256, <[u8; 32]>::from(Sha256::digest(image)));
        assert!(manifest.verify(OtaBoard::LilyGo, &verifying_key).is_ok());

        // Tampering with version invalidates the signature.
        let mut tampered = manifest;
        tampered.firmware_version = 3;
        assert!(tampered.verify(OtaBoard::LilyGo, &verifying_key).is_err());
    }

    /// An image with `text` somewhere in it.
    fn image_with(text: &str) -> Vec<u8> {
        [&[0xE9, 0xFF], text.as_bytes(), b"more text"].concat()
    }

    #[test]
    fn an_image_is_signed_for_the_board_that_it_names() {
        let (lilygo, waveshare) = (OtaBoard::LilyGo, OtaBoard::Waveshare);
        let priv_bytes = [0x42; 32];
        let key = SigningKey::from_bytes(&priv_bytes).verifying_key();
        for (text, board, other) in [
            (lilygo.marker(), lilygo, waveshare),
            (waveshare.marker(), waveshare, lilygo),
            ("no marker", lilygo, waveshare),
        ] {
            let manifest = build_signed_manifest(2, &image_with(text), &priv_bytes).unwrap();
            assert!(manifest.verify(board, &key).is_ok(), "{text}");
            assert!(manifest.verify(other, &key).is_err(), "{text}");
        }
    }

    #[test]
    fn an_image_for_two_boards_or_an_unknown_one_is_not_signed() {
        let both = OtaBoard::ALL.map(OtaBoard::marker).concat();
        for text in [both.as_str(), "RSTART-BOARD:other"] {
            assert!(build_signed_manifest(2, &image_with(text), &[0x42; 32]).is_err());
        }
    }

    #[test]
    fn hex_roundtrip_and_validation() {
        let raw = [0x01u8, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        let encoded = encode_hex(&raw);
        assert_eq!(encoded, "0123456789abcdef");

        let parsed: [u8; 8] = parse_hex_exact(&encoded).expect("valid hex");
        assert_eq!(parsed, raw);

        let with_prefix: [u8; 8] = parse_hex_exact("0x0123456789ABCDEF").expect("0x hex");
        assert_eq!(with_prefix, raw);

        assert!(parse_hex_exact::<8>("0123").is_err());
        assert!(parse_hex_exact::<8>("0123456789abcdeg").is_err());
    }

    #[test]
    fn att_mtu_clamps_to_protocol_bounds() {
        assert_eq!(clamp_att_mtu(0), MIN_BLE_ATT_PAYLOAD);
        assert_eq!(clamp_att_mtu(4), MIN_BLE_ATT_PAYLOAD);
        // Below 20 a full frame needs more than 64 fragments.
        assert_eq!(clamp_att_mtu(19), 20);
        assert_eq!(clamp_att_mtu(20), 20);
        assert_eq!(
            clamp_att_mtu(DEFAULT_BLE_ATT_PAYLOAD),
            DEFAULT_BLE_ATT_PAYLOAD
        );
        assert_eq!(clamp_att_mtu(MAX_BLE_ATT_PAYLOAD), MAX_BLE_ATT_PAYLOAD);
        assert_eq!(
            clamp_att_mtu(MAX_BLE_ATT_PAYLOAD + 100),
            MAX_BLE_ATT_PAYLOAD
        );
    }
}
