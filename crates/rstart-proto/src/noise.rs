//! Noise-IK-inspired X25519 + BLAKE2s + XChaCha20Poly1305 transport session with
//! a 64-packet anti-replay sliding window.

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use blake2::{Blake2s256, Digest};
use chacha20poly1305::{AeadInPlace, Key, KeyInit, Tag, XChaCha20Poly1305, XNonce};
use x25519_dalek::{PublicKey, StaticSecret};

use crate::errors::ProtoError;

/// Associated-data prefix bound into the `HandshakeInit` AEAD encryption.
const HANDSHAKE_AD_PREFIX: &[u8] = b"RSTART-NOISE-IK-V1";

/// Length of the `HandshakeInit` associated data buffer (`HANDSHAKE_AD_PREFIX || ie_pub || rs_pub`).
const HANDSHAKE_AD_LEN: usize = HANDSHAKE_AD_PREFIX.len() + 32 + 32;

/// 24 hours in milliseconds.
pub const REKEY_INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;

/// Maximum messages sent before rekey is required (`1 << 32`).
pub const REKEY_MSG_LIMIT: u64 = 1u64 << 32;

/// Per-frame transport overhead: 8-byte counter + 16-byte Poly1305 tag.
pub const TRANSPORT_OVERHEAD: usize = 8 + 16;

/// Initiator -> Responder handshake message (`e, es, s, ss`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HandshakeInit {
    /// Initiator's ephemeral X25519 public key (`ie_pub`).
    pub e_pub: [u8; 32],
    /// Initiator's static X25519 public key (`is_pub`) encrypted under `k1`.
    pub encrypted_s_pub: [u8; 32],
    /// Poly1305 authentication tag for `encrypted_s_pub`.
    pub tag: [u8; 16],
    /// Static-static (`ss`) authentication tag proving possession of `is_priv`.
    pub ss_tag: [u8; 16],
}

impl HandshakeInit {
    /// Fixed wire length of a serialized [`HandshakeInit`] in bytes.
    pub const WIRE_LEN: usize = 96;

    /// Serializes this handshake initiation message into `out`, returning [`Self::WIRE_LEN`].
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        if out.len() < Self::WIRE_LEN {
            return Err(ProtoError::BufferTooShort);
        }
        out[0..32].copy_from_slice(&self.e_pub);
        out[32..64].copy_from_slice(&self.encrypted_s_pub);
        out[64..80].copy_from_slice(&self.tag);
        out[80..96].copy_from_slice(&self.ss_tag);
        Ok(Self::WIRE_LEN)
    }

    /// Deserializes a [`HandshakeInit`] from `input`, rejecting truncated or trailing bytes.
    pub fn decode(input: &[u8]) -> Result<Self, ProtoError> {
        if input.len() < Self::WIRE_LEN {
            return Err(ProtoError::BufferTooShort);
        }
        if input.len() > Self::WIRE_LEN {
            return Err(ProtoError::TrailingBytes);
        }
        let mut e_pub = [0u8; 32];
        let mut encrypted_s_pub = [0u8; 32];
        let mut tag = [0u8; 16];
        let mut ss_tag = [0u8; 16];
        e_pub.copy_from_slice(&input[0..32]);
        encrypted_s_pub.copy_from_slice(&input[32..64]);
        tag.copy_from_slice(&input[64..80]);
        ss_tag.copy_from_slice(&input[80..96]);
        Ok(Self {
            e_pub,
            encrypted_s_pub,
            tag,
            ss_tag,
        })
    }
}

/// Responder -> Initiator handshake message (`e, ee, se` + key confirmation tag).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HandshakeResp {
    /// Responder's ephemeral X25519 public key (`re_pub`).
    pub e_pub: [u8; 32],
    /// Poly1305 key-confirmation tag over the handshake transcript.
    pub tag: [u8; 16],
}

impl HandshakeResp {
    /// Fixed wire length of a serialized [`HandshakeResp`] in bytes.
    pub const WIRE_LEN: usize = 48;

    /// Serializes this handshake response message into `out`, returning [`Self::WIRE_LEN`].
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, ProtoError> {
        if out.len() < Self::WIRE_LEN {
            return Err(ProtoError::BufferTooShort);
        }
        out[0..32].copy_from_slice(&self.e_pub);
        out[32..48].copy_from_slice(&self.tag);
        Ok(Self::WIRE_LEN)
    }

