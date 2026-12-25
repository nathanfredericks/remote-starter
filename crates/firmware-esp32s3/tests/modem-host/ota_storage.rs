//! The update storage on a fake flash chip, with the bootloader's choice of slot.

#[path = "../../src/ota_storage.rs"]
#[allow(dead_code)]
mod ota_storage;
#[path = "../../src/partitions.rs"]
mod partitions;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use embassy_futures::block_on;
use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};
use ota_storage::{app_image, otadata, EspOtaStorage, OtaSlot};
use rstart_core::{BootRecord, OtaStorage};

/// NOR flash up to the end of `ota_1`: an erase sets every bit, a write only clears bits.
/// Cloned handles share the chip, so it outlives a restart.
#[derive(Clone)]
struct Chip {
    bytes: Rc<RefCell<Vec<u8>>>,
    /// Writes still to fail.
    failures: Rc<Cell<u32>>,
}

impl Chip {
    /// A chip with a bootable image in `ota_0`, as the first USB flash leaves it.
    fn new() -> Self {
        let mut bytes = vec![0xFF; partitions::OTA_1.end as usize];
        let start = partitions::OTA_0.start as usize;
        let first = image(0);
        bytes[start..start + first.len()].copy_from_slice(&first);
        Self {
            bytes: Rc::new(RefCell::new(bytes)),
            failures: Rc::default(),
        }
    }

    /// The image in `slot`, up to its length.
    fn image_in(&self, slot: OtaSlot) -> Vec<u8> {
        let start = slot.range().start as usize;
        self.bytes.borrow()[start..start + IMAGE_LEN].to_vec()
    }

    /// Restarts: the bootloader starts the selected image, or the other one if that is damaged.
    fn boot(&self) -> (OtaSlot, EspOtaStorage<Chip>) {
        let selected = self.selected();
        let found = self.image_in(selected);
        let slot = if found == image(found[IMAGE_LEN - 1]) {
            selected
        } else {
            selected.inactive()
        };
        (slot, EspOtaStorage::new(self.clone(), Some(slot)))
    }

    /// The slot `otadata` selects.
    fn selected(&self) -> OtaSlot {
        let bytes = self.bytes.borrow();
        let entry = |sector: usize| {
            let start = partitions::OTADATA.start as usize + sector * 4096;
            otadata::decode(bytes[start..start + otadata::ENTRY_LEN].try_into().unwrap())
        };
        match otadata::boot_slot(&[entry(0), entry(1)]) {
            0 => OtaSlot::Ota0,
            _ => OtaSlot::Ota1,
        }
    }
}

impl ErrorType for Chip {
    type Error = NorFlashErrorKind;
}

impl ReadNorFlash for Chip {
    const READ_SIZE: usize = 4;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        check_aligned(offset, bytes);
        let at = offset as usize;
        bytes.copy_from_slice(&self.bytes.borrow()[at..at + bytes.len()]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.bytes.borrow().len()
    }
}

impl NorFlash for Chip {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        assert!(from % 4096 == 0 && to % 4096 == 0);
        self.bytes.borrow_mut()[from as usize..to as usize].fill(0xFF);
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        check_aligned(offset, bytes);
        if self.failures.get() > 0 {
            self.failures.set(self.failures.get() - 1);
            return Err(NorFlashErrorKind::Other);
        }
        let mut cells = self.bytes.borrow_mut();
        for (cell, byte) in cells[offset as usize..].iter_mut().zip(bytes) {
            *cell &= byte;
        }
        Ok(())
    }
}

/// The ROM routines need whole words at word addresses, in flash and in RAM.
fn check_aligned(offset: u32, bytes: &[u8]) {
    assert!(offset % 4 == 0 && bytes.len() % 4 == 0 && bytes.as_ptr() as usize % 4 == 0);
}

/// Not a multiple of 4.
const IMAGE_LEN: usize = 9_001;

/// An image that passes the header check, the rest of it filled with `fill`.
fn image(fill: u8) -> Vec<u8> {
    let mut image = vec![fill; IMAGE_LEN];
    image[0] = app_image::MAGIC;
    image[1] = 1;
    image[12..14].copy_from_slice(&app_image::CHIP_ID_ESP32S3.to_le_bytes());
    image
}

