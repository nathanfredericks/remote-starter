//! A/B update storage: the image slots and the `otadata` record that selects one of them.
//!
//! # ESP-IDF `otadata`
//! The `otadata` partition (`0x0000_D000..0x0000_F000`) holds two redundant 4 KiB sectors. Each
//! starts with a 32-byte `esp_ota_select_entry_t`:
//! - `0..4`   (`u32` LE): `ota_seq` (`0xFFFF_FFFF` = erased).
//! - `4..24`  (`[u8; 20]`): `seq_label`, unused (`0xFF`).
//! - `24..28` (`u32` LE): `ota_state` (`NEW` 0, `PENDING_VERIFY` 1, `VALID` 2, `INVALID` 3,
//!   `ABORTED` 4, `UNDEFINED` `0xFFFF_FFFF`).
//! - `28..32` (`u32` LE): `crc` = `esp_rom_crc32_le(UINT32_MAX, &ota_seq, 4)`.
//!
//! The sectors are NOT tied to `ota_0`/`ota_1`. The bootloader takes the valid entry with the
//! highest `ota_seq` (valid: `ota_seq != 0xFFFF_FFFF`, state not `INVALID`/`ABORTED`, CRC
//! matches; on a tie sector 0 wins) and boots app slot `(ota_seq - 1) % 2`. A new selection is
//! written to the *other* sector so the active entry survives a power cut mid-write. The maths
//! lives in the pure [`otadata`] module (ESP-IDF `bootloader_common_loader.c`,
//! `esp_ota_ops.c`).

use core::ops::Range;

use embedded_storage::nor_flash::NorFlash;
use rstart_core::{BootRecord, HalError, OtaStorage};
use rstart_proto::OTA_CHUNK_MAX_LEN;

use crate::partitions;

/// NOR flash erase sector size (4 KiB).
const FLASH_SECTOR_SIZE: u32 = 4096;

/// Pure ESP-IDF `otadata` maths: CRC, entry encode/decode, active-entry selection and the
/// next-sequence rule, matching ESP-IDF `bootloader_common_loader.c` and `esp_ota_ops.c`.
#[allow(dead_code)]
pub mod otadata {
    /// Size of one `esp_ota_select_entry_t`.
    pub const ENTRY_LEN: usize = 32;
    /// Number of OTA app slots in `partitions.csv`.
    pub const SLOT_COUNT: u32 = 2;

    /// `ESP_OTA_IMG_NEW`.
    pub const STATE_NEW: u32 = 0;
    /// `ESP_OTA_IMG_PENDING_VERIFY`.
    pub const STATE_PENDING_VERIFY: u32 = 1;
    /// `ESP_OTA_IMG_VALID`.
    pub const STATE_VALID: u32 = 2;
    /// `ESP_OTA_IMG_INVALID`.
    pub const STATE_INVALID: u32 = 3;
    /// `ESP_OTA_IMG_ABORTED`.
    pub const STATE_ABORTED: u32 = 4;
    /// `ESP_OTA_IMG_UNDEFINED`.
    pub const STATE_UNDEFINED: u32 = u32::MAX;

