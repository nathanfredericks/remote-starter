//! The firmware images that cars download.

use rstart_proto::{OtaChunkReq, OtaChunkResp, OTA_CHUNK_MAX_LEN};

/// Size of a firmware slot on the car (`ota_0` and `ota_1` in its `partitions.csv`).
pub(crate) const OTA_SLOT_BYTES: usize = 0x18_0000;
/// Uploaded firmware images kept: the car may still be downloading one when the next arrives.
const MAX_OTA_IMAGES: usize = 2;

/// Uploaded images with their versions, newest upload first.
#[derive(Default)]
pub(crate) struct UpdateImages(Vec<(u32, Vec<u8>)>);

impl UpdateImages {
    pub(crate) fn add(&mut self, version: u32, image: Vec<u8>) {
        self.0.retain(|(v, _)| *v != version);
        self.0.insert(0, (version, image));
        self.0.truncate(MAX_OTA_IMAGES);
    }

    /// The bytes the car asks for, or `None` when there is no image of that version.
    pub(crate) fn chunk(&self, req: &OtaChunkReq) -> Option<OtaChunkResp> {
        let (_, img) = self.0.iter().find(|(v, _)| *v == req.version)?;
        let start = (req.offset as usize).min(img.len());
        let max_len = usize::from(req.len).min(OTA_CHUNK_MAX_LEN);
        let end = start.saturating_add(max_len).min(img.len());
        let slice = &img[start..end];
        let mut data = [0u8; OTA_CHUNK_MAX_LEN];
        data[..slice.len()].copy_from_slice(slice);
        Some(OtaChunkResp {
            version: req.version,
            offset: req.offset,
            len: slice.len() as u16,
            data,
        })
    }
}