    /// Deserializes a [`HandshakeResp`] from `input`, rejecting truncated or trailing bytes.
    pub fn decode(input: &[u8]) -> Result<Self, ProtoError> {
        if input.len() < Self::WIRE_LEN {
            return Err(ProtoError::BufferTooShort);
        }
        if input.len() > Self::WIRE_LEN {
            return Err(ProtoError::TrailingBytes);
        }
        let mut e_pub = [0u8; 32];
        let mut tag = [0u8; 16];
        e_pub.copy_from_slice(&input[0..32]);
        tag.copy_from_slice(&input[32..48]);
        Ok(Self { e_pub, tag })
    }
}

/// 64-packet anti-replay sliding window backed by a `u64` bitmap.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct ReplayWindow {
    initialized: bool,
    max_seen: u64,
    bitmap: u64,
}

impl ReplayWindow {
    /// Creates an empty, uninitialized replay window.
    pub const fn new() -> Self {
        Self {
            initialized: false,
            max_seen: 0,
            bitmap: 0,
        }
    }

    /// Checks whether `counter` is acceptable without mutating window state.
    pub fn check(&self, counter: u64) -> Result<(), ProtoError> {
        if !self.initialized {
            return Ok(());
        }
        if counter > self.max_seen {
            return Ok(());
        }
        let diff = self.max_seen - counter;
        if diff >= 64 {
            return Err(ProtoError::ReplayDetected);
        }
        let mask = 1u64 << diff;
        if (self.bitmap & mask) != 0 {
            return Err(ProtoError::ReplayDetected);
        }
        Ok(())
    }

    /// Records an authenticated `counter` into the sliding window.
    pub fn record(&mut self, counter: u64) {
        if !self.initialized {
            self.initialized = true;
            self.max_seen = counter;
            self.bitmap = 1;
            return;
        }
        if counter > self.max_seen {
            let shift = counter - self.max_seen;
            if shift >= 64 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.max_seen = counter;
        } else {
            let diff = self.max_seen - counter;
            if diff < 64 {
                self.bitmap |= 1u64 << diff;
            }
        }
    }

    /// Convenience method that checks and immediately records `counter`.
    pub fn check_and_record(&mut self, counter: u64) -> Result<(), ProtoError> {
        self.check(counter)?;
        self.record(counter);
        Ok(())
    }
}

/// Initiator state held between sending [`HandshakeInit`] and receiving [`HandshakeResp`].
pub struct InitiatorState {
    s_priv: [u8; 32],
    s_pub: [u8; 32],
    e_priv: [u8; 32],
    e_pub: [u8; 32],
    rs_pub: [u8; 32],
    es: [u8; 32],
    ss: [u8; 32],
}

/// Established authenticated encrypted transport session. It cannot be copied or printed: a copy
/// would use its nonces again, and it holds the keys.
pub struct NoiseSession {
    send_key: [u8; 32],
    recv_key: [u8; 32],
    send_nonce_prefix: [u8; 16],
    recv_nonce_prefix: [u8; 16],
    send_counter: u64,
    replay_window: ReplayWindow,
    created_at_ms: u64,
}

fn dh(priv_bytes: &[u8; 32], pub_bytes: &[u8; 32]) -> Result<[u8; 32], ProtoError> {
    let secret = StaticSecret::from(*priv_bytes);
    let public = PublicKey::from(*pub_bytes);
    let shared = secret.diffie_hellman(&public);
    // Reject low-order / small-subgroup X25519 points whose DH output is all-zero,
    // preventing small-subgroup confinement and trivial shared-secret attacks.
    if !shared.was_contributory() {
        return Err(ProtoError::CryptoError);
    }
    Ok(shared.to_bytes())
}

/// Derives the X25519 public key corresponding to a 32-byte static secret.
pub fn x25519_public_from_secret(priv_bytes: &[u8; 32]) -> [u8; 32] {
    let secret = StaticSecret::from(*priv_bytes);
    PublicKey::from(&secret).to_bytes()
}