    /// `esp_rom_crc32_le(UINT32_MAX, &ota_seq, 4)`: reflected CRC-32 (poly `0xEDB8_8320`) with
    /// a ZERO starting register and a final inversion. This is NOT the standard CRC-32
    /// (`crc32fast::hash`), which starts the register at `0xFFFF_FFFF`.
    pub const fn seq_crc(seq: u32) -> u32 {
        let bytes = seq.to_le_bytes();
        let mut crc: u32 = 0;
        let mut i = 0;
        while i < 4 {
            crc ^= bytes[i] as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
                bit += 1;
            }
            i += 1;
        }
        !crc
    }

    /// A decoded `otadata` entry that the bootloader would accept.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub struct Entry {
        /// `ota_seq`.
        pub seq: u32,
        /// `ota_state`.
        pub state: u32,
    }

    /// Encodes an entry: `ota_seq`, label `0xFF`, `ota_state`, CRC.
    pub fn encode(seq: u32, state: u32) -> [u8; ENTRY_LEN] {
        let mut raw = [0xFFu8; ENTRY_LEN];
        raw[0..4].copy_from_slice(&seq.to_le_bytes());
        raw[24..28].copy_from_slice(&state.to_le_bytes());
        raw[28..32].copy_from_slice(&seq_crc(seq).to_le_bytes());
        raw
    }

    /// Counts one more boot in an entry and returns the new count. Each boot clears a byte of the
    /// label, which needs no erase, is not covered by the CRC and means nothing to the bootloader.
    pub fn count_boot(raw: &mut [u8; ENTRY_LEN]) -> u8 {
        let label = &mut raw[4..24];
        let counted = label.iter().filter(|b| **b != 0xFF).count();
        if let Some(byte) = label.get_mut(counted) {
            *byte = 0;
        }
        counted as u8 + 1
    }

    /// `bootloader_common_ota_select_valid`: `Some` only if `ota_seq != 0xFFFF_FFFF`, the
    /// state is not `INVALID`/`ABORTED`, and the CRC matches.
    pub fn decode(raw: &[u8; ENTRY_LEN]) -> Option<Entry> {
        let seq = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let state = u32::from_le_bytes([raw[24], raw[25], raw[26], raw[27]]);
        let crc = u32::from_le_bytes([raw[28], raw[29], raw[30], raw[31]]);
        if seq == u32::MAX || state == STATE_INVALID || state == STATE_ABORTED {
            return None;
        }
        (crc == seq_crc(seq)).then_some(Entry { seq, state })
    }

    /// `bootloader_common_get_active_otadata`: index of the sector the bootloader uses.
    /// Both valid: the higher `ota_seq`, sector 0 on a tie.
    pub fn active(entries: &[Option<Entry>; 2]) -> Option<(usize, Entry)> {
        match (entries[0], entries[1]) {
            (Some(a), Some(b)) => Some(if a.seq >= b.seq { (0, a) } else { (1, b) }),
            (Some(a), None) => Some((0, a)),
            (None, Some(b)) => Some((1, b)),
            (None, None) => None,
        }
    }

    /// App slot index booted for `seq`: `(ota_seq - 1) % SLOT_COUNT` in `u32` arithmetic.
    pub const fn slot_of_seq(seq: u32) -> u32 {
        seq.wrapping_sub(1) % SLOT_COUNT
    }

    /// App slot the bootloader boots for these entries; slot 0 when none is valid (no
    /// factory partition, so the bootloader falls back to `ota_0`).
    pub fn boot_slot(entries: &[Option<Entry>; 2]) -> u32 {
        active(entries).map_or(0, |(_, e)| slot_of_seq(e.seq))
    }

    /// Smallest sequence number above `active_seq` that selects `target`, or `target + 1`
    /// when there is no valid entry. `None` on `u32` overflow.
    pub fn next_seq_for(active_seq: Option<u32>, target: u32) -> Option<u32> {
        let Some(base) = active_seq else {
            return Some(target + 1);
        };
        let mut n = base.checked_add(1)?;
        while slot_of_seq(n) != target {
            n = n.checked_add(1)?;
        }
        (n != u32::MAX).then_some(n)
    }

    /// One planned `otadata` sector rewrite (erase the sector, then write `entry`).
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub struct SectorWrite {
        /// Sector index within `otadata` (0 or 1).
        pub sector: usize,
        /// The 32-byte entry to write at the start of that sector.
        pub entry: [u8; ENTRY_LEN],
    }

    /// `esp_rewrite_ota_data`: select app slot `target` with `state`.
    ///
    /// If the active entry already selects `target`, it is rewritten in place with the same
    /// `ota_seq`; otherwise the other sector gets the next sequence number for `target`, so
    /// the active entry survives a power cut. With no valid entry, sector 0 gets `target + 1`.
    pub fn plan_select(
        entries: &[Option<Entry>; 2],
        target: u32,
        state: u32,
    ) -> Option<SectorWrite> {
        if target >= SLOT_COUNT {
            return None;
        }
        match active(entries) {
            None => Some(SectorWrite {
                sector: 0,
                entry: encode(next_seq_for(None, target)?, state),
            }),
            Some((sector, e)) if slot_of_seq(e.seq) == target => Some(SectorWrite {
                sector,
                entry: encode(e.seq, state),
            }),
            Some((sector, e)) => Some(SectorWrite {
                sector: 1 - sector,
                entry: encode(next_seq_for(Some(e.seq), target)?, state),
            }),
        }
    }

    /// `true` for an entry still awaiting confirmation: `NEW` (a bootloader without rollback
    /// support leaves it as written) or `PENDING_VERIFY` (a rollback-enabled bootloader turns
    /// `NEW` into this on the first boot).
    pub const fn is_pending(entry: &Entry) -> bool {
        matches!(entry.state, STATE_NEW | STATE_PENDING_VERIFY)
    }
}

