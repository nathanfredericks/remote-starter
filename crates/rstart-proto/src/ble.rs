//! BLE GATT UUID constants and zero-allocation ATT fragmenter/reassembler.

use crate::errors::ProtoError;

/// 128-bit BLE GATT Service UUID for local BLE OTA (`a7e40001-8c3b-4d92-b61e-9f01d2c4e800`).
pub const BLE_OTA_SERVICE_UUID: [u8; 16] = [
    0xa7, 0xe4, 0x00, 0x01, 0x8c, 0x3b, 0x4d, 0x92, 0xb6, 0x1e, 0x9f, 0x01, 0xd2, 0xc4, 0xe8, 0x00,
];

/// 128-bit BLE GATT TX Characteristic UUID (central -> peripheral write, `a7e40002-8c3b-4d92-b61e-9f01d2c4e800`).
pub const BLE_OTA_TX_CHAR_UUID: [u8; 16] = [
    0xa7, 0xe4, 0x00, 0x02, 0x8c, 0x3b, 0x4d, 0x92, 0xb6, 0x1e, 0x9f, 0x01, 0xd2, 0xc4, 0xe8, 0x00,
];

/// 128-bit BLE GATT RX Characteristic UUID (peripheral -> central notify, `a7e40003-8c3b-4d92-b61e-9f01d2c4e800`).
pub const BLE_OTA_RX_CHAR_UUID: [u8; 16] = [
    0xa7, 0xe4, 0x00, 0x03, 0x8c, 0x3b, 0x4d, 0x92, 0xb6, 0x1e, 0x9f, 0x01, 0xd2, 0xc4, 0xe8, 0x00,
];

/// Length in bytes of the BLE fragment header: `[flags_seq, frame_id, total_len_lo, total_len_hi]`.
pub const BLE_FRAG_HEADER_LEN: usize = 4;

/// Default maximum ATT payload size in bytes.
pub const DEFAULT_BLE_ATT_PAYLOAD: usize = 180;

/// Maximum supported BLE ATT payload size in bytes (BLE 4.2/5.x extended MTU cap).
pub const MAX_BLE_ATT_PAYLOAD: usize = 512;

/// Flag bit indicating the first fragment of a frame (`seq == 0`).
pub const BIT_START: u8 = 0x80;

/// Flag bit indicating the final fragment of a frame.
pub const BIT_END: u8 = 0x40;

/// Mask for the 6-bit fragment sequence number (`0..=63`, capping frames at 64 fragments).
pub const SEQ_MASK: u8 = 0x3F;

/// Zero-allocation BLE ATT fragmenter.
#[derive(Copy, Clone, Debug)]
pub struct BleFragmenter<'a> {
    frame: &'a [u8],
    frame_id: u8,
    chunk_cap: usize,
    offset: usize,
    seq: u8,
    done: bool,
}

impl<'a> BleFragmenter<'a> {
    /// Creates a new fragmenter for `frame` using `max_att_payload` (must be `>= 5`).
    pub fn new(frame: &'a [u8], frame_id: u8, max_att_payload: usize) -> Result<Self, ProtoError> {
        if max_att_payload < BLE_FRAG_HEADER_LEN + 1 {
            return Err(ProtoError::InvalidLength);
        }
        if frame.len() > usize::from(u16::MAX) {
            return Err(ProtoError::InvalidLength);
        }
        let chunk_cap = max_att_payload - BLE_FRAG_HEADER_LEN;
        let num_frags = if frame.is_empty() {
            1
        } else {
            frame.len().div_ceil(chunk_cap)
        };
        // Enforce the 6-bit sequence cap (seq 0..=63 => at most 64 fragments per frame)
        // so sequence numbers never wrap and alias earlier fragments.
        if num_frags > usize::from(SEQ_MASK) + 1 {
            return Err(ProtoError::InvalidLength);
        }

        Ok(Self {
            frame,
            frame_id,
            chunk_cap,
            offset: 0,
            seq: 0,
            done: false,
        })
    }