fn hash_k1(es: &[u8; 32], ie_pub: &[u8; 32], rs_pub: &[u8; 32]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    h.update(b"RSTART-IK-K1");
    h.update(es);
    h.update(ie_pub);
    h.update(rs_pub);
    h.finalize().into()
}

fn hash_init_auth(es: &[u8; 32], ss: &[u8; 32], ie_pub: &[u8; 32], rs_pub: &[u8; 32]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    h.update(b"RSTART-IK-INIT-AUTH");
    h.update(es);
    h.update(ss);
    h.update(ie_pub);
    h.update(rs_pub);
    h.finalize().into()
}

fn build_init_ad(ie_pub: &[u8; 32], rs_pub: &[u8; 32]) -> [u8; HANDSHAKE_AD_LEN] {
    let mut ad = [0u8; HANDSHAKE_AD_LEN];
    let prefix_len = HANDSHAKE_AD_PREFIX.len();
    ad[0..prefix_len].copy_from_slice(HANDSHAKE_AD_PREFIX);
    ad[prefix_len..prefix_len + 32].copy_from_slice(ie_pub);
    ad[prefix_len + 32..prefix_len + 64].copy_from_slice(rs_pub);
    ad
}

fn build_init_auth_ad(ie_pub: &[u8; 32], encrypted_s_pub: &[u8; 32], tag: &[u8; 16]) -> [u8; 80] {
    let mut ad = [0u8; 80];
    ad[0..32].copy_from_slice(ie_pub);
    ad[32..64].copy_from_slice(encrypted_s_pub);
    ad[64..80].copy_from_slice(tag);
    ad
}

struct HandshakeMaterial<'a> {
    rs_pub: &'a [u8; 32],
    ie_pub: &'a [u8; 32],
    is_pub: &'a [u8; 32],
    re_pub: &'a [u8; 32],
    es: &'a [u8; 32],
    ss: &'a [u8; 32],
    ee: &'a [u8; 32],
    se: &'a [u8; 32],
}

struct DerivedSessionKeys {
    transcript: [u8; 32],
    k_i2r: [u8; 32],
    k_r2i: [u8; 32],
    np_i2r: [u8; 16],
    np_r2i: [u8; 16],
    k_confirm: [u8; 32],
}

fn derive_session_keys(m: HandshakeMaterial<'_>) -> DerivedSessionKeys {
    let mut th = Blake2s256::new();
    th.update(b"RSTART-IK-TRANSCRIPT");
    th.update(m.rs_pub);
    th.update(m.ie_pub);
    th.update(m.is_pub);
    th.update(m.re_pub);
    let transcript: [u8; 32] = th.finalize().into();

    let mut mh = Blake2s256::new();
    mh.update(b"RSTART-IK-MASTER");
    mh.update(m.es);
    mh.update(m.ss);
    mh.update(m.ee);
    mh.update(m.se);
    mh.update(transcript);
    let master: [u8; 32] = mh.finalize().into();

    let k_i2r: [u8; 32] = {
        let mut h = Blake2s256::new();
        h.update(b"RSTART-IK-I2R");
        h.update(master);
        h.finalize().into()
    };
    let k_r2i: [u8; 32] = {
        let mut h = Blake2s256::new();
        h.update(b"RSTART-IK-R2I");
        h.update(master);
        h.finalize().into()
    };
    let np_i2r_full: [u8; 32] = {
        let mut h = Blake2s256::new();
        h.update(b"RSTART-IK-N-I2R");
        h.update(master);
        h.finalize().into()
    };
    let np_r2i_full: [u8; 32] = {
        let mut h = Blake2s256::new();
        h.update(b"RSTART-IK-N-R2I");
        h.update(master);
        h.finalize().into()
    };
    let k_confirm: [u8; 32] = {
        let mut h = Blake2s256::new();
        h.update(b"RSTART-IK-CONFIRM");
        h.update(master);
        h.finalize().into()
    };

    let mut np_i2r = [0u8; 16];
    let mut np_r2i = [0u8; 16];
    np_i2r.copy_from_slice(&np_i2r_full[..16]);
    np_r2i.copy_from_slice(&np_r2i_full[..16]);

    DerivedSessionKeys {
        transcript,
        k_i2r,
        k_r2i,
        np_i2r,
        np_r2i,
        k_confirm,
    }
}