/// Pure ESP app image header and size checks.
pub mod app_image {
    /// `esp_image_header_t` length.
    pub const HEADER_LEN: usize = 24;
    /// `ESP_IMAGE_HEADER_MAGIC`.
    pub const MAGIC: u8 = 0xE9;
    /// `ESP_CHIP_ID_ESP32S3`, `u16` LE at header offset 12.
    pub const CHIP_ID_ESP32S3: u16 = 0x0009;
    /// `ESP_IMAGE_MAX_SEGMENTS`.
    pub const MAX_SEGMENTS: u8 = 16;
    /// Smallest image accepted. A real firmware image is tens of KiB; this only rejects
    /// obviously truncated or bogus manifests.
    pub const MIN_IMAGE_SIZE: u32 = 4096;

    /// Declared image size fits the slot and is not implausibly small.
    pub const fn size_ok(size: u32, slot_size: u32) -> bool {
        size >= MIN_IMAGE_SIZE && size <= slot_size
    }

    /// Header magic, segment count `1..=16`, and chip id ESP32-S3.
    pub fn header_ok(h: &[u8; HEADER_LEN]) -> bool {
        h[0] == MAGIC
            && (1..=MAX_SEGMENTS).contains(&h[1])
            && u16::from_le_bytes([h[12], h[13]]) == CHIP_ID_ESP32S3
    }
}

/// Sequential slot writer with just-in-time sector erase.
#[allow(dead_code)]
pub mod slot_writer {
    use embedded_storage::nor_flash::NorFlash;

    const SECTOR: u32 = 4096;
    const WORD: u32 = 4;

