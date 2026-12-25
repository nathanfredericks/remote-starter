//! Authenticated command types and domain-separated Ed25519 signing/verification.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::errors::ProtoError;
use crate::ota::OtaManifest;

/// Domain separator for canonical command signatures.
pub const CMD_DOMAIN_SEPARATOR: &[u8] = b"RSTART-CMD-V1";

/// Commands issued by an authorized client to the vehicle controller.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Initiate a remote-start sequence that runs for `run_s` seconds (valid `60..=1800`,
    /// validated by the controller core).
    Start {
        /// Requested run duration in seconds.
        run_s: u16,
    },
    /// Stop an active remote-start session.
    Stop,
    /// Lock all vehicle doors.
    Lock,
    /// Unlock vehicle doors.
    Unlock,
    /// Request an immediate telemetry status snapshot.
    RequestStatus,
    /// Begin an over-the-air firmware update described by the signed manifest.
    OtaBegin(OtaManifest),
    /// Abort an in-progress over-the-air firmware update.
    OtaAbort,
    /// One press of the fob's panic button. Pressing again later is what stops the alarm;
    /// the module keeps no panic state.
    PanicPress,
    // Wire tag 8 (formerly `PanicOff`) is reserved and must never be reused: the module
    // cannot know whether the alarm is sounding, so there is no "off" command.
    /// Release the trunk/hatch latch.
    TrunkRelease,
    // Wire tag 10 (formerly `SetRearDefrost`) is reserved and must never be reused.
    /// Enable the local BLE GATT OTA service for direct firmware transfer.
    EnableBleOta,
    /// Extend an active remote run by `add_s` seconds (valid `60..=1800`), capped by the
    /// controller's maximum total run time.
    ExtendRun {
        /// Seconds to add to the remaining run time.
        add_s: u16,
    },
}

/// Unsigned command payload bound to a device ID, challenge nonce, and monotonic counter.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SignedCommandPayload {
    /// Unique 8-byte identifier of the target vehicle controller.
    pub device_id: [u8; 8],
    /// Single-use 16-byte challenge nonce issued by the controller to prevent replay.
    pub challenge_nonce: [u8; 16],
    /// Strictly increasing per-device command counter.
    pub monotonic_counter: u64,
    /// Action requested by the authorized client.
    pub command: Command,
}

/// Command payload paired with its 64-byte Ed25519 signature.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedCommand {
    /// Signed command payload.
    pub payload: SignedCommandPayload,
    /// Raw 64-byte Ed25519 signature over [`SignedCommandPayload::canonical_signing_bytes`].
    pub signature: [u8; 64],
}

impl SignedCommandPayload {
    /// Encodes the domain-separated canonical signing preimage into `out`,
    /// returning the populated slice.
    pub fn canonical_signing_bytes<'a>(&self, out: &'a mut [u8; 160]) -> &'a [u8] {
        let mut pos = 0;
        out[pos..pos + CMD_DOMAIN_SEPARATOR.len()].copy_from_slice(CMD_DOMAIN_SEPARATOR);
        pos += CMD_DOMAIN_SEPARATOR.len();

        out[pos..pos + 8].copy_from_slice(&self.device_id);
        pos += 8;

        out[pos..pos + 16].copy_from_slice(&self.challenge_nonce);
        pos += 16;

        out[pos..pos + 8].copy_from_slice(&self.monotonic_counter.to_le_bytes());
        pos += 8;

        match self.command {
            Command::Start { run_s } => {
                out[pos] = 0;
                pos += 1;
                out[pos..pos + 2].copy_from_slice(&run_s.to_le_bytes());
                pos += 2;
            }
            Command::Stop => {
                out[pos] = 1;
                pos += 1;
            }
            Command::Lock => {
                out[pos] = 2;
                pos += 1;
            }
            Command::Unlock => {
                out[pos] = 3;
                pos += 1;
            }
            Command::RequestStatus => {
                out[pos] = 4;
                pos += 1;
            }
            Command::OtaBegin(ref m) => {
                out[pos] = 5;
                pos += 1;
                out[pos..pos + 4].copy_from_slice(&m.firmware_version.to_le_bytes());
                pos += 4;
                out[pos..pos + 4].copy_from_slice(&m.image_size.to_le_bytes());
                pos += 4;
                out[pos..pos + 32].copy_from_slice(&m.sha256);
                pos += 32;
                out[pos..pos + 64].copy_from_slice(&m.signature);
                pos += 64;
            }
            Command::OtaAbort => {
                out[pos] = 6;
                pos += 1;
            }
            Command::PanicPress => {
                out[pos] = 7;
                pos += 1;
            }
            Command::TrunkRelease => {
                out[pos] = 9;
                pos += 1;
            }
            Command::EnableBleOta => {
                out[pos] = 11;
                pos += 1;
            }
            Command::ExtendRun { add_s } => {
                out[pos] = 12;
                pos += 1;
                out[pos..pos + 2].copy_from_slice(&add_s.to_le_bytes());
                pos += 2;
            }
        }

        &out[..pos]
    }

    /// Signs this payload with `signing_key`, returning an [`AuthenticatedCommand`].
    pub fn sign(self, signing_key: &SigningKey) -> AuthenticatedCommand {
        sign_command(self, signing_key)
    }
}

impl AuthenticatedCommand {
    /// Verifies this command's Ed25519 signature strictly against `verifying_key`.
    pub fn verify(&self, verifying_key: &VerifyingKey) -> Result<(), ProtoError> {
        verify_command(self, verifying_key)
    }
}

/// Signs a [`SignedCommandPayload`] using domain-separated [`CMD_DOMAIN_SEPARATOR`] Ed25519.
pub fn sign_command(
    payload: SignedCommandPayload,
    signing_key: &SigningKey,
) -> AuthenticatedCommand {
    let mut buf = [0u8; 160];
    let msg = payload.canonical_signing_bytes(&mut buf);
    let sig = signing_key.sign(msg);
    AuthenticatedCommand {
        payload,
        signature: sig.to_bytes(),
    }
}

/// Strictly verifies an [`AuthenticatedCommand`] against `verifying_key`.
pub fn verify_command(
    cmd: &AuthenticatedCommand,
    verifying_key: &VerifyingKey,
) -> Result<(), ProtoError> {
    let mut buf = [0u8; 160];
    let msg = cmd.payload.canonical_signing_bytes(&mut buf);
    let sig = Signature::from_bytes(&cmd.signature);
    // Use `verify_strict` rather than `verify` to reject non-canonical S scalars
    // and small-order R/A points, preventing Ed25519 signature malleability.
    verifying_key
        .verify_strict(msg, &sig)
        .map_err(|_| ProtoError::InvalidSignature)
}
