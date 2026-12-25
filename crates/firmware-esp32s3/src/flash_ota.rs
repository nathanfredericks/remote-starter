//! NOR flash access through the ROM routines, its async adapter, and the `MWDT0` hardware
//! watchdog.

use esp_hal::peripherals::FLASH;
use esp_hal::timer::timg::{MwdtStage, Wdt};
use esp_storage::{FlashStorage, FlashStorageError};
use rstart_core::HardwareWatchdog;

use crate::partitions;

/// NOR flash erase sector size (4 KiB).
const FLASH_SECTOR_SIZE: u32 = 4096;

/// Flash size of the MCN16R8 module: 16 MiB, as the image header (`--flash-size 16mb`) and
/// `partitions.csv` declare. [`RawFlash`] checks every access against it.
pub const FLASH_SIZE: u32 = 16 * 1024 * 1024;

/// SPI NOR flash access through the ROM routines (`esp_storage::ll`), bounds-checked against
/// [`FLASH_SIZE`].
///
/// `esp-storage`'s own `FlashStorage` checks every access against a capacity it reads once
/// from the chip's JEDEC ID, and on this board that read gives 4 MiB or less: every access
/// above it failed with `OutOfBounds`. The ROM routines check against the size the
/// bootloader set from the image header instead. `FlashStorage` is kept only to own the
/// `FLASH` peripheral and to report its detected capacity on the bench.
///
/// Same contract as `FlashStorage`'s NOR methods: offsets and lengths are multiples of 4 for
/// reads and writes and of 4096 for erases; buffers must be word-aligned (callers bounce
/// unaligned slices). Only the main task touches flash, and only core 0 runs, so
/// `FlashStorage`'s multi-core check is not needed.
pub struct RawFlash<'a> {
    /// Owns the `FLASH` peripheral; read only for the bench capacity report.
    #[cfg_attr(not(feature = "bench"), allow(dead_code))]
    flash: FlashStorage<'a>,
    unlocked: bool,
}

impl<'a> RawFlash<'a> {
    /// Wraps the `FLASH` peripheral handle.
    pub fn new(flash: FlashStorage<'a>) -> Self {
        Self {
            flash,
            unlocked: false,
        }
    }

    /// The capacity `esp-storage` detected from the JEDEC ID (bench diagnostic only).
    #[cfg(feature = "bench")]
    pub fn detected_capacity(&self) -> usize {
        self.flash.capacity()
    }

    fn check(offset: u32, len: usize, align: u32) -> Result<(), FlashStorageError> {
        if !offset.is_multiple_of(align) || !len.is_multiple_of(align as usize) {
            return Err(FlashStorageError::NotAligned);
        }
        let end = u64::from(offset) + len as u64;
        if end > u64::from(FLASH_SIZE) {
            return Err(FlashStorageError::OutOfBounds);
        }
        Ok(())
    }

    fn unlock_once(&mut self) -> Result<(), FlashStorageError> {
        if !self.unlocked {
            // SAFETY: clears the flash chip's write-protect bits; no memory is touched.
            unsafe { esp_storage::ll::spiflash_unlock() }
                .map_err(|_| FlashStorageError::CantUnlock)?;
            self.unlocked = true;
        }
        Ok(())
    }