/// Runs `fut` to its end on the spot.
fn run<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return out;
        }
    }
}

/// Initiator step 1: builds [`HandshakeInit`] using explicit static and ephemeral private keys.
pub fn initiator_start(
    is_priv: [u8; 32],
    ie_priv: [u8; 32],
    rs_pub: [u8; 32],
) -> Result<(HandshakeInit, InitiatorState), ProtoError> {
    run(initiator_start_paced(is_priv, ie_priv, rs_pub, async || {}))
}

/// [`initiator_start`] for the car. The safety tick cannot run during a curve operation, which
/// takes an estimated 60 to 100 ms there (not measured), so this awaits `pause` between them:
/// the tick then waits for one operation, not for all four.
pub async fn initiator_start_paced(
    is_priv: [u8; 32],
    ie_priv: [u8; 32],
    rs_pub: [u8; 32],
    pause: impl AsyncFn(),
) -> Result<(HandshakeInit, InitiatorState), ProtoError> {
    let is_pub = x25519_public_from_secret(&is_priv);
    pause().await;
    let ie_pub = x25519_public_from_secret(&ie_priv);
    pause().await;
    let es = dh(&ie_priv, &rs_pub)?;
    pause().await;
    let ss = dh(&is_priv, &rs_pub)?;

    let k1 = hash_k1(&es, &ie_pub, &rs_pub);
    let cipher = XChaCha20Poly1305::new(Key::from_slice(&k1));
    // Fixed nonce `[0u8; 24]` is safe because `k1` is a single-use key derived from
    // the fresh ephemeral DH (`es`) and ephemeral public key (`ie_pub`).
    let nonce = XNonce::from([0u8; 24]);
    let ad = build_init_ad(&ie_pub, &rs_pub);

    let mut encrypted_s_pub = is_pub;
    let tag = cipher
        .encrypt_in_place_detached(&nonce, &ad, &mut encrypted_s_pub)
        .map_err(|_| ProtoError::CryptoError)?;

    let mut tag_bytes = [0u8; 16];
    tag_bytes.copy_from_slice(tag.as_slice());

    // `ss_tag` authenticates the initiator's static private key (`ss = DH(is_priv, rs_pub)`)
    // in message 1, preventing unauthenticated spoofed `HandshakeInit` frames from
    // overwriting a live responder session (session-DoS) and strengthening KCI resistance.
    let k_init_auth = hash_init_auth(&es, &ss, &ie_pub, &rs_pub);
    let auth_cipher = XChaCha20Poly1305::new(Key::from_slice(&k_init_auth));
    // Fixed nonce `[2u8; 24]` is safe because `k_init_auth` is a single-use domain-separated key.
    let auth_nonce = XNonce::from([2u8; 24]);
    let auth_ad = build_init_auth_ad(&ie_pub, &encrypted_s_pub, &tag_bytes);
    let mut empty = [];
    let ss_tag = auth_cipher
        .encrypt_in_place_detached(&auth_nonce, &auth_ad, &mut empty)
        .map_err(|_| ProtoError::CryptoError)?;
    let mut ss_tag_bytes = [0u8; 16];
    ss_tag_bytes.copy_from_slice(ss_tag.as_slice());

    let msg = HandshakeInit {
        e_pub: ie_pub,
        encrypted_s_pub,
        tag: tag_bytes,
        ss_tag: ss_tag_bytes,
    };
    let state = InitiatorState {
        s_priv: is_priv,
        s_pub: is_pub,
        e_priv: ie_priv,
        e_pub: ie_pub,
        rs_pub,
        es,
        ss,
    };
    Ok((msg, state))
}

/// Responder step: processes [`HandshakeInit`], returning `(HandshakeResp, initiator_static_pub, NoiseSession)`.
pub fn responder_accept(
    rs_priv: [u8; 32],
    re_priv: [u8; 32],
    init: &HandshakeInit,
    now_ms: u64,
) -> Result<(HandshakeResp, [u8; 32], NoiseSession), ProtoError> {
    run(responder_accept_paced(
        rs_priv,
        re_priv,
        init,
        now_ms,
        async || {},
    ))
}