    /// Writer error.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum WriteError<E> {
        /// Underlying flash error.
        Flash(E),
        /// Chunk offset is not the next expected offset, or no transfer is open.
        OutOfOrder,
        /// Chunk would extend past the declared image size.
        OutOfRange,
    }

    #[repr(C, align(4))]
    struct Bounce([u8; 256]);

    /// State of one transfer into one slot. Every [`SlotWriter::begin`] starts with nothing
    /// erased, so a restarted transfer re-erases each sector before writing it.
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub struct SlotWriter {
        base: u32,
        size: u32,
        erased_end: u32,
        written_end: u32,
    }

    impl SlotWriter {
        /// No transfer open: every write fails with [`WriteError::OutOfOrder`].
        pub const fn idle() -> Self {
            Self {
                base: 0,
                size: 0,
                erased_end: 0,
                written_end: 0,
            }
        }

        /// Opens a transfer of `size` bytes into the sector-aligned slot at `base` of
        /// `capacity` bytes. Erases nothing.
        pub fn begin(base: u32, capacity: u32, size: u32) -> Option<Self> {
            if base % SECTOR != 0 || size == 0 || size > capacity {
                return None;
            }
            base.checked_add(capacity)?;
            Some(Self {
                base,
                size,
                erased_end: 0,
                written_end: 0,
            })
        }

        /// Bytes written so far.
        pub const fn written(&self) -> u32 {
            self.written_end
        }

        /// Bytes from the slot start that are erased in this transfer (sector multiple).
        pub const fn erased(&self) -> u32 {
            self.erased_end
        }

        /// `true` once all declared bytes are written.
        pub const fn is_complete(&self) -> bool {
            self.size != 0 && self.written_end == self.size
        }

        fn check<E>(&self, offset: u32, len: usize) -> Result<u32, WriteError<E>> {
            if self.size == 0 || offset != self.written_end {
                return Err(WriteError::OutOfOrder);
            }
            let len = u32::try_from(len).map_err(|_| WriteError::OutOfRange)?;
            let end = offset.checked_add(len).ok_or(WriteError::OutOfRange)?;
            if end > self.size {
                return Err(WriteError::OutOfRange);
            }
            Ok(end)
        }

        /// Erases, one 4 KiB sector per flash call, every not-yet-erased sector the chunk
        /// `offset..offset + len` touches. Returns the number of sectors erased (0, 1, or 2
        /// for chunks up to 4 KiB). Call [`Self::program`] with the same chunk afterwards.
        pub fn erase_ahead<F: NorFlash>(
            &mut self,
            flash: &mut F,
            offset: u32,
            len: usize,
        ) -> Result<u32, WriteError<F::Error>> {
            let end = self.check(offset, len)?;
            let need = end.div_ceil(SECTOR) * SECTOR;
            let mut n = 0;
            while self.erased_end < need {
                let from = self.base + self.erased_end;
                flash
                    .erase(from, from + SECTOR)
                    .map_err(WriteError::Flash)?;
                self.erased_end += SECTOR;
                n += 1;
            }
            Ok(n)
        }

        /// Programs the chunk at `offset` (must follow [`Self::erase_ahead`] for that chunk).
        /// Any offset and length are accepted: partial words are padded with `0xFF`, which
        /// leaves the neighbouring bytes of an already-programmed word unchanged on NOR flash.
        pub fn program<F: NorFlash>(
            &mut self,
            flash: &mut F,
            offset: u32,
            data: &[u8],
        ) -> Result<(), WriteError<F::Error>> {
            let end = self.check(offset, data.len())?;
            if end > self.erased_end {
                return Err(WriteError::OutOfOrder);
            }
            write_padded(flash, self.base + offset, data).map_err(WriteError::Flash)?;
            self.written_end = end;
            Ok(())
        }
    }

    /// Writes `data` at any `addr` through a word-aligned 256-byte bounce buffer (avoids
    /// `esp-storage`'s 4 KiB stack fallback for unaligned slices). Requires `WRITE_SIZE <= 4`.
    pub fn write_padded<F: NorFlash>(
        flash: &mut F,
        addr: u32,
        data: &[u8],
    ) -> Result<(), F::Error> {
        debug_assert!(F::WRITE_SIZE as u32 <= WORD && WORD % F::WRITE_SIZE as u32 == 0);
        let mut buf = Bounce([0xFF; 256]);
        let mut addr = addr;
        let mut data = data;

        // Leading partial word.
        let lead = addr % WORD;
        if lead != 0 && !data.is_empty() {
            let n = ((WORD - lead) as usize).min(data.len());
            let mut w = [0xFFu8; WORD as usize];
            w[lead as usize..lead as usize + n].copy_from_slice(&data[..n]);
            buf.0[..WORD as usize].copy_from_slice(&w);
            flash.write(addr - lead, &buf.0[..WORD as usize])?;
            addr += n as u32;
            data = &data[n..];
        }

        // Whole words, up to 256 bytes per call.
        let whole = data.len() - data.len() % WORD as usize;
        let (body, tail) = data.split_at(whole);
        for chunk in body.chunks(buf.0.len()) {
            buf.0[..chunk.len()].copy_from_slice(chunk);
            flash.write(addr, &buf.0[..chunk.len()])?;
            addr += chunk.len() as u32;
        }

        // Trailing partial word.
        if !tail.is_empty() {
            let mut w = [0xFFu8; WORD as usize];
            w[..tail.len()].copy_from_slice(tail);
            buf.0[..WORD as usize].copy_from_slice(&w);
            flash.write(addr, &buf.0[..WORD as usize])?;
        }
        Ok(())
    }
}

use otadata::{Entry, SectorWrite};
use slot_writer::SlotWriter;

/// Active OTA application slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OtaSlot {
    /// Primary application partition (`ota_0` at `0x0003_0000`).
    Ota0,
    /// Secondary application partition (`ota_1` at `0x001B_0000`).
    Ota1,
}

impl OtaSlot {
    /// Returns the flash byte address range for this OTA slot.
    pub const fn range(self) -> Range<u32> {
        match self {
            Self::Ota0 => partitions::OTA_0,
            Self::Ota1 => partitions::OTA_1,
        }
    }

    /// Returns the opposite (inactive) OTA slot used as the staging target for updates.
    pub const fn inactive(self) -> Self {
        match self {
            Self::Ota0 => Self::Ota1,
            Self::Ota1 => Self::Ota0,
        }
    }