    /// Reads `bytes.len()` bytes at `offset` into a word-aligned buffer.
    pub fn read_nor(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), FlashStorageError> {
        Self::check(offset, bytes.len(), 4)?;
        if !(bytes.as_ptr() as usize).is_multiple_of(4) {
            return Err(FlashStorageError::NotAligned);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: the range is inside the flash (checked above) and `bytes` is a word-aligned
        // buffer of exactly `len` bytes.
        unsafe {
            esp_storage::ll::spiflash_read(
                offset,
                bytes.as_mut_ptr() as *mut u32,
                bytes.len() as u32,
            )
        }
        .map_err(rom_err)
    }

    /// Programs `bytes` (word-aligned buffer) at `offset`, one sector-sized call at a time.
    pub fn write_nor(&mut self, offset: u32, bytes: &[u8]) -> Result<(), FlashStorageError> {
        Self::check(offset, bytes.len(), 4)?;
        if !(bytes.as_ptr() as usize).is_multiple_of(4) {
            return Err(FlashStorageError::NotAligned);
        }
        self.unlock_once()?;
        let mut addr = offset;
        for chunk in bytes.chunks(FLASH_SECTOR_SIZE as usize) {
            // SAFETY: inside the flash (checked above); `chunk` is word-aligned because
            // `bytes` is and the chunk size is a multiple of 4.
            unsafe {
                esp_storage::ll::spiflash_write(
                    addr,
                    chunk.as_ptr() as *const u32,
                    chunk.len() as u32,
                )
            }
            .map_err(rom_err)?;
            addr += chunk.len() as u32;
        }
        Ok(())
    }

    /// Erases `from..to`, one 4 KiB sector per ROM call (never a 64 KiB block erase).
    pub fn erase(&mut self, from: u32, to: u32) -> Result<(), FlashStorageError> {
        if to < from {
            return Err(FlashStorageError::OutOfBounds);
        }
        Self::check(from, (to - from) as usize, FLASH_SECTOR_SIZE)?;
        self.unlock_once()?;
        let mut addr = from;
        while addr < to {
            // SAFETY: the sector is inside the flash (checked above).
            unsafe { esp_storage::ll::spiflash_erase_sector(addr / FLASH_SECTOR_SIZE) }
                .map_err(rom_err)?;
            addr += FLASH_SECTOR_SIZE;
        }
        Ok(())
    }
}

/// Flash address of the running image: entry 0 of the flash MMU maps its first page
/// (`booted_partition` in `esp-bootloader-esp-idf` reads the same). An entry that is unused or
/// maps PSRAM has a high bit set and gives an address beyond the flash.
pub fn running_image_addr() -> u32 {
    const MMU_ENTRY_0: *const u32 = 0x600C_5000 as *const u32;
    const MMU_PAGE_SIZE: u32 = 64 * 1024;
    // SAFETY: reads one word of the always-mapped MMU table; nothing is changed.
    let entry = unsafe { MMU_ENTRY_0.read_volatile() };
    (entry & 0xFFFF) * MMU_PAGE_SIZE
}

/// Another handle to the same flash. Making one stops the CPU too: it asks the chip for its size.
impl Clone for RawFlash<'_> {
    fn clone(&self) -> Self {
        // SAFETY: only the main task has handles, and it ends one flash operation before it
        // begins the next, so that no two overlap.
        Self::new(FlashStorage::new(unsafe { FLASH::steal() }))
    }
}

fn rom_err(rc: i32) -> FlashStorageError {
    match rc {
        1 => FlashStorageError::IoError,
        2 => FlashStorageError::IoTimeout,
        _ => FlashStorageError::Other(rc),
    }
}

impl embedded_storage::nor_flash::ErrorType for RawFlash<'_> {
    type Error = FlashStorageError;
}

impl embedded_storage::nor_flash::ReadNorFlash for RawFlash<'_> {
    const READ_SIZE: usize = 4;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.read_nor(offset, bytes)
    }

    fn capacity(&self) -> usize {
        FLASH_SIZE as usize
    }
}

impl embedded_storage::nor_flash::NorFlash for RawFlash<'_> {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = FLASH_SECTOR_SIZE as usize;

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.write_nor(offset, bytes)
    }

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        RawFlash::erase(self, from, to)
    }
}

/// SPI NOR keeps programmed 0 bits and only clears further bits on a re-program.
impl embedded_storage::nor_flash::MultiwriteNorFlash for RawFlash<'_> {}

#[repr(C, align(4))]
struct Bounce64([u8; 64]);

/// Async NOR flash adapter over [`RawFlash`] for [`rstart_core::FlashPersistence`] and
/// `sequential-storage` queues.
///
/// `READ_SIZE` = `WRITE_SIZE` = 4, `ERASE_SIZE` = 4096; offsets and lengths must be multiples
/// of those, as the `NorFlash` contract requires. Unaligned slices go through a 64-byte
/// aligned bounce buffer. Erases run one sector per flash call with a yield between sectors
/// (never a 64 KiB block erase).
#[derive(Clone)]
pub struct AsyncFlashAdapter<'a> {
    flash: RawFlash<'a>,
}