/// [`responder_accept`] for the car; see [`initiator_start_paced`].
pub async fn responder_accept_paced(
    rs_priv: [u8; 32],
    re_priv: [u8; 32],
    init: &HandshakeInit,
    now_ms: u64,
    pause: impl AsyncFn(),
) -> Result<(HandshakeResp, [u8; 32], NoiseSession), ProtoError> {
    let rs_pub = x25519_public_from_secret(&rs_priv);
    pause().await;
    let proven = responder_open_paced(&rs_priv, &rs_pub, init, &pause).await?;
    pause().await;
    let (resp, session) = proven.answer_paced(re_priv, now_ms, &pause).await?;
    Ok((resp, proven.is_pub, session))
}

/// A [`HandshakeInit`] whose sender has proved to hold the private key of [`Self::is_pub`].
/// It can still be a copy of an earlier one.
pub struct ProvenInit {
    ie_pub: [u8; 32],
    is_pub: [u8; 32],
    rs_pub: [u8; 32],
    es: [u8; 32],
    ss: [u8; 32],
}

/// First half of [`responder_accept`], which decides whether the message is genuine. `rs_pub` is
/// the public key of `rs_priv`. A forged message costs one curve operation, or two from a sender
/// who knows `rs_pub`.
pub fn responder_open(
    rs_priv: &[u8; 32],
    rs_pub: &[u8; 32],
    init: &HandshakeInit,
) -> Result<ProvenInit, ProtoError> {
    run(responder_open_paced(rs_priv, rs_pub, init, &async || {}))
}

async fn responder_open_paced(
    rs_priv: &[u8; 32],
    rs_pub: &[u8; 32],
    init: &HandshakeInit,
    pause: &impl AsyncFn(),
) -> Result<ProvenInit, ProtoError> {
    let es = dh(rs_priv, &init.e_pub)?;
    let k1 = hash_k1(&es, &init.e_pub, rs_pub);
    let cipher = XChaCha20Poly1305::new(Key::from_slice(&k1));
    // Matches initiator's single-use `[0u8; 24]` nonce for `k1`.
    let nonce = XNonce::from([0u8; 24]);
    let ad = build_init_ad(&init.e_pub, rs_pub);

    let mut is_pub = init.encrypted_s_pub;
    cipher
        .decrypt_in_place_detached(&nonce, &ad, &mut is_pub, Tag::from_slice(&init.tag))
        .map_err(|_| ProtoError::CryptoError)?;

    pause().await;
    let ss = dh(rs_priv, &is_pub)?;

    // Verify `ss_tag` before deriving session keys or returning a session, rejecting
    // forged `HandshakeInit` frames from attackers who only know `is_pub` and `rs_pub`.
    let k_init_auth = hash_init_auth(&es, &ss, &init.e_pub, rs_pub);
    let auth_cipher = XChaCha20Poly1305::new(Key::from_slice(&k_init_auth));
    // Matches initiator's single-use `[2u8; 24]` nonce for `k_init_auth`.
    let auth_nonce = XNonce::from([2u8; 24]);
    let auth_ad = build_init_auth_ad(&init.e_pub, &init.encrypted_s_pub, &init.tag);
    let mut empty = [];
    auth_cipher
        .decrypt_in_place_detached(
            &auth_nonce,
            &auth_ad,
            &mut empty,
            Tag::from_slice(&init.ss_tag),
        )
        .map_err(|_| ProtoError::CryptoError)?;

    Ok(ProvenInit {
        ie_pub: init.e_pub,
        is_pub,
        rs_pub: *rs_pub,
        es,
        ss,
    })
}

impl ProvenInit {
    /// The static public key that the sender proved.
    pub fn is_pub(&self) -> [u8; 32] {
        self.is_pub
    }

    /// Second half of [`responder_accept`]. `re_priv` must be new and random each time.
    pub fn answer(
        &self,
        re_priv: [u8; 32],
        now_ms: u64,
    ) -> Result<(HandshakeResp, NoiseSession), ProtoError> {
        run(self.answer_paced(re_priv, now_ms, &async || {}))
    }

