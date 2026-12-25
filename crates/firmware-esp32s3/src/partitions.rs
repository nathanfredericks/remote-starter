//! Flash partition layout matching `crates/firmware-esp32s3/partitions.csv`.
#![allow(dead_code)]

use core::ops::Range;

/// `nvs`: 16 KiB non-volatile storage.
pub const NVS: Range<u32> = 0x0000_9000..0x0000_D000;
/// `otadata`: 8 KiB (2 × 4 KiB sectors) A/B OTA selection metadata.
pub const OTADATA: Range<u32> = 0x0000_D000..0x0000_F000;
/// `phy_init`: 4 KiB RF calibration data.
pub const PHY_INIT: Range<u32> = 0x0000_F000..0x0001_0000;
/// `sec_store`: 32 KiB wear-leveled security/nonce/counter store.
pub const SEC_STORE: Range<u32> = 0x0001_0000..0x0001_8000;
/// `ota_0`: 1536 KiB primary application slot.
pub const OTA_0: Range<u32> = 0x0003_0000..0x001B_0000;
/// `ota_1`: 1536 KiB secondary application slot.
pub const OTA_1: Range<u32> = 0x001B_0000..0x0033_0000;
/// `trk_log`: 1 MiB offline log partition directly after `ota_1`. It ends above 4 MiB, so
/// the image header must declare the 16 MB flash (`--flash-size 16mb` in the runner).
pub const TRK_LOG: Range<u32> = 0x0033_0000..0x0043_0000;
/// First 256 KiB of `trk_log`: the alert queue.
pub const LOG_ALERTS: Range<u32> = 0x0033_0000..0x0037_0000;
/// Remaining 768 KiB of `trk_log`: the record queue.
pub const LOG_RECORDS: Range<u32> = 0x0037_0000..0x0043_0000;

/// Size of each OTA application slot in bytes (1536 KiB).
pub const OTA_SLOT_SIZE: u32 = OTA_0.end - OTA_0.start;

const _: () = {
    assert!(TRK_LOG.start == OTA_1.end);
    assert!(LOG_ALERTS.start == TRK_LOG.start);
    assert!(LOG_ALERTS.end == LOG_RECORDS.start);
    assert!(LOG_RECORDS.end == TRK_LOG.end);
    assert!(LOG_ALERTS.end - LOG_ALERTS.start == 256 * 1024);
    assert!(LOG_RECORDS.end - LOG_RECORDS.start == 768 * 1024);
    assert!(LOG_ALERTS.start % 4096 == 0 && LOG_RECORDS.start % 4096 == 0);
    assert!(TRK_LOG.end % 4096 == 0);
};