/// Writes and stages `image` in the inactive slot.
async fn install(storage: &mut EspOtaStorage<Chip>, image: &[u8]) {
    storage.begin(image.len() as u32).await.unwrap();
    for (i, chunk) in image.chunks(512).enumerate() {
        storage.write_chunk(i as u32 * 512, chunk).await.unwrap();
    }
    for (i, chunk) in image.chunks(512).enumerate() {
        let mut read = vec![0; chunk.len()];
        storage.read_back(i as u32 * 512, &mut read).await.unwrap();
        assert_eq!(read, chunk);
    }
    storage.finalize_and_stage().await.unwrap();
}

#[test]
fn an_update_boots_from_the_other_slot_and_stays_once_confirmed() {
    block_on(async {
        let chip = Chip::new();
        let (slot, mut storage) = chip.boot();
        assert_eq!(slot, OtaSlot::Ota0);
        assert_eq!(storage.note_boot().await, Ok(BootRecord::Confirmed));
        install(&mut storage, &image(1)).await;

        let (slot, mut storage) = chip.boot();
        assert_eq!(slot, OtaSlot::Ota1);
        assert_eq!(
            storage.note_boot().await,
            Ok(BootRecord::Unconfirmed { boots: 1 })
        );
        storage.mark_boot_valid().await.unwrap();

        let (slot, mut storage) = chip.boot();
        assert_eq!(slot, OtaSlot::Ota1);
        assert_eq!(storage.note_boot().await, Ok(BootRecord::Confirmed));
    });
}

#[test]
fn a_confirmation_that_failed_after_the_erase_works_the_second_time() {
    block_on(async {
        let chip = Chip::new();
        // The first update finds a blank `otadata`, the second one an entry in each sector.
        for slot in [OtaSlot::Ota1, OtaSlot::Ota0] {
            install(&mut chip.boot().1, &image(1)).await;
            let (_, mut storage) = chip.boot();
            chip.failures.set(1);
            assert!(storage.mark_boot_valid().await.is_err());
            storage.mark_boot_valid().await.unwrap();
            assert_eq!(chip.boot().0, slot);
        }
    });
}

#[test]
fn after_the_bootloader_rejects_an_image_the_next_update_spares_the_running_one() {
    block_on(async {
        let chip = Chip::new();
        install(&mut chip.boot().1, &image(1)).await;
        chip.bytes.borrow_mut()[partitions::OTA_1.start as usize + 5_000] = 0;

        let (slot, mut storage) = chip.boot();
        assert_eq!(slot, OtaSlot::Ota0);
        assert_eq!(storage.note_boot().await, Ok(BootRecord::FellBack));
        install(&mut storage, &image(2)).await;
        assert_eq!(chip.image_in(OtaSlot::Ota0), image(0));
        assert_eq!(chip.boot().0, OtaSlot::Ota1);
    });
}

#[test]
fn every_boot_of_an_unconfirmed_image_is_counted() {
    block_on(async {
        let chip = Chip::new();
        // A new image starts from 1 again.
        for slot in [OtaSlot::Ota1, OtaSlot::Ota0] {
            install(&mut chip.boot().1, &image(1)).await;
            for boots in 1..=4 {
                let (running, mut storage) = chip.boot();
                assert_eq!(running, slot);
                assert_eq!(
                    storage.note_boot().await,
                    Ok(BootRecord::Unconfirmed { boots })
                );
            }
        }
    });
}

#[test]
fn no_slot_is_written_while_the_running_one_is_unknown() {
    block_on(async {
        let mut storage = EspOtaStorage::new(Chip::new(), OtaSlot::containing(0));
        assert_eq!(storage.note_boot().await, Ok(BootRecord::Confirmed));
        assert!(storage.begin(IMAGE_LEN as u32).await.is_err());
        assert!(storage.rollback().await.is_err());
    });
}

#[test]
fn a_rollback_boots_the_previous_image() {
    block_on(async {
        let chip = Chip::new();
        install(&mut chip.boot().1, &image(1)).await;
        chip.boot().1.rollback().await.unwrap();

        let (slot, mut storage) = chip.boot();
        assert_eq!(slot, OtaSlot::Ota0);
        assert_eq!(storage.note_boot().await, Ok(BootRecord::Confirmed));
    });
}

#[test]
fn a_staged_image_that_is_taken_back_does_not_boot() {
    block_on(async {
        let chip = Chip::new();
        let (_, mut storage) = chip.boot();
        install(&mut storage, &image(1)).await;
        storage.mark_boot_valid().await.unwrap();
        assert_eq!(chip.boot().0, OtaSlot::Ota0);
    });
}