    /// Writes the next fragment into `out` and returns its total byte length,
    /// or `None` when all fragments have been emitted (or `out` is too small).
    pub fn next_fragment(&mut self, out: &mut [u8]) -> Option<usize> {
        if self.done {
            return None;
        }

        let remaining = self.frame.len().saturating_sub(self.offset);
        let chunk_len = remaining.min(self.chunk_cap);
        let total_frag_len = BLE_FRAG_HEADER_LEN + chunk_len;
        if out.len() < total_frag_len {
            return None;
        }

        let is_start = self.seq == 0;
        let is_end = self.offset + chunk_len >= self.frame.len();
        let mut flags_seq = self.seq & SEQ_MASK;
        if is_start {
            flags_seq |= BIT_START;
        }
        if is_end {
            flags_seq |= BIT_END;
        }

        let total_len_bytes = (self.frame.len() as u16).to_le_bytes();
        out[0] = flags_seq;
        out[1] = self.frame_id;
        out[2] = total_len_bytes[0];
        out[3] = total_len_bytes[1];
        out[BLE_FRAG_HEADER_LEN..total_frag_len]
            .copy_from_slice(&self.frame[self.offset..self.offset + chunk_len]);

        self.offset += chunk_len;
        self.seq = self.seq.wrapping_add(1);
        if is_end {
            self.done = true;
        }

        Some(total_frag_len)
    }
}

/// Zero-allocation BLE ATT frame reassembler with fixed `MAX_FRAME` capacity.
#[derive(Clone, Debug)]
pub struct BleReassembler<const MAX_FRAME: usize> {
    buf: [u8; MAX_FRAME],
    expected_len: usize,
    received: usize,
    frame_id: u8,
    next_seq: u8,
    active: bool,
}

impl<const MAX_FRAME: usize> Default for BleReassembler<MAX_FRAME> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_FRAME: usize> BleReassembler<MAX_FRAME> {
    /// Creates an idle reassembler.
    pub const fn new() -> Self {
        Self {
            buf: [0u8; MAX_FRAME],
            expected_len: 0,
            received: 0,
            frame_id: 0,
            next_seq: 0,
            active: false,
        }
    }

    /// Resets any in-progress reassembly state.
    pub fn reset(&mut self) {
        self.expected_len = 0;
        self.received = 0;
        self.frame_id = 0;
        self.next_seq = 0;
        self.active = false;
    }

    /// Pushes a single BLE fragment into the reassembler.
    ///
    /// Any malformed, oversized, or out-of-sequence fragment triggers a fail-closed
    /// [`Self::reset`] so partial corrupted state can never be stitched into a
    /// subsequent frame.
    ///
    /// Returns:
    /// - `Ok(Some(frame))` when the final fragment completes a valid frame.
    /// - `Ok(None)` when the fragment was accepted and more fragments are expected.
    /// - `Err(_)` on malformed, oversized, or out-of-sequence fragments (after resetting state).
    pub fn push(&mut self, frag: &[u8]) -> Result<Option<&[u8]>, ProtoError> {
        // Fail-closed: any framing error immediately resets reassembly state.
        if frag.len() < BLE_FRAG_HEADER_LEN {
            self.reset();
            return Err(ProtoError::BufferTooShort);
        }

        let flags_seq = frag[0];
        let frame_id = frag[1];
        let total_len = usize::from(u16::from_le_bytes([frag[2], frag[3]]));
        let payload = &frag[BLE_FRAG_HEADER_LEN..];

        let is_start = (flags_seq & BIT_START) != 0;
        let is_end = (flags_seq & BIT_END) != 0;
        let seq = flags_seq & SEQ_MASK;

        if total_len > MAX_FRAME {
            self.reset();
            return Err(ProtoError::InvalidLength);
        }

        if is_start {
            if seq != 0 || payload.len() > total_len {
                self.reset();
                return Err(ProtoError::InvalidLength);
            }
            self.buf[..payload.len()].copy_from_slice(payload);
            self.expected_len = total_len;
            self.received = payload.len();
            self.frame_id = frame_id;
            self.next_seq = 1;
            self.active = true;
        } else {
            if !self.active
                || frame_id != self.frame_id
                || total_len != self.expected_len
                || seq != self.next_seq
            {
                self.reset();
                return Err(ProtoError::InvalidLength);
            }
            let Some(new_received) = self.received.checked_add(payload.len()) else {
                self.reset();
                return Err(ProtoError::InvalidLength);
            };
            if new_received > self.expected_len {
                self.reset();
                return Err(ProtoError::InvalidLength);
            }
            self.buf[self.received..new_received].copy_from_slice(payload);
            self.received = new_received;
            self.next_seq = self.next_seq.wrapping_add(1);
        }

        if is_end {
            self.active = false;
            if self.received != self.expected_len {
                self.reset();
                return Err(ProtoError::InvalidLength);
            }
            Ok(Some(&self.buf[..self.received]))
        } else {
            // Reject empty non-final fragments, premature length exhaustion, or
            // overflow past the 6-bit sequence cap (`SEQ_MASK` = 63).
            if payload.is_empty() || self.received >= self.expected_len || self.next_seq > SEQ_MASK
            {
                self.reset();
                return Err(ProtoError::InvalidLength);
            }
            Ok(None)
        }
    }
}