    async fn answer_paced(
        &self,
        re_priv: [u8; 32],
        now_ms: u64,
        pause: &impl AsyncFn(),
    ) -> Result<(HandshakeResp, NoiseSession), ProtoError> {
        let re_pub = x25519_public_from_secret(&re_priv);
        pause().await;
        let ee = dh(&re_priv, &self.ie_pub)?;
        pause().await;
        let se = dh(&re_priv, &self.is_pub)?;

        let DerivedSessionKeys {
            transcript,
            k_i2r,
            k_r2i,
            np_i2r,
            np_r2i,
            k_confirm,
        } = derive_session_keys(HandshakeMaterial {
            rs_pub: &self.rs_pub,
            ie_pub: &self.ie_pub,
            is_pub: &self.is_pub,
            re_pub: &re_pub,
            es: &self.es,
            ss: &self.ss,
            ee: &ee,
            se: &se,
        });

        let confirm_cipher = XChaCha20Poly1305::new(Key::from_slice(&k_confirm));
        // Fixed nonce `[1u8; 24]` is safe because `k_confirm` is a single-use key derived
        // from all four DH outputs (`es, ss, ee, se`) and the full transcript hash.
        let confirm_nonce = XNonce::from([1u8; 24]);
        let mut empty = [];
        let confirm_tag = confirm_cipher
            .encrypt_in_place_detached(&confirm_nonce, &transcript, &mut empty)
            .map_err(|_| ProtoError::CryptoError)?;
        let mut tag_bytes = [0u8; 16];
        tag_bytes.copy_from_slice(confirm_tag.as_slice());

        let resp = HandshakeResp {
            e_pub: re_pub,
            tag: tag_bytes,
        };
        let session = NoiseSession {
            send_key: k_r2i,
            recv_key: k_i2r,
            send_nonce_prefix: np_r2i,
            recv_nonce_prefix: np_i2r,
            send_counter: 0,
            replay_window: ReplayWindow::new(),
            created_at_ms: now_ms,
        };
        Ok((resp, session))
    }
}

/// Initiator step 2: verifies [`HandshakeResp`] and completes the [`NoiseSession`].
pub fn initiator_finish(
    state: InitiatorState,
    resp: &HandshakeResp,
    now_ms: u64,
) -> Result<NoiseSession, ProtoError> {
    run(initiator_finish_paced(state, resp, now_ms, async || {}))
}

/// [`initiator_finish`] for the car; see [`initiator_start_paced`].
pub async fn initiator_finish_paced(
    state: InitiatorState,
    resp: &HandshakeResp,
    now_ms: u64,
    pause: impl AsyncFn(),
) -> Result<NoiseSession, ProtoError> {
    let ee = dh(&state.e_priv, &resp.e_pub)?;
    pause().await;
    let se = dh(&state.s_priv, &resp.e_pub)?;

    let DerivedSessionKeys {
        transcript,
        k_i2r,
        k_r2i,
        np_i2r,
        np_r2i,
        k_confirm,
    } = derive_session_keys(HandshakeMaterial {
        rs_pub: &state.rs_pub,
        ie_pub: &state.e_pub,
        is_pub: &state.s_pub,
        re_pub: &resp.e_pub,
        es: &state.es,
        ss: &state.ss,
        ee: &ee,
        se: &se,
    });

    let confirm_cipher = XChaCha20Poly1305::new(Key::from_slice(&k_confirm));
    // Matches responder's single-use `[1u8; 24]` nonce for `k_confirm`.
    let confirm_nonce = XNonce::from([1u8; 24]);
    let mut empty = [];
    confirm_cipher
        .decrypt_in_place_detached(
            &confirm_nonce,
            &transcript,
            &mut empty,
            Tag::from_slice(&resp.tag),
        )
        .map_err(|_| ProtoError::CryptoError)?;

    Ok(NoiseSession {
        send_key: k_i2r,
        recv_key: k_r2i,
        send_nonce_prefix: np_i2r,
        recv_nonce_prefix: np_r2i,
        send_counter: 0,
        replay_window: ReplayWindow::new(),
        created_at_ms: now_ms,
    })
}

fn build_xnonce(prefix: &[u8; 16], counter: u64) -> XNonce {
    let mut n = [0u8; 24];
    n[0..16].copy_from_slice(prefix);
    n[16..24].copy_from_slice(&counter.to_le_bytes());
    XNonce::from(n)
}