impl<'a> AsyncFlashAdapter<'a> {
    pub fn new(flash: RawFlash<'a>) -> Self {
        Self { flash }
    }
}

impl<'a> embedded_storage_async::nor_flash::ErrorType for AsyncFlashAdapter<'a> {
    type Error = FlashStorageError;
}

impl<'a> embedded_storage_async::nor_flash::ReadNorFlash for AsyncFlashAdapter<'a> {
    const READ_SIZE: usize = <RawFlash<'a> as embedded_storage::nor_flash::ReadNorFlash>::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        if (bytes.as_ptr() as usize).is_multiple_of(4) {
            return self.flash.read_nor(offset, bytes);
        }
        let mut buf = Bounce64([0; 64]);
        let mut addr = offset;
        for chunk in bytes.chunks_mut(buf.0.len()) {
            let n = chunk.len();
            self.flash.read_nor(addr, &mut buf.0[..n])?;
            chunk.copy_from_slice(&buf.0[..n]);
            addr += n as u32;
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        embedded_storage::nor_flash::ReadNorFlash::capacity(&self.flash)
    }
}

impl<'a> embedded_storage_async::nor_flash::NorFlash for AsyncFlashAdapter<'a> {
    const WRITE_SIZE: usize = <RawFlash<'a> as embedded_storage::nor_flash::NorFlash>::WRITE_SIZE;
    const ERASE_SIZE: usize = <RawFlash<'a> as embedded_storage::nor_flash::NorFlash>::ERASE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        if to < from {
            return Err(FlashStorageError::OutOfBounds);
        }
        if !from.is_multiple_of(FLASH_SECTOR_SIZE) || !(to - from).is_multiple_of(FLASH_SECTOR_SIZE)
        {
            return Err(FlashStorageError::NotAligned);
        }
        let mut addr = from;
        while addr < to {
            self.flash.erase(addr, addr + FLASH_SECTOR_SIZE)?;
            addr += FLASH_SECTOR_SIZE;
            if addr < to {
                embassy_futures::yield_now().await;
            }
        }
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        if (bytes.as_ptr() as usize).is_multiple_of(4) {
            return self.flash.write_nor(offset, bytes);
        }
        let mut buf = Bounce64([0; 64]);
        let mut addr = offset;
        for chunk in bytes.chunks(buf.0.len()) {
            let n = chunk.len();
            buf.0[..n].copy_from_slice(chunk);
            self.flash.write_nor(addr, &buf.0[..n])?;
            addr += n as u32;
        }
        Ok(())
    }
}

/// [`RawFlash`] is multi-write capable (see its `MultiwriteNorFlash` impl), which is what
/// `sequential_storage::queue::pop` relies on to mark items popped.
impl<'a> embedded_storage_async::nor_flash::MultiwriteNorFlash for AsyncFlashAdapter<'a> {}

const _: () = {
    // sequential-storage needs WRITE_SIZE and READ_SIZE to divide each other and ERASE_SIZE.
    use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
    assert!(<RawFlash<'static> as NorFlash>::WRITE_SIZE == 4);
    assert!(<RawFlash<'static> as ReadNorFlash>::READ_SIZE == 4);
    assert!(<RawFlash<'static> as NorFlash>::ERASE_SIZE == FLASH_SECTOR_SIZE as usize);
    // Every partition, the offline log last of all, lies inside the declared flash.
    assert!(partitions::TRK_LOG.end <= FLASH_SIZE);
};

/// Hardware watchdog wrapper around ESP32-S3 `MWDT0` (`TIMG0`).
pub struct EspWatchdog<TG> {
    wdt: Wdt<TG>,
}

impl<TG: esp_hal::timer::timg::TimerGroupInstance> EspWatchdog<TG> {
    /// Enables `MWDT0` with the given timeout in milliseconds.
    pub fn new(mut wdt: Wdt<TG>, timeout_ms: u64) -> Self {
        wdt.set_timeout(
            MwdtStage::Stage0,
            esp_hal::time::Duration::from_millis(timeout_ms),
        );
        wdt.enable();
        Self { wdt }
    }
}

impl<TG: esp_hal::timer::timg::TimerGroupInstance> HardwareWatchdog for EspWatchdog<TG> {
    fn feed(&mut self) {
        self.wdt.feed();
    }
}
