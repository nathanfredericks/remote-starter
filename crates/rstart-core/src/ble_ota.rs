//! Local BLE GATT OTA session over Noise-IK, [`BleFragmenter`]/[`BleReassembler`],
//! [`CommandAuthenticator`], and [`OtaManager`].

use core::future::poll_fn;
use core::task::Poll;

use rstart_proto::{
    responder_accept_paced, AlertEvent, AuthenticatedCommand, BleFragmenter, BleReassembler,
    Command, CommandOutcome, FaultCode, HandshakeInit, HandshakeResp, NoiseSession, OtaChunkReq,
    Packet, RefusalReason, TelemetrySnapshot, BLE_FRAG_HEADER_LEN, DEFAULT_BLE_ATT_PAYLOAD,
    MAX_BLE_ATT_PAYLOAD, SEQ_MASK, TRANSPORT_OVERHEAD,
};
use subtle::ConstantTimeEq;

use crate::hal::{BleLinkEvent, BleRadio, Csprng, HalError, OtaStorage};
use crate::ignition::IgnitionState;
use crate::net::CommandAuthenticator;
use crate::ota::{ChunkOutcome, OtaManager};

/// Maximum reassembled BLE frame size (accommodates 512 B OTA chunk + wire header + Noise tag).
pub const BLE_OTA_MAX_FRAME: usize = 1024;
/// Smallest fragment payload the session uses: a [`BLE_OTA_MAX_FRAME`] frame must fit in the
/// 64-fragment sequence limit, so 4 header bytes + `ceil(1024 / 64)` = 16 data bytes = 20.
/// That is exactly the payload of the BLE minimum ATT MTU of 23, so every legal link can
/// carry every frame; a reported MTU below 23 (not legal BLE) is treated as 23.
pub const BLE_OTA_MIN_ATT_PAYLOAD: usize =
    BLE_FRAG_HEADER_LEN + BLE_OTA_MAX_FRAME.div_ceil(SEQ_MASK as usize + 1);
const _: () = assert!(BLE_OTA_MIN_ATT_PAYLOAD == 20);
const _: () = assert!(
    BLE_OTA_MAX_FRAME.div_ceil(BLE_OTA_MIN_ATT_PAYLOAD - BLE_FRAG_HEADER_LEN)
        <= SEQ_MASK as usize + 1
);
/// Most fragments one [`BleOtaSession::poll`] takes. A 512-byte chunk is 4 fragments at the
/// default payload; a pass each would use up much of the 5-minute window.
const MAX_FRAGMENTS_PER_POLL: usize = 8;
/// ATT write/notify overhead: the usable payload is `att_mtu - 3`.
const ATT_HEADER_LEN: usize = 3;
/// A connected central has this long to complete the handshake, and as long again for its first
/// valid packet (ms). The radio serves one at a time, so a stranger would keep the owner's
/// computer out.
const HANDSHAKE_TIMEOUT_MS: u64 = 10_000;
/// After a valid packet the link ends when no other comes for this long (ms).
const LINK_IDLE_TIMEOUT_MS: u64 = 60_000;

/// Fragment payload for a negotiated ATT MTU: `att_mtu - 3`, clamped to
/// [`BLE_OTA_MIN_ATT_PAYLOAD`]`..=`[`MAX_BLE_ATT_PAYLOAD`].
pub const fn att_payload_for_mtu(att_mtu: u16) -> usize {
    let p = (att_mtu as usize).saturating_sub(ATT_HEADER_LEN);
    if p < BLE_OTA_MIN_ATT_PAYLOAD {
        BLE_OTA_MIN_ATT_PAYLOAD
    } else if p > MAX_BLE_ATT_PAYLOAD {
        MAX_BLE_ATT_PAYLOAD
    } else {
        p
    }
}