impl NoiseSession {
    /// Encrypts `plaintext` with `aad` into `out`, writing:
    /// `[counter: u64 LE (8)][ciphertext (plaintext.len())][tag (16)]`.
    pub fn encrypt(
        &mut self,
        aad: &[u8],
        plaintext: &[u8],
        out: &mut [u8],
    ) -> Result<usize, ProtoError> {
        let total = plaintext
            .len()
            .checked_add(TRANSPORT_OVERHEAD)
            .ok_or(ProtoError::InvalidLength)?;
        if out.len() < total {
            return Err(ProtoError::BufferTooShort);
        }
        let counter = self.send_counter;
        self.send_counter = counter.checked_add(1).ok_or(ProtoError::CounterOverflow)?;

        out[0..8].copy_from_slice(&counter.to_le_bytes());
        out[8..8 + plaintext.len()].copy_from_slice(plaintext);

        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.send_key));
        let nonce = build_xnonce(&self.send_nonce_prefix, counter);
        let tag = cipher
            .encrypt_in_place_detached(&nonce, aad, &mut out[8..8 + plaintext.len()])
            .map_err(|_| ProtoError::CryptoError)?;

        out[8 + plaintext.len()..total].copy_from_slice(tag.as_slice());
        Ok(total)
    }

    /// Decrypts a transport frame into `out`, verifying the AEAD tag and updating the
    /// 64-packet anti-replay window only after authentication succeeds.
    pub fn decrypt(
        &mut self,
        aad: &[u8],
        frame: &[u8],
        out: &mut [u8],
    ) -> Result<usize, ProtoError> {
        if frame.len() < TRANSPORT_OVERHEAD {
            return Err(ProtoError::BufferTooShort);
        }
        let pt_len = frame.len() - TRANSPORT_OVERHEAD;
        if out.len() < pt_len {
            return Err(ProtoError::BufferTooShort);
        }

        let mut counter_bytes = [0u8; 8];
        counter_bytes.copy_from_slice(&frame[0..8]);
        let counter = u64::from_le_bytes(counter_bytes);

        // Pre-check replay window before AEAD decryption to drop obvious replays cheaply,
        // without mutating window state so forged packets cannot advance `max_seen`.
        self.replay_window.check(counter)?;

        out[..pt_len].copy_from_slice(&frame[8..8 + pt_len]);
        let tag = Tag::from_slice(&frame[8 + pt_len..]);

        let cipher = XChaCha20Poly1305::new(Key::from_slice(&self.recv_key));
        let nonce = build_xnonce(&self.recv_nonce_prefix, counter);
        cipher
            .decrypt_in_place_detached(&nonce, aad, &mut out[..pt_len], tag)
            .map_err(|_| ProtoError::CryptoError)?;

        // Commit `counter` to the replay window only after AEAD authentication succeeds.
        self.replay_window.record(counter);
        Ok(pt_len)
    }

    /// Returns `true` if the session has exceeded 24 hours or `1 << 32` sent messages.
    pub fn needs_rekey(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.created_at_ms) >= REKEY_INTERVAL_MS
            || self.send_counter >= REKEY_MSG_LIMIT
    }

    /// Returns the current monotonic send counter.
    pub const fn send_counter(&self) -> u64 {
        self.send_counter
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::*;

    #[test]
    fn the_paced_handshake_pauses_between_its_curve_operations() {
        let (device, server) = ([0x22; 32], [0x11; 32]);
        let pauses = Cell::new(0);
        let pause = async || pauses.set(pauses.get() + 1);

        let server_pub = x25519_public_from_secret(&server);
        let (init, state) =
            run(initiator_start_paced(device, [0x33; 32], server_pub, pause)).unwrap();
        assert_eq!(pauses.replace(0), 3, "four operations");

        let (resp, _, mut relay) = responder_accept(server, [0x44; 32], &init, 0).unwrap();
        let mut car = run(initiator_finish_paced(state, &resp, 0, pause)).unwrap();
        assert_eq!(pauses.get(), 1, "two operations");

        let (mut wire, mut plain) = ([0; 64], [0; 64]);
        let n = car.encrypt(&[], b"stop", &mut wire).unwrap();
        let n = relay.decrypt(&[], &wire[..n], &mut plain).unwrap();
        assert_eq!(&plain[..n], b"stop");
    }
}