    /// The slot that holds the flash address `addr`.
    pub fn containing(addr: u32) -> Option<Self> {
        [Self::Ota0, Self::Ota1]
            .into_iter()
            .find(|slot| slot.range().contains(&addr))
    }

    /// App slot index as used by `otadata` (`(ota_seq - 1) % 2`).
    pub const fn index(self) -> u32 {
        match self {
            Self::Ota0 => 0,
            Self::Ota1 => 1,
        }
    }
}

#[repr(C, align(4))]
struct Aligned<const N: usize>([u8; N]);

fn read_entries<F: NorFlash>(flash: &mut F) -> Result<[Option<Entry>; 2], HalError> {
    let mut out = [None, None];
    for (i, slot) in out.iter_mut().enumerate() {
        let mut buf = Aligned([0; 32]);
        flash
            .read(
                partitions::OTADATA.start + i as u32 * FLASH_SECTOR_SIZE,
                &mut buf.0,
            )
            .map_err(|_| HalError::StorageError)?;
        *slot = otadata::decode(&buf.0);
    }
    Ok(out)
}

/// Dual-slot A/B OTA flash storage. Buffers handed to the flash are word-aligned, as the ROM
/// routines require.
///
/// `begin` erases nothing; `write_chunk` erases each 4 KiB sector of the target slot just
/// before the first write that touches it (one sector-erase call each, so the longest single
/// blocking flash operation is one sector erase), then yields to the executor.
pub struct EspOtaStorage<F> {
    flash: F,
    /// `None` when it could not be found out: every write is then refused.
    running_slot: Option<OtaSlot>,
    writer: SlotWriter,
}

impl<F: NorFlash> EspOtaStorage<F> {
    /// Creates a new OTA storage wrapper for the currently executing `running_slot`. Do not
    /// guess it from `otadata`: the bootloader starts the other slot when the selected image is
    /// damaged, and leaves `otadata` as it is.
    pub fn new(flash: F, running_slot: Option<OtaSlot>) -> Self {
        Self {
            flash,
            running_slot,
            writer: SlotWriter::idle(),
        }
    }

    fn running(&self) -> Result<OtaSlot, HalError> {
        self.running_slot.ok_or(HalError::Unsupported)
    }

    /// Selects `slot` for the next boot, marked with `state`.
    fn select(&mut self, slot: OtaSlot, state: u32) -> Result<(), HalError> {
        let entries = read_entries(&mut self.flash)?;
        let w =
            otadata::plan_select(&entries, slot.index(), state).ok_or(HalError::StorageError)?;
        self.write_otadata(w)
    }

    fn write_otadata(&mut self, w: SectorWrite) -> Result<(), HalError> {
        let start = partitions::OTADATA.start + w.sector as u32 * FLASH_SECTOR_SIZE;
        self.flash
            .erase(start, start + FLASH_SECTOR_SIZE)
            .map_err(|_| HalError::StorageError)?;
        let buf = Aligned(w.entry);
        self.flash
            .write(start, &buf.0)
            .map_err(|_| HalError::StorageError)?;
        // Read back: a torn or failed write must not be reported as staged.
        let mut check = Aligned([0; 32]);
        self.flash
            .read(start, &mut check.0)
            .map_err(|_| HalError::StorageError)?;
        if check.0 != w.entry {
            return Err(HalError::StorageError);
        }
        Ok(())
    }

    /// Counts this boot in the active entry. A count that cannot be saved is not an error: the
    /// confirmation window still applies.
    fn count_boot(&mut self, sector: usize) -> Result<u8, HalError> {
        let start = partitions::OTADATA.start + sector as u32 * FLASH_SECTOR_SIZE;
        let mut raw = Aligned([0; 32]);
        self.flash
            .read(start, &mut raw.0)
            .map_err(|_| HalError::StorageError)?;
        let boots = otadata::count_boot(&mut raw.0);
        let _ = self.flash.write(start, &raw.0);
        Ok(boots)
    }

    fn slot_header_ok(&mut self, slot: OtaSlot) -> Result<bool, HalError> {
        let mut buf = Aligned([0; 32]);
        self.flash
            .read(slot.range().start, &mut buf.0)
            .map_err(|_| HalError::StorageError)?;
        let mut h = [0u8; app_image::HEADER_LEN];
        h.copy_from_slice(&buf.0[..app_image::HEADER_LEN]);
        Ok(app_image::header_ok(&h))
    }
}

