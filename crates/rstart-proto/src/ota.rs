//! Over-the-air (OTA) update manifest signing/verification and chunk transfer types.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::errors::ProtoError;

/// A board that the firmware runs on. Each takes only updates that were signed for it, because the
/// image of another board would drive the wrong pins.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OtaBoard {
    /// LilyGo T-SIM7080G-S3.
    LilyGo,
    /// Waveshare ESP32-S3-SIM7670G-4G.
    Waveshare,
}

impl OtaBoard {
    pub const ALL: [Self; 2] = [Self::LilyGo, Self::Waveshare];

    /// Text inside every firmware image for this board, and in no other.
    pub const fn marker(self) -> &'static str {
        match self {
            Self::LilyGo => "RSTART-BOARD:lilygo",
            Self::Waveshare => "RSTART-BOARD:waveshare",
        }
    }

    /// What the signed bytes of a manifest for this board begin with.
    const fn signing_prefix(self) -> &'static [u8; SIGNING_PREFIX_LEN] {
        match self {
            Self::LilyGo => b"RSTART-OTA-V1",
            Self::Waveshare => b"RSTART-OTA-W1",
        }
    }
}

const SIGNING_PREFIX_LEN: usize = 13;

/// Length in bytes of the canonical OTA manifest signing preimage.
pub const OTA_SIGNING_PREIMAGE_LEN: usize = SIGNING_PREFIX_LEN + 4 + 4 + 32;

/// Maximum payload length of a single OTA firmware chunk response.
pub const OTA_CHUNK_MAX_LEN: usize = 512;

/// Text inside every firmware image of the car build, and in no other. The version is the same
/// in all of them, so nothing else tells them apart.
pub const CAR_BUILD_MARKER: &str = "RSTART-BUILD:car";

/// Signed firmware update manifest.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OtaManifest {
    /// Monotonically increasing firmware version number.
    pub firmware_version: u32,
    /// Total size of the firmware binary image in bytes.
    pub image_size: u32,
    /// SHA-256 digest of the complete firmware image.
    pub sha256: [u8; 32],
    /// Ed25519 signature over [`OtaManifest::canonical_signing_bytes`].
    pub signature: [u8; 64],
}

impl OtaManifest {
    /// Serializes the canonical signing preimage:
    /// `prefix of the board || firmware_version_le || image_size_le || sha256`.
    pub fn canonical_signing_bytes(
        board: OtaBoard,
        firmware_version: u32,
        image_size: u32,
        sha256: &[u8; 32],
    ) -> [u8; OTA_SIGNING_PREIMAGE_LEN] {
        let mut buf = [0u8; OTA_SIGNING_PREIMAGE_LEN];
        let mut pos = SIGNING_PREFIX_LEN;
        buf[..pos].copy_from_slice(board.signing_prefix());
        buf[pos..pos + 4].copy_from_slice(&firmware_version.to_le_bytes());
        pos += 4;
        buf[pos..pos + 4].copy_from_slice(&image_size.to_le_bytes());
        pos += 4;
        buf[pos..pos + 32].copy_from_slice(sha256);
        buf
    }

    /// Creates and signs a new [`OtaManifest`] for an image of `board` using `signing_key`.
    pub fn sign(
        board: OtaBoard,
        firmware_version: u32,
        image_size: u32,
        sha256: [u8; 32],
        signing_key: &SigningKey,
    ) -> Self {
        let msg = Self::canonical_signing_bytes(board, firmware_version, image_size, &sha256);
        let sig = signing_key.sign(&msg);
        Self {
            firmware_version,
            image_size,
            sha256,
            signature: sig.to_bytes(),
        }
    }

    /// Verifies strictly that `verifying_key` signed the manifest, and for `board`.
    pub fn verify(&self, board: OtaBoard, verifying_key: &VerifyingKey) -> Result<(), ProtoError> {
        let msg = Self::canonical_signing_bytes(
            board,
            self.firmware_version,
            self.image_size,
            &self.sha256,
        );
        let sig = Signature::from_bytes(&self.signature);
        // Use `verify_strict` to reject malleable signatures and small-order points.
        verifying_key
            .verify_strict(&msg, &sig)
            .map_err(|_| ProtoError::InvalidSignature)
    }
}

/// Request from the vehicle controller for a firmware image chunk.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OtaChunkReq {
    /// Firmware version being downloaded.
    pub version: u32,
    /// Byte offset into the firmware image.
    pub offset: u32,
    /// Requested chunk length in bytes (must be `<= OTA_CHUNK_MAX_LEN`).
    pub len: u16,
}

/// Response carrying up to [`OTA_CHUNK_MAX_LEN`] bytes of firmware image data.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OtaChunkResp {
    /// Firmware version of the image being served.
    pub version: u32,
    /// Byte offset into the firmware image.
    pub offset: u32,
    /// Number of valid firmware bytes in `data` (must be `<= OTA_CHUNK_MAX_LEN`).
    pub len: u16,
    /// Fixed-size buffer holding the chunk bytes in `data[..len]`.
    pub data: [u8; OTA_CHUNK_MAX_LEN],
}

impl OtaChunkResp {
    /// Returns the valid slice of firmware bytes (`&self.data[..self.len]`).
    pub fn data_slice(&self) -> &[u8] {
        let n = usize::from(self.len).min(OTA_CHUNK_MAX_LEN);
        &self.data[..n]
    }
}