/// Lets other tasks run before a computation goes on: the safety tick, and the radio's task,
/// whose queue of received packets grows without a limit until it does.
async fn give_way() {
    let mut given = false;
    poll_fn(|cx| {
        if given {
            return Poll::Ready(());
        }
        given = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

/// High-level events emitted by [`BleOtaSession::poll`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BleOtaEvent {
    /// Noise-IK handshake completed and client static key was authenticated.
    HandshakeCompleted,
    /// Signed OTA manifest accepted and chunk streaming started.
    OtaStarted {
        /// Target firmware version.
        version: u32,
    },
    /// Active OTA transfer was aborted by the client.
    OtaAborted,
    /// Full OTA image verified and staged in the inactive flash slot.
    OtaStaged {
        /// Staged firmware version.
        version: u32,
    },
    /// OTA transfer failed with the given fault code.
    OtaFailed(FaultCode),
}

/// What the module knows of the car in this pass.
#[derive(Copy, Clone)]
pub struct CarFacts {
    /// Monotonic time (ms).
    pub now_ms: u64,
    /// State of the ignition supervisor.
    pub ignition_state: IgnitionState,
    /// [`crate::ignition::IgnitionSupervisor::update_allowed`].
    pub update_allowed: bool,
    /// Battery voltage (mV).
    pub vbat_mv: u16,
    /// Goes out with every answer.
    pub snapshot: TelemetrySnapshot,
}

/// How long the current link may last.
#[derive(Copy, Clone)]
struct LinkLimit {
    /// The link ends then, unless a valid packet comes first.
    until_ms: u64,
    /// A handshake has had its time. Another gets none: it may be a recording.
    handshake_done: bool,
}

/// Zero-allocation local BLE OTA session controller.
pub struct BleOtaSession {
    device_static_priv: [u8; 32],
    allowed_client_static_pub: [u8; 32],
    reassembler: BleReassembler<BLE_OTA_MAX_FRAME>,
    noise: Option<NoiseSession>,
    tx_frame_id: u8,
    max_att_payload: usize,
    alert_seq: u32,
    link_limit: Option<LinkLimit>,
}

impl BleOtaSession {
    /// Creates a new [`BleOtaSession`] pinned to the device's static X25519 private key
    /// and the sole authorized client's static X25519 public key.
    pub const fn new(device_static_priv: [u8; 32], allowed_client_static_pub: [u8; 32]) -> Self {
        Self {
            device_static_priv,
            allowed_client_static_pub,
            reassembler: BleReassembler::new(),
            noise: None,
            tx_frame_id: 0,
            max_att_payload: DEFAULT_BLE_ATT_PAYLOAD,
            alert_seq: 0,
            link_limit: None,
        }
    }

    /// Returns `true` if a Noise-IK session is currently established.
    pub const fn is_connected(&self) -> bool {
        self.noise.is_some()
    }

    /// Returns the fragment payload size in use: `att_mtu - 3` of the current link (clamped
    /// to [`BLE_OTA_MIN_ATT_PAYLOAD`]`..=`[`MAX_BLE_ATT_PAYLOAD`]), or
    /// [`DEFAULT_BLE_ATT_PAYLOAD`] (180) until the radio reports a connection.
    pub const fn max_att_payload(&self) -> usize {
        self.max_att_payload
    }

    /// Immediately clears Noise session and reassembly state.
    pub fn reset(&mut self) {
        self.noise = None;
        self.reassembler.reset();
    }

    /// Ends the current link: clears Noise and reassembly state, restores the default
    /// payload size, and aborts a transfer that is still receiving over Bluetooth. A
    /// half-written inactive slot is never finalized, so it is not trusted; the Mac restarts the
    /// push from offset 0 on a new link. A `Staged` image and a cellular download are kept.
    /// Returns `true` if a transfer was aborted.
    fn end_link(&mut self, ota: &mut OtaManager) -> bool {
        self.reset();
        self.max_att_payload = DEFAULT_BLE_ATT_PAYLOAD;
        self.link_limit = None;
        let receiving = ota.receiving_over_bluetooth();
        if receiving {
            ota.abort();
        }
        receiving
    }

    /// Ends the link (as on a disconnect), disables `BleRadio` and discards pending link events.
    /// Returns [`BleOtaEvent::OtaAborted`] if a transfer was receiving. A staged image stays
    /// staged. Writes no flash.
    pub async fn close<B: BleRadio>(
        &mut self,
        radio: &mut B,
        ota: &mut OtaManager,
    ) -> Result<Option<BleOtaEvent>, HalError> {
        let aborted = self.end_link(ota);
        if radio.is_enabled() {
            radio.disable().await?;
        }
        while radio.take_link_event().is_some() {}
        Ok(aborted.then_some(BleOtaEvent::OtaAborted))
    }

    /// Polls the BLE OTA transport while the update window is open. Ensures advertising is
    /// enabled and drains link events first: [`BleLinkEvent::Disconnected`] ends the link;
    /// [`BleLinkEvent::Connected`] starts one, or starts the current one afresh with a new MTU,
    /// and sizes fragments to the MTU. If that aborted a transfer it returns
    /// [`BleOtaEvent::OtaAborted`] without reading a fragment; otherwise it takes the waiting
    /// fragments, up to the end of one frame. Then it ends a link whose central has not shown who
    /// it is, or has been idle, for too long.
    #[allow(clippy::too_many_arguments)]
    pub async fn poll<B: BleRadio, R: Csprng, S: OtaStorage>(
        &mut self,
        car: &CarFacts,
        persisted_counter: &mut u64,
        radio: &mut B,
        rng: &mut R,
        auth: &mut CommandAuthenticator,
        ota: &mut OtaManager,
        storage: &mut S,
    ) -> Result<Option<BleOtaEvent>, HalError> {
        // A radio found off while the window is open lost any link it had: start clean.
        let mut aborted = false;
        if !radio.is_enabled() {
            aborted = self.end_link(ota);
            radio.enable_advertising().await?;
        }

        while let Some(ev) = radio.take_link_event() {
            // A link that announces a new MTU gets no more time by it.
            let limit = self.link_limit.unwrap_or(LinkLimit {
                until_ms: car.now_ms.saturating_add(HANDSHAKE_TIMEOUT_MS),
                handshake_done: false,
            });
            aborted |= self.end_link(ota);
            if let BleLinkEvent::Connected { att_mtu } = ev {
                self.max_att_payload = att_payload_for_mtu(att_mtu);
                self.link_limit = Some(limit);
            }
        }
        if aborted {
            return Ok(Some(BleOtaEvent::OtaAborted));
        }

        let mut rx_frame = [0u8; BLE_OTA_MAX_FRAME];
        let result = match self.next_frame(radio, &mut rx_frame).await {
            Ok(Some(len)) => {
                self.handle_frame(
                    &rx_frame[..len],
                    car,
                    persisted_counter,
                    radio,
                    rng,
                    auth,
                    ota,
                    storage,
                )
                .await
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        // Checked last: a handshake that waited for this pass still counts. Also after an
        // error, which a central can cause at will.
        if self.link_limit.is_some_and(|l| car.now_ms >= l.until_ms) {
            self.link_limit = None;
            radio.disconnect();
        }
        result
    }

    /// Takes the waiting fragments up to the end of one frame. Returns the frame's length.
    async fn next_frame<B: BleRadio>(
        &mut self,
        radio: &mut B,
        out: &mut [u8; BLE_OTA_MAX_FRAME],
    ) -> Result<Option<usize>, HalError> {
        let mut frag_buf = [0u8; MAX_BLE_ATT_PAYLOAD];
        let max_att = self
            .max_att_payload
            .clamp(BLE_OTA_MIN_ATT_PAYLOAD, MAX_BLE_ATT_PAYLOAD);
        for _ in 0..MAX_FRAGMENTS_PER_POLL {
            let Some(frag_len) = radio.recv_fragment(&mut frag_buf[..max_att]).await? else {
                break;
            };
            if let Ok(Some(frame)) = self.reassembler.push(&frag_buf[..frag_len]) {
                out[..frame.len()].copy_from_slice(frame);
                return Ok(Some(frame.len()));
            }
        }
        Ok(None)
    }

    /// The handshake is complete. That does not show who the central is: anyone can send a
    /// recorded one.
    fn note_handshake(&mut self, now_ms: u64) {
        if self.link_limit.is_none_or(|l| !l.handshake_done) {
            self.limit_link(now_ms, HANDSHAKE_TIMEOUT_MS);
        }
    }

    /// The central has just shown who it is.
    fn note_valid_packet(&mut self, now_ms: u64) {
        self.limit_link(now_ms, LINK_IDLE_TIMEOUT_MS);
    }

    fn limit_link(&mut self, now_ms: u64, time_ms: u64) {
        self.link_limit = Some(LinkLimit {
            until_ms: now_ms.saturating_add(time_ms),
            handshake_done: true,
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_frame<B: BleRadio, R: Csprng, S: OtaStorage>(
        &mut self,
        frame: &[u8],
        car: &CarFacts,
        persisted_counter: &mut u64,
        radio: &mut B,
        rng: &mut R,
        auth: &mut CommandAuthenticator,
        ota: &mut OtaManager,
        storage: &mut S,
    ) -> Result<Option<BleOtaEvent>, HalError> {
        if self.noise.is_none() {
            let Ok(init) = HandshakeInit::decode(frame) else {
                return Ok(None);
            };
            let mut re_priv = [0u8; 32];
            rng.fill_bytes(&mut re_priv);
            let accepted = responder_accept_paced(
                self.device_static_priv,
                re_priv,
                &init,
                car.now_ms,
                give_way,
            );
            let Ok((resp, client_static_pub, session)) = accepted.await else {
                return Ok(None);
            };

            // Strictly authenticate the client's static X25519 public key in constant time.
            let key_ok = bool::from(client_static_pub.ct_eq(&self.allowed_client_static_pub));
            if !key_ok {
                return Ok(None);
            }

            let mut resp_buf = [0u8; HandshakeResp::WIRE_LEN];
            if resp.encode(&mut resp_buf).is_err() {
                return Ok(None);
            }
            self.noise = Some(session);
            self.note_handshake(car.now_ms);
            self.send_raw_frame(radio, &resp_buf).await?;
            return Ok(Some(BleOtaEvent::HandshakeCompleted));
        }

        let mut pt_buf = [0u8; BLE_OTA_MAX_FRAME];
        let pt_len = {
            let Some(ref mut session) = self.noise else {
                return Ok(None);
            };
            match session.decrypt(&[], frame, &mut pt_buf) {
                Ok(n) => n,
                Err(_) => return Ok(None),
            }
        };
        self.note_valid_packet(car.now_ms);

        let Ok(pkt) = Packet::decode(&pt_buf[..pt_len]) else {
            return Ok(None);
        };

        match pkt {
            Packet::ChallengeReq { req_id } => {
                let nonce = auth.issue_challenge(car.now_ms, rng);
                let resp = Packet::ChallengeResp { req_id, nonce };
                self.send_encrypted_packet(radio, &resp).await?;
                Ok(None)
            }
            Packet::CommandExec { req_id, cmd } => {
                let ran = run_command(&cmd, car, persisted_counter, auth, ota, storage).await;
                let resp = Packet::CommandResult {
                    req_id,
                    outcome: match ran {
                        Ok(_) => CommandOutcome::Confirmed,
                        Err(reason) => CommandOutcome::Refused(reason),
                    },
                    snapshot: car.snapshot,
                };
                self.send_encrypted_packet(radio, &resp).await?;
                let (event, first_req) = ran.unwrap_or_default();
                if let Some(req) = first_req {
                    self.send_encrypted_packet(radio, &Packet::OtaChunkReq(req))
                        .await?;
                }
                Ok(event)
            }
            Packet::OtaChunkResp(chunk) => match ota.on_chunk(&chunk, storage).await {
                Ok(ChunkOutcome::Next(next_req)) => {
                    self.send_encrypted_packet(radio, &Packet::OtaChunkReq(next_req))
                        .await?;
                    Ok(None)
                }
                Ok(ChunkOutcome::Ignored) => Ok(None),
                Ok(ChunkOutcome::Staged) => {
                    // Tell the Mac: `BleOtaClient::push_firmware` finishes on this alert.
                    // A failed send still reports the staged image (it is staged either way).
                    self.alert_seq = self.alert_seq.wrapping_add(1);
                    let alert = Packet::AlertPush {
                        alert_seq: self.alert_seq,
                        boot_id: 0,
                        age_s: 0,
                        alert: AlertEvent::OtaCompleted {
                            firmware_version: chunk.version,
                        },
                        snapshot: car.snapshot,
                    };
                    let _ = self.send_encrypted_packet(radio, &alert).await;
                    Ok(Some(BleOtaEvent::OtaStaged {
                        version: chunk.version,
                    }))
                }
                Err(fault) => {
                    self.alert_seq = self.alert_seq.wrapping_add(1);
                    let alert = Packet::AlertPush {
                        alert_seq: self.alert_seq,
                        boot_id: 0,
                        age_s: 0,
                        alert: AlertEvent::Fault(fault),
                        snapshot: car.snapshot,
                    };
                    self.send_encrypted_packet(radio, &alert).await?;
                    Ok(Some(BleOtaEvent::OtaFailed(fault)))
                }
            },
            _ => Ok(None),
        }
    }

    async fn send_encrypted_packet<B: BleRadio>(
        &mut self,
        radio: &mut B,
        packet: &Packet,
    ) -> Result<(), HalError> {
        let mut pt_buf = [0u8; BLE_OTA_MAX_FRAME - TRANSPORT_OVERHEAD];
        let pt_len = packet.encode(&mut pt_buf).map_err(|_| HalError::IoError)?;
        let mut ct_buf = [0u8; BLE_OTA_MAX_FRAME];
        let ct_len = {
            let Some(ref mut session) = self.noise else {
                return Err(HalError::IoError);
            };
            session
                .encrypt(&[], &pt_buf[..pt_len], &mut ct_buf)
                .map_err(|_| HalError::IoError)?
        };
        self.send_raw_frame(radio, &ct_buf[..ct_len]).await
    }

    async fn send_raw_frame<B: BleRadio>(
        &mut self,
        radio: &mut B,
        frame: &[u8],
    ) -> Result<(), HalError> {
        let frame_id = self.tx_frame_id;
        self.tx_frame_id = self.tx_frame_id.wrapping_add(1);
        let max_att = self
            .max_att_payload
            .clamp(BLE_OTA_MIN_ATT_PAYLOAD, MAX_BLE_ATT_PAYLOAD);
        let mut fragger =
            BleFragmenter::new(frame, frame_id, max_att).map_err(|_| HalError::IoError)?;
        let mut out = [0u8; MAX_BLE_ATT_PAYLOAD];
        while let Some(n) = fragger.next_fragment(&mut out[..max_att]) {
            radio.send_fragment(&out[..n]).await?;
        }
        Ok(())
    }
}

/// Checks a command and carries it out. Returns what to report, and the request for the first
/// part of an image.
async fn run_command<S: OtaStorage>(
    cmd: &AuthenticatedCommand,
    car: &CarFacts,
    persisted_counter: &mut u64,
    auth: &mut CommandAuthenticator,
    ota: &mut OtaManager,
    storage: &mut S,
) -> Result<(Option<BleOtaEvent>, Option<OtaChunkReq>), RefusalReason> {
    *persisted_counter = auth.verify_and_consume(car.now_ms, *persisted_counter, cmd)?;
    match cmd.payload.command {
        Command::OtaBegin(manifest) => {
            let first_req = ota
                .begin(
                    manifest,
                    car.ignition_state,
                    car.update_allowed,
                    car.vbat_mv,
                    storage,
                )
                .await?;
            let version = manifest.firmware_version;
            Ok((Some(BleOtaEvent::OtaStarted { version }), Some(first_req)))
        }
        Command::OtaAbort => {
            ota.cancel(storage).await?;
            Ok((Some(BleOtaEvent::OtaAborted), None))
        }
        Command::RequestStatus => Ok((None, None)),
        _ => Err(RefusalReason::OtaUnsafeState),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::collections::VecDeque;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Waker};
    use std::vec::Vec;

    use ed25519_dalek::SigningKey;
    use embassy_futures::block_on;
    use rstart_proto::{
        initiator_finish, initiator_start, x25519_public_from_secret, Command, CommandOutcome,
        InitiatorState, OtaBoard, OtaChunkResp, OtaManifest, SignedCommandPayload,
        OTA_CHUNK_MAX_LEN,
    };
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::ota::OtaState;
    use crate::testing::{FakeStorage, MockRng};

    const DEV_ID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    const NOW: u64 = 1_000;

    /// A parked car with a healthy battery.
    fn parked_at(now_ms: u64) -> CarFacts {
        CarFacts {
            now_ms,
            ignition_state: IgnitionState::Parked,
            update_allowed: true,
            vbat_mv: 12_600,
            snapshot: TelemetrySnapshot::default(),
        }
    }

    struct LinkRadio {
        enabled: bool,
        rx: VecDeque<Vec<u8>>,
        tx: VecDeque<Vec<u8>>,
        events: VecDeque<BleLinkEvent>,
        max_tx_frag: usize,
    }

    impl LinkRadio {
        fn new() -> Self {
            Self {
                enabled: false,
                rx: VecDeque::new(),
                tx: VecDeque::new(),
                events: VecDeque::new(),
                max_tx_frag: 0,
            }
        }
        fn connect(&mut self, att_mtu: u16) {
            self.events.push_back(BleLinkEvent::Connected { att_mtu });
        }

        fn push_frame(&mut self, frame: &[u8], frame_id: u8, payload: usize) {
            let mut fragger = BleFragmenter::new(frame, frame_id, payload).unwrap();
            let mut buf = [0u8; MAX_BLE_ATT_PAYLOAD];
            while let Some(n) = fragger.next_fragment(&mut buf[..payload]) {
                self.rx.push_back(buf[..n].to_vec());
            }
        }

        fn pop_frame(&mut self) -> Vec<u8> {
            let mut reasm = BleReassembler::<BLE_OTA_MAX_FRAME>::new();
            while let Some(f) = self.tx.pop_front() {
                if let Ok(Some(frame)) = reasm.push(&f) {
                    return frame.to_vec();
                }
            }
            panic!("no complete frame from the device");
        }
    }

    impl BleRadio for LinkRadio {
        async fn enable_advertising(&mut self) -> Result<(), HalError> {
            self.enabled = true;
            Ok(())
        }
        async fn disable(&mut self) -> Result<(), HalError> {
            self.enabled = false;
            Ok(())
        }
        fn is_enabled(&self) -> bool {
            self.enabled
        }
        async fn recv_fragment(&mut self, buf: &mut [u8]) -> Result<Option<usize>, HalError> {
            let Some(f) = self.rx.pop_front() else {
                return Ok(None);
            };
            if f.len() > buf.len() {
                return Err(HalError::IoError);
            }
            buf[..f.len()].copy_from_slice(&f);
            Ok(Some(f.len()))
        }
        async fn send_fragment(&mut self, data: &[u8]) -> Result<(), HalError> {
            self.max_tx_frag = self.max_tx_frag.max(data.len());
            self.tx.push_back(data.to_vec());
            Ok(())
        }
        fn tx_pending(&self) -> bool {
            !self.tx.is_empty()
        }
        /// The link is gone, whichever side ended it: undelivered fragments go with it.
        fn disconnect(&mut self) {
            self.rx.clear();
            self.tx.clear();
            self.events.push_back(BleLinkEvent::Disconnected);
        }
        fn take_link_event(&mut self) -> Option<BleLinkEvent> {
            self.events.pop_front()
        }
    }

    struct Fx {
        session: BleOtaSession,
        radio: LinkRadio,
        rng: MockRng,
        auth: CommandAuthenticator,
        ota: OtaManager,
        flash: FakeStorage,
        counter: u64,
        dev_pub: [u8; 32],
        client_priv: [u8; 32],
        cmd_sk: SigningKey,
        ota_sk: SigningKey,
    }

    /// Mac side of one connection.
    struct Mac {
        noise: NoiseSession,
        payload: usize,
        frame_id: u8,
    }

    impl Fx {
        fn new() -> Self {
            let dev_priv = [11u8; 32];
            let client_priv = [22u8; 32];
            let cmd_sk = SigningKey::from_bytes(&[33u8; 32]);
            let ota_sk = SigningKey::from_bytes(&[44u8; 32]);
            Self {
                session: BleOtaSession::new(dev_priv, x25519_public_from_secret(&client_priv)),
                radio: LinkRadio::new(),
                rng: MockRng(3),
                auth: CommandAuthenticator::new(DEV_ID, cmd_sk.verifying_key()),
                ota: OtaManager::new(OtaBoard::LilyGo, 1, ota_sk.verifying_key()),
                flash: FakeStorage::default(),
                counter: 0,
                dev_pub: x25519_public_from_secret(&dev_priv),
                client_priv,
                cmd_sk,
                ota_sk,
            }
        }

        async fn poll(&mut self, open: bool) -> Option<BleOtaEvent> {
            self.poll_at(NOW, open).await
        }

        async fn poll_at(&mut self, now_ms: u64, open: bool) -> Option<BleOtaEvent> {
            self.try_poll_at(now_ms, open).await.unwrap()
        }

        async fn try_poll_at(
            &mut self,
            now_ms: u64,
            open: bool,
        ) -> Result<Option<BleOtaEvent>, HalError> {
            if !open {
                return self.session.close(&mut self.radio, &mut self.ota).await;
            }
            self.session
                .poll(
                    &parked_at(now_ms),
                    &mut self.counter,
                    &mut self.radio,
                    &mut self.rng,
                    &mut self.auth,
                    &mut self.ota,
                    &mut self.flash,
                )
                .await
        }

        /// Polls until the link events and received fragments are consumed; returns the
        /// last event.
        async fn pump(&mut self) -> Option<BleOtaEvent> {
            let mut last = self.poll(true).await;
            while !self.radio.rx.is_empty() || !self.radio.events.is_empty() {
                if let Some(ev) = self.poll(true).await {
                    last = Some(ev);
                }
            }
            last
        }

        /// `true` when the session has just ended the link.
        fn link_ended(&self) -> bool {
            self.radio.events.back() == Some(&BleLinkEvent::Disconnected)
        }

        /// Puts the Mac's first handshake message in the radio's queue.
        fn queue_handshake(&mut self, eph: u8, payload: usize) -> InitiatorState {
            let (init, state) = initiator_start(self.client_priv, [eph; 32], self.dev_pub).unwrap();
            let mut buf = [0u8; HandshakeInit::WIRE_LEN];
            init.encode(&mut buf).unwrap();
            self.radio.push_frame(&buf, 0, payload);
            state
        }

        /// Connects (with `att_mtu`, or no link event at all) and runs the Noise handshake.
        async fn connect(&mut self, att_mtu: Option<u16>, eph: u8) -> Mac {
            let payload = match att_mtu {
                Some(m) => {
                    self.radio.connect(m);
                    usize::from(m) - 3
                }
                None => DEFAULT_BLE_ATT_PAYLOAD,
            };
            let state = self.queue_handshake(eph, payload);
            assert_eq!(self.pump().await, Some(BleOtaEvent::HandshakeCompleted));
            assert!(self.session.is_connected());
            let resp = HandshakeResp::decode(&self.radio.pop_frame()).unwrap();
            Mac {
                noise: initiator_finish(state, &resp, NOW).unwrap(),
                payload,
                frame_id: 1,
            }
        }

        async fn send(&mut self, mac: &mut Mac, pkt: &Packet) -> Option<BleOtaEvent> {
            self.queue(mac, pkt);
            self.pump().await
        }

        /// Puts the fragments of `pkt` in the radio's queue.
        fn queue(&mut self, mac: &mut Mac, pkt: &Packet) {
            let mut pt = [0u8; BLE_OTA_MAX_FRAME];
            let n = pkt.encode(&mut pt).unwrap();
            let mut ct = [0u8; BLE_OTA_MAX_FRAME];
            let c = mac.noise.encrypt(&[], &pt[..n], &mut ct).unwrap();
            self.radio.push_frame(&ct[..c], mac.frame_id, mac.payload);
            mac.frame_id = mac.frame_id.wrapping_add(1);
        }

        fn recv(&mut self, mac: &mut Mac) -> Packet {
            let frame = self.radio.pop_frame();
            let mut pt = [0u8; BLE_OTA_MAX_FRAME];
            let n = mac.noise.decrypt(&[], &frame, &mut pt).unwrap();
            Packet::decode(&pt[..n]).unwrap()
        }

        /// Challenge + signed `command`; returns the device event.
        async fn command(
            &mut self,
            mac: &mut Mac,
            command: Command,
            counter: u64,
        ) -> Option<BleOtaEvent> {
            self.send(mac, &Packet::ChallengeReq { req_id: 1 }).await;
            let Packet::ChallengeResp { nonce, .. } = self.recv(mac) else {
                panic!("expected ChallengeResp");
            };
            let cmd = SignedCommandPayload {
                device_id: DEV_ID,
                challenge_nonce: nonce,
                monotonic_counter: counter,
                command,
            }
            .sign(&self.cmd_sk);
            self.send(mac, &Packet::CommandExec { req_id: 2, cmd })
                .await
        }

        fn manifest(&self, version: u32, image: &[u8]) -> OtaManifest {
            let digest: [u8; 32] = Sha256::digest(image).into();
            OtaManifest::sign(
                OtaBoard::LilyGo,
                version,
                image.len() as u32,
                digest,
                &self.ota_sk,
            )
        }

        /// Challenge + signed `OtaBegin`; returns the first chunk request.
        async fn begin(&mut self, mac: &mut Mac, image: &[u8], counter: u64) -> (u32, u16) {
            let begin = Command::OtaBegin(self.manifest(2, image));
            let ev = self.command(mac, begin, counter).await;
            assert_eq!(ev, Some(BleOtaEvent::OtaStarted { version: 2 }));
            assert!(matches!(
                self.recv(mac),
                Packet::CommandResult {
                    outcome: CommandOutcome::Confirmed,
                    ..
                }
            ));
            let Packet::OtaChunkReq(req) = self.recv(mac) else {
                panic!("expected OtaChunkReq");
            };
            (req.offset, req.len)
        }

        /// Answers one chunk request; returns the device event.
        async fn send_chunk(
            &mut self,
            mac: &mut Mac,
            image: &[u8],
            req: (u32, u16),
        ) -> Option<BleOtaEvent> {
            self.send(mac, &chunk(image, req)).await
        }

        /// Serves one chunk request; returns the device event and the next request, if any.
        async fn serve(
            &mut self,
            mac: &mut Mac,
            image: &[u8],
            req: (u32, u16),
        ) -> (Option<BleOtaEvent>, Option<(u32, u16)>) {
            let ev = self.send_chunk(mac, image, req).await;
            if ev.is_some() {
                return (ev, None);
            }
            let Packet::OtaChunkReq(req) = self.recv(mac) else {
                panic!("expected OtaChunkReq");
            };
            (None, Some((req.offset, req.len)))
        }
    }

    fn image() -> Vec<u8> {
        (0..1_300usize).map(|i| (i * 7 + 3) as u8).collect()
    }

    /// The Mac's answer to one chunk request.
    fn chunk(image: &[u8], (offset, len): (u32, u16)) -> Packet {
        let o = offset as usize;
        let end = (o + usize::from(len)).min(image.len());
        let mut data = [0u8; OTA_CHUNK_MAX_LEN];
        data[..end - o].copy_from_slice(&image[o..end]);
        Packet::OtaChunkResp(OtaChunkResp {
            version: 2,
            offset,
            len: (end - o) as u16,
            data,
        })
    }

    #[test]
    fn every_command_gets_one_answer() {
        block_on(async {
            let mut fx = Fx::new();
            let mut mac = fx.connect(None, 55).await;
            let refused = CommandOutcome::Refused;
            let old_image = Command::OtaBegin(fx.manifest(1, &image()));
            for (command, counter, outcome, event) in [
                (Command::RequestStatus, 1, CommandOutcome::Confirmed, None),
                (
                    Command::RequestStatus,
                    1,
                    refused(RefusalReason::ReplayOrStaleCounter),
                    None,
                ),
                (
                    Command::Lock,
                    2,
                    refused(RefusalReason::OtaUnsafeState),
                    None,
                ),
                (
                    old_image,
                    3,
                    refused(RefusalReason::OtaDowngradeRejected),
                    None,
                ),
                (
                    Command::OtaAbort,
                    4,
                    CommandOutcome::Confirmed,
                    Some(BleOtaEvent::OtaAborted),
                ),
            ] {
                assert_eq!(fx.command(&mut mac, command, counter).await, event);
                assert_eq!(
                    fx.recv(&mut mac),
                    Packet::CommandResult {
                        req_id: 2,
                        outcome,
                        snapshot: TelemetrySnapshot::default(),
                    }
                );
                assert!(fx.radio.tx.is_empty(), "one answer to {command:?}");
                assert_eq!(fx.counter, counter);
            }
        });
    }

    #[test]
    fn one_poll_takes_a_whole_chunk() {
        block_on(async {
            let mut fx = Fx::new();
            let mut mac = fx.connect(None, 55).await;
            let req = fx.begin(&mut mac, &image(), 1).await;
            fx.queue(&mut mac, &chunk(&image(), req));
            assert_eq!(fx.radio.rx.len(), 4, "fragments");
            fx.poll(true).await;
            assert!(matches!(
                fx.ota.state(),
                OtaState::Receiving {
                    next_offset: 512,
                    ..
                }
            ));
        });
    }

    #[test]
    fn no_link_event_keeps_default_180_payload() {
        block_on(async {
            let mut fx = Fx::new();
            assert_eq!(fx.session.max_att_payload(), DEFAULT_BLE_ATT_PAYLOAD);
            let mut mac = fx.connect(None, 55).await;
            let req = fx.begin(&mut mac, &image(), 1).await;
            let (ev, _) = fx.serve(&mut mac, &image(), req).await;
            assert_eq!(ev, None);
            // The Mac's 180-byte fragments were accepted; the device sends no larger.
            assert_eq!(fx.session.max_att_payload(), 180);
            assert!(fx.radio.max_tx_frag <= 180);
        });
    }

    #[test]
    fn att_mtu_clamp_bounds() {
        assert_eq!(BLE_OTA_MIN_ATT_PAYLOAD, 20);
        for (mtu, payload) in [
            (0u16, 20usize),
            (3, 20),
            (22, 20),
            (23, 20),
            (24, 21),
            (100, 97),
            (185, 182),
            (247, 244),
            (515, 512),
            (517, 512),
            (u16::MAX, 512),
        ] {
            assert_eq!(att_payload_for_mtu(mtu), payload, "mtu {mtu}");
        }
        // The smallest payload still carries a full-size frame in 64 fragments; one less
        // does not.
        let frame = [0u8; BLE_OTA_MAX_FRAME];
        assert!(BleFragmenter::new(&frame, 0, BLE_OTA_MIN_ATT_PAYLOAD).is_ok());
        assert!(BleFragmenter::new(&frame, 0, BLE_OTA_MIN_ATT_PAYLOAD - 1).is_err());

        block_on(async {
            let mut fx = Fx::new();
            for (mtu, payload) in [(100u16, 97usize), (23, 20), (10, 20), (600, 512)] {
                fx.radio.connect(mtu);
                fx.poll(true).await;
                assert_eq!(fx.session.max_att_payload(), payload);
            }
            fx.radio.disconnect();
            fx.poll(true).await;
            assert_eq!(fx.session.max_att_payload(), DEFAULT_BLE_ATT_PAYLOAD);
        });
    }

    #[test]
    fn disconnect_resets_handshake_and_reconnect_handshakes_again() {
        block_on(async {
            let mut fx = Fx::new();
            let mut old = fx.connect(Some(247), 55).await;
            assert_eq!(fx.session.max_att_payload(), 244);

            // Half of a frame arrives, then the link drops.
            let mut pt = [0u8; 64];
            let n = Packet::ChallengeReq { req_id: 9 }.encode(&mut pt).unwrap();
            let mut ct = [0u8; 128];
            let c = old.noise.encrypt(&[], &pt[..n], &mut ct).unwrap();
            let mut fragger = BleFragmenter::new(&ct[..c], 7, 20).unwrap();
            let mut f = [0u8; 20];
            let k = fragger.next_fragment(&mut f).unwrap();
            fx.radio.rx.push_back(f[..k].to_vec());
            assert_eq!(fx.poll(true).await, None);

            fx.radio.disconnect();
            assert_eq!(fx.poll(true).await, None, "no transfer to abort");
            assert!(!fx.session.is_connected());
            assert_eq!(fx.session.max_att_payload(), DEFAULT_BLE_ATT_PAYLOAD);

            // Traffic from the old session is ignored now.
            assert_eq!(
                fx.send(&mut old, &Packet::ChallengeReq { req_id: 3 }).await,
                None
            );
            assert!(fx.radio.tx.is_empty());
            assert!(!fx.session.is_connected());

            // A new connection handshakes from scratch with its own MTU.
            let mut mac = fx.connect(Some(100), 66).await;
            assert_eq!(fx.session.max_att_payload(), 97);
            fx.send(&mut mac, &Packet::ChallengeReq { req_id: 1 }).await;
            assert!(matches!(
                fx.recv(&mut mac),
                Packet::ChallengeResp { req_id: 1, .. }
            ));
        });
    }

    #[test]
    fn disconnect_mid_transfer_aborts_and_a_new_transfer_completes() {
        block_on(async {
            let img = image();
            let mut fx = Fx::new();
            let mut mac = fx.connect(Some(100), 55).await;
            let req = fx.begin(&mut mac, &img, 1).await;
            let (ev, next) = fx.serve(&mut mac, &img, req).await;
            assert_eq!(ev, None);
            assert!(next.is_some());
            assert!(matches!(fx.ota.state(), OtaState::Receiving { .. }));
            assert!(fx.radio.max_tx_frag <= 97);

            fx.radio.disconnect();
            assert_eq!(fx.poll(true).await, Some(BleOtaEvent::OtaAborted));
            assert_eq!(fx.ota.state(), OtaState::Idle);
            assert!(!fx.flash.staged);
            assert!(!fx.session.is_connected());

            fx.radio.max_tx_frag = 0;
            let mut mac = fx.connect(Some(247), 77).await;
            let mut req = Some(fx.begin(&mut mac, &img, 2).await);
            let mut staged = None;
            while let Some(r) = req {
                let (ev, next) = fx.serve(&mut mac, &img, r).await;
                staged = staged.or(ev);
                req = next;
            }
            assert_eq!(staged, Some(BleOtaEvent::OtaStaged { version: 2 }));
            assert!(fx.flash.staged);
            assert_eq!(fx.flash.image, img);
            assert!(fx.radio.max_tx_frag <= 244);
            assert_eq!(fx.counter, 2);

            // Closing the window after staging keeps the staged image.
            assert_eq!(fx.poll(false).await, None);
            assert_eq!(fx.ota.state(), OtaState::Staged { version: 2 });
        });
    }

    /// Runs a full push of `served` against a manifest for `signed`; returns the device's
    /// final event and the packet the Mac receives after it.
    async fn push_to_end(signed: &[u8], served: &[u8]) -> (Fx, Option<BleOtaEvent>, Packet) {
        let mut fx = Fx::new();
        let mut mac = fx.connect(Some(185), 55).await;
        let mut req = Some(fx.begin(&mut mac, signed, 1).await);
        let mut last = None;
        while let Some(r) = req {
            let (ev, next) = fx.serve(&mut mac, served, r).await;
            last = last.or(ev);
            req = next;
        }
        let pkt = fx.recv(&mut mac);
        assert!(fx.radio.tx.is_empty(), "nothing after the final alert");
        (fx, last, pkt)
    }

    #[test]
    fn staged_image_is_announced_to_the_mac() {
        block_on(async {
            let img = image();
            let (fx, ev, pkt) = push_to_end(&img, &img).await;
            assert_eq!(ev, Some(BleOtaEvent::OtaStaged { version: 2 }));
            assert!(fx.flash.staged);
            match pkt {
                Packet::AlertPush {
                    alert: AlertEvent::OtaCompleted { firmware_version },
                    ..
                } => assert_eq!(firmware_version, 2),
                other => panic!("expected OtaCompleted, got {other:?}"),
            }
        });
    }

    #[test]
    fn digest_mismatch_is_reported_to_the_mac_as_a_fault() {
        block_on(async {
            let img = image();
            let mut bad = img.clone();
            bad[700] ^= 0xFF;
            let (fx, ev, pkt) = push_to_end(&img, &bad).await;
            let Some(BleOtaEvent::OtaFailed(fault)) = ev else {
                panic!("expected OtaFailed, got {ev:?}");
            };
            assert!(!fx.flash.staged);
            match pkt {
                Packet::AlertPush {
                    alert: AlertEvent::Fault(code),
                    ..
                } => assert_eq!(code, fault),
                other => panic!("expected Fault alert, got {other:?}"),
            }
        });
    }

    #[test]
    fn a_chunk_that_arrives_after_an_abort_is_not_a_failed_update() {
        block_on(async {
            let img = image();
            let mut fx = Fx::new();
            let mut mac = fx.connect(Some(185), 55).await;
            let req = fx.begin(&mut mac, &img, 1).await;
            // The owner cancels from the app while the Mac's next chunk is on its way.
            fx.ota.abort();
            assert_eq!(fx.send_chunk(&mut mac, &img, req).await, None);
            assert!(fx.radio.tx.is_empty(), "nothing is sent to the Mac");
        });
    }

    #[test]
    fn a_central_that_does_not_prove_who_it_is_loses_the_link() {
        block_on(async {
            let mut fx = Fx::new();
            fx.radio.connect(23);
            fx.poll(true).await;
            for (at_ms, ended) in [(5_000, false), (9_999, false), (10_000, true)] {
                // Neither its frames nor another MTU buy it time.
                fx.radio.connect(100 + at_ms as u16 / 100);
                fx.radio.push_frame(&[0x55; HandshakeInit::WIRE_LEN], 0, 20);
                assert_eq!(fx.poll_at(NOW + at_ms, true).await, None);
                assert_eq!(fx.link_ended(), ended, "at {at_ms} ms");
            }

            // The owner's computer is next.
            fx.connect(Some(185), 55).await;
        });
    }

    #[test]
    fn writes_above_the_mtu_do_not_keep_the_link() {
        block_on(async {
            let mut fx = Fx::new();
            fx.radio.connect(23);
            for (at_ms, ended) in [(0, false), (9_999, false), (10_000, true)] {
                fx.radio.rx.push_back(std::vec![0x55; 100]);
                let result = fx.try_poll_at(NOW + at_ms, true).await;
                assert_eq!(result, Err(HalError::IoError));
                assert_eq!(fx.link_ended(), ended, "at {at_ms} ms");
            }
        });
    }

    #[test]
    fn a_central_that_replaces_another_gets_its_own_time() {
        block_on(async {
            let mut fx = Fx::new();
            fx.radio.connect(23);
            fx.poll(true).await;
            // Both events wait for one slow main-loop pass.
            fx.radio.disconnect();
            fx.radio.connect(23);
            for (at_ms, ended) in [(9_900, false), (19_899, false), (19_900, true)] {
                fx.poll_at(NOW + at_ms, true).await;
                assert_eq!(fx.link_ended(), ended, "at {at_ms} ms");
            }
        });
    }

    #[test]
    fn a_handshake_that_waited_for_a_slow_main_loop_is_still_answered() {
        block_on(async {
            let mut fx = Fx::new();
            fx.radio.connect(185);
            fx.poll(true).await;
            fx.queue_handshake(55, 182);
            let ev = fx.poll_at(NOW + 30_000, true).await;
            assert_eq!(ev, Some(BleOtaEvent::HandshakeCompleted));
            assert!(!fx.link_ended());
        });
    }

    #[test]
    fn a_recorded_handshake_gives_the_link_a_short_time_only_once() {
        block_on(async {
            let mut fx = Fx::new();
            fx.radio.connect(23);
            fx.poll(true).await;
            // Another MTU starts the handshake afresh, so the same message is accepted again.
            for (at_ms, mtu, ended) in [
                (5_000, 100, false),
                (14_999, 101, false),
                (15_000, 102, true),
            ] {
                fx.radio.connect(mtu);
                fx.queue_handshake(55, usize::from(mtu) - 3);
                let event = fx.poll_at(NOW + at_ms, true).await;
                assert_eq!(event, Some(BleOtaEvent::HandshakeCompleted));
                assert_eq!(fx.link_ended(), ended, "at {at_ms} ms");
            }
        });
    }

    #[test]
    fn a_handshake_gives_way_between_its_curve_operations() {
        let mut fx = Fx::new();
        fx.queue_handshake(55, DEFAULT_BLE_ATT_PAYLOAD);
        let mut turns = 0;
        let mut poll = pin!(fx.poll(true));
        let event = loop {
            match poll.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(event) => break event,
                Poll::Pending => turns += 1,
            }
        };
        assert_eq!(event, Some(BleOtaEvent::HandshakeCompleted));
        assert_eq!(turns, 5, "six operations");
    }

    #[test]
    fn only_valid_packets_keep_an_idle_link() {
        block_on(async {
            let mut fx = Fx::new();
            let mut mac = fx.connect(Some(185), 55).await;
            fx.queue(&mut mac, &Packet::ChallengeReq { req_id: 1 });
            fx.poll_at(NOW + 59_000, true).await;
            fx.radio.push_frame(&[0x55; 40], 9, 182);
            fx.poll_at(NOW + 118_000, true).await;
            assert!(!fx.link_ended());
            fx.poll_at(NOW + 119_000, true).await;
            assert!(fx.link_ended());
        });
    }

    #[test]
    fn a_cellular_download_outlives_every_bluetooth_event() {
        block_on(async {
            let img = image();
            let mut fx = Fx::new();
            let digest: [u8; 32] = Sha256::digest(&img).into();
            let manifest =
                OtaManifest::sign(OtaBoard::LilyGo, 2, img.len() as u32, digest, &fx.ota_sk);
            fx.ota
                .begin(manifest, IgnitionState::Parked, true, 12_600, &mut fx.flash)
                .await
                .unwrap();
            fx.ota.note_request_sent(NOW);

            // The window opens, a phone connects and leaves, the window closes.
            assert_eq!(fx.poll(true).await, None);
            fx.radio.connect(185);
            assert_eq!(fx.poll(true).await, None);
            fx.radio.disconnect();
            assert_eq!(fx.poll(true).await, None);
            assert_eq!(fx.poll(false).await, None);
            assert!(matches!(fx.ota.state(), OtaState::Receiving { .. }));
        });
    }

    #[test]
    fn window_close_or_radio_off_mid_transfer_aborts() {
        block_on(async {
            let img = image();
            let mut fx = Fx::new();
            let mut mac = fx.connect(Some(185), 55).await;
            fx.begin(&mut mac, &img, 1).await;
            assert_eq!(fx.poll(false).await, Some(BleOtaEvent::OtaAborted));
            assert!(!fx.radio.is_enabled());
            assert!(!fx.session.is_connected());
            assert_eq!(fx.session.max_att_payload(), DEFAULT_BLE_ATT_PAYLOAD);
            assert_eq!(fx.ota.state(), OtaState::Idle);

            // Radio found off while the window is open (driver dropped it).
            let mut mac = fx.connect(Some(185), 66).await;
            fx.begin(&mut mac, &img, 2).await;
            fx.radio.enabled = false;
            assert_eq!(fx.poll(true).await, Some(BleOtaEvent::OtaAborted));
            assert!(fx.radio.is_enabled());
            assert!(!fx.session.is_connected());
            assert_eq!(fx.ota.state(), OtaState::Idle);
        });
    }

    #[test]
    fn ble_ota_session_noise_handshake_pull_loop_and_window_close() {
        block_on(async {
            let dev_priv = [11u8; 32];
            let dev_pub = rstart_proto::x25519_public_from_secret(&dev_priv);
            let client_priv = [22u8; 32];
            let client_pub = rstart_proto::x25519_public_from_secret(&client_priv);
            let cmd_sk = SigningKey::from_bytes(&[33u8; 32]);
            let ota_sk = SigningKey::from_bytes(&[44u8; 32]);
            let dev_id = [1, 2, 3, 4, 5, 6, 7, 8];

            let mut session = BleOtaSession::new(dev_priv, client_pub);
            let mut radio = LinkRadio::new();
            let mut rng = MockRng(5);
            let mut auth = CommandAuthenticator::new(dev_id, cmd_sk.verifying_key());
            let mut ota = OtaManager::new(OtaBoard::LilyGo, 1, ota_sk.verifying_key());
            let mut storage = FakeStorage::default();
            let mut counter = 0u64;

            // 1. Noise-IK handshake from authorized Mac client.
            let (init_msg, init_state) =
                rstart_proto::initiator_start(client_priv, [55u8; 32], dev_pub).unwrap();
            let mut init_buf = [0u8; rstart_proto::HandshakeInit::WIRE_LEN];
            init_msg.encode(&mut init_buf).unwrap();
            radio.push_frame(&init_buf, 1, DEFAULT_BLE_ATT_PAYLOAD);

            let ev = session
                .poll(
                    &parked_at(1_000),
                    &mut counter,
                    &mut radio,
                    &mut rng,
                    &mut auth,
                    &mut ota,
                    &mut storage,
                )
                .await
                .unwrap();
            assert_eq!(ev, Some(BleOtaEvent::HandshakeCompleted));
            assert!(radio.is_enabled());
            assert!(session.is_connected());

            let resp = radio.pop_frame();
            let resp = rstart_proto::HandshakeResp::decode(&resp).unwrap();
            let mut client_noise =
                rstart_proto::initiator_finish(init_state, &resp, 1_000).unwrap();

            // 2. ChallengeReq -> ChallengeResp.
            let mut pt = [0u8; 700];
            let mut ct = [0u8; 768];
            let n = rstart_proto::Packet::ChallengeReq { req_id: 1 }
                .encode(&mut pt)
                .unwrap();
            let ct_n = client_noise.encrypt(&[], &pt[..n], &mut ct).unwrap();
            radio.push_frame(&ct[..ct_n], 2, DEFAULT_BLE_ATT_PAYLOAD);
            session
                .poll(
                    &parked_at(1_100),
                    &mut counter,
                    &mut radio,
                    &mut rng,
                    &mut auth,
                    &mut ota,
                    &mut storage,
                )
                .await
                .unwrap();
            let frame = radio.pop_frame();
            let dec_n = client_noise.decrypt(&[], &frame, &mut pt).unwrap();
            let nonce = match rstart_proto::Packet::decode(&pt[..dec_n]).unwrap() {
                rstart_proto::Packet::ChallengeResp { req_id: 1, nonce } => nonce,
                other => panic!("unexpected packet: {other:?}"),
            };

            // 3. CommandExec(OtaBegin) -> OtaStarted + OtaChunkReq.
            let image = [0x5Au8; 64];
            let digest: [u8; 32] = Sha256::digest(image).into();
            let manifest =
                OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);
            let cmd = SignedCommandPayload {
                device_id: dev_id,
                challenge_nonce: nonce,
                monotonic_counter: 1,
                command: Command::OtaBegin(manifest),
            }
            .sign(&cmd_sk);
            let n = rstart_proto::Packet::CommandExec { req_id: 2, cmd }
                .encode(&mut pt)
                .unwrap();
            let ct_n = client_noise.encrypt(&[], &pt[..n], &mut ct).unwrap();
            radio.push_frame(&ct[..ct_n], 3, DEFAULT_BLE_ATT_PAYLOAD);
            let mut ev = None;
            while !radio.rx.is_empty() {
                ev = session
                    .poll(
                        &parked_at(1_200),
                        &mut counter,
                        &mut radio,
                        &mut rng,
                        &mut auth,
                        &mut ota,
                        &mut storage,
                    )
                    .await
                    .unwrap();
            }
            assert_eq!(ev, Some(BleOtaEvent::OtaStarted { version: 2 }));
            assert_eq!(counter, 1);

            // Drain CommandResult and OtaChunkReq.
            let frame = radio.pop_frame();
            let _ = client_noise.decrypt(&[], &frame, &mut pt).unwrap();
            let frame = radio.pop_frame();
            let dec_n = client_noise.decrypt(&[], &frame, &mut pt).unwrap();
            assert!(matches!(
                rstart_proto::Packet::decode(&pt[..dec_n]).unwrap(),
                rstart_proto::Packet::OtaChunkReq(req) if req.offset == 0 && req.len == 64
            ));

            // 4. Send OtaChunkResp -> OtaStaged.
            let mut chunk = OtaChunkResp {
                version: 2,
                offset: 0,
                len: 64,
                data: [0u8; OTA_CHUNK_MAX_LEN],
            };
            chunk.data[..64].copy_from_slice(&image);
            let n = rstart_proto::Packet::OtaChunkResp(chunk)
                .encode(&mut pt)
                .unwrap();
            let ct_n = client_noise.encrypt(&[], &pt[..n], &mut ct).unwrap();
            radio.push_frame(&ct[..ct_n], 4, DEFAULT_BLE_ATT_PAYLOAD);
            let mut ev = None;
            while !radio.rx.is_empty() {
                ev = session
                    .poll(
                        &parked_at(1_300),
                        &mut counter,
                        &mut radio,
                        &mut rng,
                        &mut auth,
                        &mut ota,
                        &mut storage,
                    )
                    .await
                    .unwrap();
            }
            assert_eq!(ev, Some(BleOtaEvent::OtaStaged { version: 2 }));
            assert!(storage.staged);

            // 5. Closing BLE window immediately clears session and disables radio.
            session.close(&mut radio, &mut ota).await.unwrap();
            assert!(!session.is_connected());
            assert!(!radio.is_enabled());
        });
    }
}