impl<F: NorFlash> OtaStorage for EspOtaStorage<F> {
    async fn begin(&mut self, image_size: u32) -> Result<(), HalError> {
        self.writer = SlotWriter::idle();
        if !app_image::size_ok(image_size, partitions::OTA_SLOT_SIZE) {
            return Err(HalError::StorageError);
        }
        let target = self.running()?.inactive();

        // An image staged earlier but not yet booted is about to be overwritten: point
        // `otadata` back at the running slot first so a reset mid-transfer boots this firmware.
        let entries = read_entries(&mut self.flash)?;
        if otadata::boot_slot(&entries) == target.index() {
            self.mark_boot_valid().await?;
        }

        self.writer =
            SlotWriter::begin(target.range().start, partitions::OTA_SLOT_SIZE, image_size)
                .ok_or(HalError::StorageError)?;
        Ok(())
    }

    async fn write_chunk(&mut self, offset: u32, data: &[u8]) -> Result<(), HalError> {
        if offset == 0 && data.first() != Some(&app_image::MAGIC) {
            self.writer = SlotWriter::idle();
            return Err(HalError::Unsupported);
        }
        let erased = self
            .writer
            .erase_ahead(&mut self.flash, offset, data.len())
            .map_err(|_| HalError::StorageError)?;
        if erased > 0 {
            // Let the supervisory tick, heartbeat and radio run between the erase and the
            // program.
            embassy_futures::yield_now().await;
        }
        self.writer
            .program(&mut self.flash, offset, data)
            .map_err(|_| HalError::StorageError)
    }

    async fn read_back(&mut self, offset: u32, out: &mut [u8]) -> Result<(), HalError> {
        let start = self.running()?.inactive().range().start + offset;
        let mut buf = Aligned([0; OTA_CHUNK_MAX_LEN]);
        let words = buf
            .0
            .get_mut(..out.len().next_multiple_of(4))
            .ok_or(HalError::StorageError)?;
        self.flash
            .read(start, words)
            .map_err(|_| HalError::StorageError)?;
        out.copy_from_slice(&words[..out.len()]);
        // A whole image takes this function most of a second: let the supervisory tick run.
        embassy_futures::yield_now().await;
        Ok(())
    }

    async fn finalize_and_stage(&mut self) -> Result<(), HalError> {
        if !self.writer.is_complete() {
            return Err(HalError::StorageError);
        }
        self.writer = SlotWriter::idle();
        let target = self.running()?.inactive();
        if !self.slot_header_ok(target)? {
            return Err(HalError::Unsupported);
        }
        // `NEW`, as ESP-IDF writes with rollback enabled: a rollback-enabled bootloader turns
        // it into `PENDING_VERIFY` on the first boot; one without rollback ignores the state.
        self.select(target, otadata::STATE_NEW)
    }

    async fn mark_boot_valid(&mut self) -> Result<(), HalError> {
        self.select(self.running()?, otadata::STATE_VALID)
    }

    async fn note_boot(&mut self) -> Result<BootRecord, HalError> {
        let Some(running) = self.running_slot else {
            // Nothing could be confirmed or rolled back.
            return Ok(BootRecord::Confirmed);
        };
        let entries = read_entries(&mut self.flash)?;
        if otadata::boot_slot(&entries) != running.index() {
            return Ok(BootRecord::FellBack);
        }
        Ok(match otadata::active(&entries) {
            Some((sector, entry)) if otadata::is_pending(&entry) => BootRecord::Unconfirmed {
                boots: self.count_boot(sector)?,
            },
            _ => BootRecord::Confirmed,
        })
    }

    /// Selects the other slot (marked `VALID`) with a higher `ota_seq` in the other sector.
    /// Works with or without a rollback-enabled bootloader. Takes effect on the next reset,
    /// which the caller must trigger.
    async fn rollback(&mut self) -> Result<(), HalError> {
        let previous = self.running()?.inactive();
        if !self.slot_header_ok(previous)? {
            return Err(HalError::Unsupported);
        }
        self.select(previous, otadata::STATE_VALID)
    }
}
