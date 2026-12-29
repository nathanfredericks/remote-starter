//! Dual-slot OTA firmware verification, chunked streaming, and post-boot rollback guard.

use ed25519_dalek::VerifyingKey;
use rstart_proto::{
    AlertEvent, FaultCode, OtaBoard, OtaChunkReq, OtaChunkResp, OtaManifest, RefusalReason,
    OTA_CHUNK_MAX_LEN,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::{vbat_plausible, NetOtaConfig};
use crate::hal::{BootRecord, HalError, OtaStorage};
use crate::ignition::IgnitionState;

/// Pause between two tries of a post-boot flash operation that failed (ms).
const BOOT_RETRY_MS: u64 = 1_000;

/// Current OTA transfer state. [`Self::Staged`] and [`Self::RolledBack`] wait for a restart.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OtaState {
    /// No OTA transfer is in progress.
    Idle,
    /// Actively receiving sequential firmware chunks into the inactive flash slot.
    Receiving {
        /// Target firmware version being received.
        version: u32,
        /// Total expected firmware image size in bytes.
        image_size: u32,
        /// Next expected byte offset.
        next_offset: u32,
    },
    /// Full image passed SHA-256 verification and is staged for reboot.
    Staged {
        /// Staged firmware version.
        version: u32,
    },
    /// The running image was not confirmed in time: the previous one boots next.
    RolledBack,
}

/// Post-boot check of the running image.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BootCheck {
    /// The slot record has not been read yet. The window counts from `boot_ms` all the same.
    Unread { boot_ms: u64 },
    /// A new image: rolled back at `deadline_ms` unless confirmed before.
    Unconfirmed { deadline_ms: u64 },
    /// Nothing to check.
    Done,
}

/// What became of a chunk given to [`OtaManager::on_chunk`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ChunkOutcome {
    /// Written. This part of the image comes next.
    Next(OtaChunkReq),
    /// Written, and it was the last one: the image is verified and staged.
    Staged,
    /// Not a chunk the transfer waits for, or no transfer is running: nothing changed.
    Ignored,
}

/// Manages signed OTA manifest validation, chunk streaming, SHA-256 verification,
/// and the post-boot confirmation / rollback window.
pub struct OtaManager {
    board: OtaBoard,
    current_version: u32,
    ota_verifying_key: VerifyingKey,
    state: OtaState,
    active_manifest: Option<OtaManifest>,
    boot_check: BootCheck,
    /// When the first packet from the relay since boot was decoded.
    relay_heard_ms: Option<u64>,
    /// After a flash error the boot check does not go on before this time.
    boot_retry_ms: u64,
    config: NetOtaConfig,
    /// Last chunk request issued, for the cellular retry timer.
    last_req: Option<OtaChunkReq>,
    /// When that request was sent; `None` until the caller reports it, so a
    /// transport that never calls [`Self::note_request_sent`] is never retried.
    last_req_sent_ms: Option<u64>,
    /// Re-sends of `last_req` so far.
    retries: u8,
}

impl OtaManager {
    /// Creates the [`OtaManager`] of a module on `board` with default [`NetOtaConfig`].
    pub fn new(board: OtaBoard, current_version: u32, ota_verifying_key: VerifyingKey) -> Self {
        Self::with_config(
            board,
            current_version,
            ota_verifying_key,
            NetOtaConfig::default_config(),
        )
    }

    /// Creates a new [`OtaManager`] with an explicit [`NetOtaConfig`].
    pub fn with_config(
        board: OtaBoard,
        current_version: u32,
        ota_verifying_key: VerifyingKey,
        config: NetOtaConfig,
    ) -> Self {
        Self {
            board,
            current_version,
            ota_verifying_key,
            state: OtaState::Idle,
            active_manifest: None,
            boot_check: BootCheck::Done,
            relay_heard_ms: None,
            boot_retry_ms: 0,
            config,
            last_req: None,
            last_req_sent_ms: None,
            retries: 0,
        }
    }

    /// Returns the current [`OtaState`].
    pub const fn state(&self) -> OtaState {
        self.state
    }

    /// Starts the post-boot check. A new image gets its confirmation window, counted from
    /// `boot_ms`. [`Self::poll_boot_confirm`] goes on with it, also after an error here.
    pub async fn init_post_boot<S: OtaStorage>(
        &mut self,
        boot_ms: u64,
        storage: &mut S,
    ) -> Result<Option<AlertEvent>, HalError> {
        self.boot_check = BootCheck::Unread { boot_ms };
        self.poll_boot_confirm(boot_ms, storage).await
    }

    /// `true` while a new image has yet to reach the relay before it is rolled back.
    pub const fn awaiting_boot_confirm(&self) -> bool {
        matches!(self.boot_check, BootCheck::Unconfirmed { .. })
    }

    /// A packet from the relay was decoded: [`Self::poll_boot_confirm`] may confirm the
    /// running image. The handshake alone does not show that packets get through.
    pub fn confirm_boot(&mut self, now_ms: u64) {
        self.relay_heard_ms.get_or_insert(now_ms);
    }

    /// Ends the post-boot check of a new image, which writes flash. A packet from the relay
    /// inside the window confirms it (`OtaCompleted`), also when this is called only after the
    /// window because an output was on. When the window expires first, the
    /// previous image is selected for the next restart (`OtaRolledBack`); if that fails, this
    /// one stays and gets another window. `OtaRolledBack` also reports an image the bootloader
    /// could not start; this one is then selected again. After a flash error the check goes on
    /// a second later.
    pub async fn poll_boot_confirm<S: OtaStorage>(
        &mut self,
        now_ms: u64,
        storage: &mut S,
    ) -> Result<Option<AlertEvent>, HalError> {
        if now_ms < self.boot_retry_ms {
            return Ok(None);
        }
        let result = self.boot_step(now_ms, storage).await;
        if result.is_err() {
            self.boot_retry_ms = now_ms.saturating_add(BOOT_RETRY_MS);
        }
        result
    }

    async fn boot_step<S: OtaStorage>(
        &mut self,
        now_ms: u64,
        storage: &mut S,
    ) -> Result<Option<AlertEvent>, HalError> {
        let window_ms = self.config.ota_confirm_window_ms;
        if let BootCheck::Unread { boot_ms } = self.boot_check {
            self.boot_check = match storage.note_boot().await? {
                BootRecord::Confirmed => BootCheck::Done,
                // It restarts before its window ends: no window this time.
                BootRecord::Unconfirmed { boots }
                    if boots > self.config.ota_max_unconfirmed_boots =>
                {
                    BootCheck::Unconfirmed {
                        deadline_ms: boot_ms,
                    }
                }
                BootRecord::Unconfirmed { .. } => BootCheck::Unconfirmed {
                    deadline_ms: boot_ms.saturating_add(window_ms),
                },
                BootRecord::FellBack => {
                    storage.mark_boot_valid().await?;
                    self.boot_check = BootCheck::Done;
                    return Ok(Some(AlertEvent::Fault(FaultCode::OtaRolledBack)));
                }
            };
        }
        let BootCheck::Unconfirmed { deadline_ms } = self.boot_check else {
            return Ok(None);
        };
        if self
            .relay_heard_ms
            .is_some_and(|heard_ms| heard_ms < deadline_ms)
        {
            storage.mark_boot_valid().await?;
            self.boot_check = BootCheck::Done;
            return Ok(Some(AlertEvent::OtaCompleted {
                firmware_version: self.current_version,
            }));
        }
        if now_ms < deadline_ms {
            return Ok(None);
        }
        self.boot_check = BootCheck::Unconfirmed {
            deadline_ms: now_ms.saturating_add(window_ms),
        };
        storage.rollback().await?;
        self.boot_check = BootCheck::Done;
        self.abort();
        self.state = OtaState::RolledBack;
        Ok(Some(AlertEvent::Fault(FaultCode::OtaRolledBack)))
    }

    /// Validates vehicle safety gates (`Parked`, `update_allowed`, `vbat_mv >= ota_min_vbat_mv`),
    /// anti-downgrade (`firmware_version > current_version`), and offline Ed25519 signature,
    /// which must be for this board. Then prepares flash storage and returns the first
    /// [`OtaChunkReq`].
    ///
    /// `update_allowed` is `IgnitionSupervisor::update_allowed`: the car is known to stand still,
    /// or the module runs in the reduced mode, which cannot know it.
    pub async fn begin<S: OtaStorage>(
        &mut self,
        manifest: OtaManifest,
        ignition_state: IgnitionState,
        update_allowed: bool,
        vbat_mv: u16,
        storage: &mut S,
    ) -> Result<OtaChunkReq, RefusalReason> {
        // Safety gate: never flash firmware unless parked, engine off, and battery healthy.
        if ignition_state != IgnitionState::Parked
            || !update_allowed
            || !vbat_plausible(vbat_mv)
            || vbat_mv < self.config.ota_min_vbat_mv
        {
            return Err(RefusalReason::OtaUnsafeState);
        }
        if manifest.firmware_version <= self.current_version || manifest.image_size == 0 {
            return Err(RefusalReason::OtaDowngradeRejected);
        }
        manifest
            .verify(self.board, &self.ota_verifying_key)
            .map_err(|_| RefusalReason::InvalidSignature)?;

        storage
            .begin(manifest.image_size)
            .await
            .map_err(|_| RefusalReason::OtaUnsafeState)?;

        self.active_manifest = Some(manifest);
        self.state = OtaState::Receiving {
            version: manifest.firmware_version,
            image_size: manifest.image_size,
            next_offset: 0,
        };

        let first_len = (manifest.image_size as usize).min(OTA_CHUNK_MAX_LEN) as u16;
        let req = OtaChunkReq {
            version: manifest.firmware_version,
            offset: 0,
            len: first_len,
        };
        self.set_last_req(req);
        Ok(req)
    }

    fn set_last_req(&mut self, req: OtaChunkReq) {
        self.last_req = Some(req);
        self.last_req_sent_ms = None;
        self.retries = 0;
    }

    /// Starts the retry timer for the request last returned by [`Self::begin`] or
    /// [`Self::on_chunk`]. Only the cellular path calls this (and [`Self::poll`]).
    pub fn note_request_sent(&mut self, now_ms: u64) {
        if self.last_req.is_some() {
            self.last_req_sent_ms = Some(now_ms);
        }
    }

    /// `true` while an image arrives over Bluetooth: only cellular requests are reported to
    /// [`Self::note_request_sent`].
    pub const fn receiving_over_bluetooth(&self) -> bool {
        matches!(self.state, OtaState::Receiving { .. }) && self.last_req_sent_ms.is_none()
    }

    /// Cellular retry timer. While receiving and a request has been noted as sent,
    /// returns `Ok(Some(req))` (the same request, to send again) once
    /// `ota_chunk_retry_ms` has passed without a chunk. After `ota_chunk_max_retries`
    /// re-sends and another timeout, or at the data cap (`over_cap`), the transfer is aborted
    /// and `Err(FaultCode::OtaVerifyFailed)` is returned, like a failed chunk.
    pub fn poll(&mut self, now_ms: u64, over_cap: bool) -> Result<Option<OtaChunkReq>, FaultCode> {
        if !matches!(self.state, OtaState::Receiving { .. }) {
            return Ok(None);
        }
        let (Some(req), Some(sent)) = (self.last_req, self.last_req_sent_ms) else {
            return Ok(None);
        };
        if !over_cap {
            if now_ms.saturating_sub(sent) < self.config.ota_chunk_retry_ms {
                return Ok(None);
            }
            if self.retries < self.config.ota_chunk_max_retries {
                self.retries += 1;
                self.last_req_sent_ms = Some(now_ms);
                return Ok(Some(req));
            }
        }
        self.abort();
        Err(FaultCode::OtaVerifyFailed)
    }

    /// Ends a transfer, or takes back a staged image: the running one boots again. Refused, with
    /// the image still staged, if that cannot be saved.
    pub async fn cancel<S: OtaStorage>(&mut self, storage: &mut S) -> Result<(), RefusalReason> {
        match self.state {
            OtaState::Idle | OtaState::RolledBack => return Ok(()),
            OtaState::Receiving { .. } => {}
            OtaState::Staged { .. } => storage
                .mark_boot_valid()
                .await
                .map_err(|_| RefusalReason::OtaUnsafeState)?,
        }
        self.abort();
        Ok(())
    }

    /// Drops any transfer. A staged image stays selected; see [`Self::cancel`].
    pub fn abort(&mut self) {
        self.state = OtaState::Idle;
        self.last_req = None;
        self.last_req_sent_ms = None;
        self.retries = 0;
        self.active_manifest = None;
    }

    /// Processes a received [`OtaChunkResp`]. The last chunk stages the image if it passes the
    /// constant-time SHA-256 check.
    ///
    /// A digest mismatch, a chunk of the wrong length or a storage error ends the transfer with
    /// `Err(FaultCode::OtaVerifyFailed)`.
    pub async fn on_chunk<S: OtaStorage>(
        &mut self,
        chunk: &OtaChunkResp,
        storage: &mut S,
    ) -> Result<ChunkOutcome, FaultCode> {
        let OtaState::Receiving {
            version,
            image_size,
            next_offset,
        } = self.state
        else {
            return Ok(ChunkOutcome::Ignored);
        };

        let manifest = self.active_manifest.ok_or(FaultCode::OtaVerifyFailed)?;
        // The second answer to a request sent twice, or one meant for a transfer that this one
        // replaced.
        if chunk.version != version || chunk.offset != next_offset {
            return Ok(ChunkOutcome::Ignored);
        }

        let data = chunk.data_slice();
        let remaining = image_size.saturating_sub(next_offset) as usize;
        if data.is_empty() || data.len() > remaining {
            self.abort();
            return Err(FaultCode::OtaVerifyFailed);
        }

        if storage.write_chunk(next_offset, data).await.is_err() {
            self.abort();
            return Err(FaultCode::OtaVerifyFailed);
        }

        let updated_offset = next_offset + data.len() as u32;
        if updated_offset < image_size {
            self.state = OtaState::Receiving {
                version,
                image_size,
                next_offset: updated_offset,
            };
            let next_len = ((image_size - updated_offset) as usize).min(OTA_CHUNK_MAX_LEN) as u16;
            let req = OtaChunkReq {
                version,
                offset: updated_offset,
                len: next_len,
            };
            self.set_last_req(req);
            return Ok(ChunkOutcome::Next(req));
        }

        if !matches!(digest_matches(&manifest, storage).await, Ok(true)) {
            self.abort();
            return Err(FaultCode::OtaVerifyFailed);
        }

        if storage.finalize_and_stage().await.is_err() {
            self.abort();
            return Err(FaultCode::OtaVerifyFailed);
        }

        self.state = OtaState::Staged { version };
        self.active_manifest = None;
        Ok(ChunkOutcome::Staged)
    }
}

/// Hashes the image in flash, not the bytes received: a write can go wrong unnoticed.
async fn digest_matches<S: OtaStorage>(
    manifest: &OtaManifest,
    storage: &mut S,
) -> Result<bool, HalError> {
    let mut hasher = Sha256::new();
    let mut block = [0u8; OTA_CHUNK_MAX_LEN];
    for offset in (0..manifest.image_size).step_by(OTA_CHUNK_MAX_LEN) {
        let len = ((manifest.image_size - offset) as usize).min(OTA_CHUNK_MAX_LEN);
        storage.read_back(offset, &mut block[..len]).await?;
        hasher.update(&block[..len]);
    }
    Ok(bool::from(
        hasher.finalize().as_slice().ct_eq(&manifest.sha256),
    ))
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use ed25519_dalek::SigningKey;
    use embassy_futures::block_on;

    use super::*;
    use crate::restarts::{is_reduced, opens_log};
    use crate::testing::FakeStorage;

    const BOOT_MS: u64 = 1 << 40;
    const COMPLETED: Result<Option<AlertEvent>, HalError> = Ok(Some(AlertEvent::OtaCompleted {
        firmware_version: 2,
    }));

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[9; 32])
    }

    /// The manager of a car that runs version 2.
    fn manager() -> OtaManager {
        OtaManager::new(OtaBoard::LilyGo, 2, signing_key().verifying_key())
    }

    fn image() -> Vec<u8> {
        (0..1_300u32).map(|i| (i * 7) as u8).collect()
    }

    /// Starts the transfer of [`image`] as `version`.
    async fn begin(mgr: &mut OtaManager, storage: &mut FakeStorage, version: u32) {
        let image = image();
        let digest = Sha256::digest(&image).into();
        let manifest = OtaManifest::sign(
            OtaBoard::LilyGo,
            version,
            image.len() as u32,
            digest,
            &signing_key(),
        );
        mgr.begin(manifest, IgnitionState::Parked, true, 12_500, storage)
            .await
            .unwrap();
    }

    /// The relay's answer to a request for `offset` of `version`.
    fn chunk(version: u32, offset: u32) -> OtaChunkResp {
        let image = image();
        let part = &image[offset as usize..];
        let part = &part[..part.len().min(OTA_CHUNK_MAX_LEN)];
        let mut data = [0; OTA_CHUNK_MAX_LEN];
        data[..part.len()].copy_from_slice(part);
        OtaChunkResp {
            version,
            offset,
            len: part.len() as u16,
            data,
        }
    }

    /// Transfers and stages [`image`] as version 3.
    async fn stage(mgr: &mut OtaManager, storage: &mut FakeStorage) {
        begin(mgr, storage, 3).await;
        for offset in [0, 512, 1_024] {
            mgr.on_chunk(&chunk(3, offset), storage).await.unwrap();
        }
        assert!(storage.staged);
    }

    #[test]
    fn an_image_that_is_damaged_in_flash_is_not_staged() {
        block_on(async {
            let (mut mgr, mut storage) = (manager(), FakeStorage::default());
            begin(&mut mgr, &mut storage, 3).await;
            for offset in [0, 512] {
                mgr.on_chunk(&chunk(3, offset), &mut storage).await.unwrap();
            }
            storage.image[700] ^= 1;
            assert_eq!(
                mgr.on_chunk(&chunk(3, 1_024), &mut storage).await,
                Err(FaultCode::OtaVerifyFailed)
            );
            assert_eq!(mgr.state(), OtaState::Idle);
            assert!(!storage.staged);
        });
    }

    #[test]
    fn a_cancelled_update_does_not_boot_and_a_failed_cancel_is_refused() {
        block_on(async {
            let (mut mgr, mut storage) = (manager(), FakeStorage::default());
            stage(&mut mgr, &mut storage).await;

            storage.failures = 1;
            assert_eq!(
                mgr.cancel(&mut storage).await,
                Err(RefusalReason::OtaUnsafeState)
            );
            assert_eq!(mgr.state(), OtaState::Staged { version: 3 });

            assert_eq!(mgr.cancel(&mut storage).await, Ok(()));
            assert_eq!(mgr.state(), OtaState::Idle);
            assert!(!storage.staged);
        });
    }

    #[test]
    fn a_cellular_download_ends_with_a_fault_at_the_data_cap() {
        block_on(async {
            let (mut mgr, mut storage) = (manager(), FakeStorage::default());
            begin(&mut mgr, &mut storage, 3).await;
            // Bluetooth, whose requests are not timed, uses no cellular data.
            assert_eq!(mgr.poll(BOOT_MS, true), Ok(None));
            assert!(matches!(mgr.state(), OtaState::Receiving { .. }));

            mgr.note_request_sent(BOOT_MS);
            assert_eq!(mgr.poll(BOOT_MS, true), Err(FaultCode::OtaVerifyFailed));
            assert_eq!(mgr.state(), OtaState::Idle);
        });
    }

    #[test]
    fn a_new_update_survives_the_late_answer_to_an_old_request() {
        block_on(async {
            let (mut mgr, mut storage) = (manager(), FakeStorage::default());
            begin(&mut mgr, &mut storage, 3).await;
            mgr.on_chunk(&chunk(3, 0), &mut storage).await.unwrap();
            // The second chunk is on its way when the owner starts another version, and then
            // the same one again.
            begin(&mut mgr, &mut storage, 4).await;
            let started = mgr.state();
            for late in [chunk(3, 512), chunk(4, 512)] {
                assert_eq!(
                    mgr.on_chunk(&late, &mut storage).await,
                    Ok(ChunkOutcome::Ignored)
                );
                assert_eq!(mgr.state(), started);
            }
            assert!(matches!(
                mgr.on_chunk(&chunk(4, 0), &mut storage).await,
                Ok(ChunkOutcome::Next(req)) if req.offset == 512
            ));
        });
    }

    #[test]
    fn a_failed_rollback_is_not_reported_and_a_later_packet_confirms_the_image() {
        block_on(async {
            let mut mgr = manager();
            let mut storage = FakeStorage::after_update();
            mgr.init_post_boot(BOOT_MS, &mut storage).await.unwrap();

            storage.failures = 1;
            let expired = BOOT_MS + 120_000;
            assert_eq!(
                mgr.poll_boot_confirm(expired, &mut storage).await,
                Err(HalError::StorageError)
            );
            let heard = expired + 30_000;
            mgr.confirm_boot(heard);
            assert_eq!(mgr.poll_boot_confirm(heard, &mut storage).await, COMPLETED);
            assert!(!storage.unconfirmed && !storage.rolled_back);
        });
    }

    #[test]
    fn a_packet_in_time_confirms_the_image_also_when_flash_is_free_only_after_the_deadline() {
        block_on(async {
            let mut mgr = manager();
            let mut storage = FakeStorage::after_update();
            mgr.init_post_boot(BOOT_MS, &mut storage).await.unwrap();

            // The rest of that pass sends an alert and polls the modem, which takes seconds.
            mgr.confirm_boot(BOOT_MS + 119_000);
            assert_eq!(
                mgr.poll_boot_confirm(BOOT_MS + 120_500, &mut storage).await,
                COMPLETED
            );
            assert!(!storage.unconfirmed && !storage.rolled_back);
        });
    }

    #[test]
    fn an_image_that_keeps_restarting_is_rolled_back_at_its_fourth_boot() {
        block_on(async {
            let rolled_back = Some(AlertEvent::Fault(FaultCode::OtaRolledBack));
            for (earlier_boots, expected) in [(0, None), (2, None), (3, rolled_back)] {
                let mut mgr = manager();
                let mut storage = FakeStorage {
                    earlier_boots,
                    ..FakeStorage::after_update()
                };
                assert_eq!(
                    mgr.init_post_boot(BOOT_MS, &mut storage).await,
                    Ok(expected)
                );
                assert_eq!(storage.rolled_back, expected.is_some());
            }
        });
    }

    #[test]
    fn the_rollback_of_a_crashing_image_gets_into_the_log() {
        block_on(async {
            // The restart into the update set the count to 0, and every start crashed.
            for crashes in 0..=3u8 {
                let mut mgr = manager();
                let mut storage = FakeStorage {
                    earlier_boots: crashes,
                    ..FakeStorage::after_update()
                };
                mgr.init_post_boot(BOOT_MS, &mut storage).await.unwrap();
                let reduced = is_reduced(crashes.into());
                let rolled_back = mgr.state() == OtaState::RolledBack;
                assert_eq!((reduced, rolled_back), (crashes == 3, crashes == 3));
                assert!(opens_log(reduced, rolled_back), "after {crashes} crashes");
            }
            assert!(!opens_log(true, false), "crashes of an image that stays");
        });
    }

    #[test]
    fn an_update_the_bootloader_could_not_start_is_reported_as_rolled_back() {
        block_on(async {
            let mut mgr = manager();
            let mut storage = FakeStorage {
                fell_back: true,
                ..FakeStorage::default()
            };
            assert_eq!(
                mgr.init_post_boot(BOOT_MS, &mut storage).await,
                Ok(Some(AlertEvent::Fault(FaultCode::OtaRolledBack)))
            );
            assert!(!storage.fell_back, "this image is selected again");
            assert_eq!(mgr.state(), OtaState::Idle, "and needs no restart");
            mgr.confirm_boot(BOOT_MS + 5);
            assert_eq!(
                mgr.poll_boot_confirm(BOOT_MS + 5, &mut storage).await,
                Ok(None)
            );
        });
    }

    #[test]
    fn an_image_whose_record_was_unreadable_at_boot_is_still_rolled_back_in_time() {
        block_on(async {
            let mut mgr = manager();
            let mut storage = FakeStorage::after_update();
            storage.failures = 1;
            assert!(mgr.init_post_boot(BOOT_MS, &mut storage).await.is_err());

            for (t, expected) in [
                (1_000, Ok(None)),
                (119_999, Ok(None)),
                (
                    120_000,
                    Ok(Some(AlertEvent::Fault(FaultCode::OtaRolledBack))),
                ),
            ] {
                assert_eq!(
                    mgr.poll_boot_confirm(BOOT_MS + t, &mut storage).await,
                    expected
                );
            }
        });
    }

    #[test]
    fn a_failed_confirmation_is_tried_again_a_second_later() {
        block_on(async {
            let mut mgr = manager();
            let mut storage = FakeStorage::after_update();
            mgr.init_post_boot(BOOT_MS, &mut storage).await.unwrap();

            let heard = BOOT_MS + 20_000;
            mgr.confirm_boot(heard);
            storage.failures = 1;
            assert_eq!(
                mgr.poll_boot_confirm(heard, &mut storage).await,
                Err(HalError::StorageError)
            );
            assert_eq!(
                mgr.poll_boot_confirm(heard + 5, &mut storage).await,
                Ok(None)
            );
            assert_eq!(
                mgr.poll_boot_confirm(heard + 1_000, &mut storage).await,
                COMPLETED
            );
        });
    }

    /// Whether a newer image is accepted from a parked car.
    fn update_begins(update_allowed: bool, vbat_mv: u16) -> bool {
        let manifest = OtaManifest::sign(OtaBoard::LilyGo, 3, 600, [0u8; 32], &signing_key());
        let mut storage = FakeStorage::default();
        block_on(manager().begin(
            manifest,
            IgnitionState::Parked,
            update_allowed,
            vbat_mv,
            &mut storage,
        ))
        .is_ok()
    }

    #[test]
    fn update_needs_a_possible_and_healthy_battery_reading() {
        assert!(!update_begins(true, 12_199));
        assert!(update_begins(true, 12_200));
        assert!(update_begins(true, 14_400), "a battery charger is on");
        assert!(!update_begins(true, 31_000), "the sense divider is broken");
    }

    #[test]
    fn an_image_for_another_board_is_refused_before_storage_is_touched() {
        let [lilygo, waveshare] = OtaBoard::ALL;
        for (board, other) in [(lilygo, waveshare), (waveshare, lilygo)] {
            let mut mgr = OtaManager::new(board, 2, signing_key().verifying_key());
            // The first operation would use this up.
            let mut storage = FakeStorage {
                failures: 1,
                ..FakeStorage::default()
            };
            let mut begin = |board| {
                let manifest = OtaManifest::sign(board, 3, 600, [0; 32], &signing_key());
                let parked = IgnitionState::Parked;
                let begun = block_on(mgr.begin(manifest, parked, true, 12_500, &mut storage));
                (begun.unwrap_err(), storage.failures)
            };
            assert_eq!(begin(other), (RefusalReason::InvalidSignature, 1));
            assert_eq!(begin(board), (RefusalReason::OtaUnsafeState, 0));
        }
    }

    #[test]
    fn update_needs_a_car_known_to_stand_still() {
        assert!(!update_begins(false, 12_600));
    }

    #[test]
    fn ota_cellular_retries_lost_request_then_gives_up() {
        block_on(async {
            let ota_sk = SigningKey::from_bytes(&[9u8; 32]);
            let mut mgr = OtaManager::new(OtaBoard::LilyGo, 1, ota_sk.verifying_key());
            let mut storage = FakeStorage::default();
            let image = [0xABu8; 600];
            let digest: [u8; 32] = Sha256::digest(image).into();
            let manifest =
                OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);
            let cfg = NetOtaConfig::default_config();
            let req1 = mgr
                .begin(manifest, IgnitionState::Parked, true, 12_500, &mut storage)
                .await
                .unwrap();

            // Never noted as sent (the BLE path): never retried, never aborted.
            assert_eq!(mgr.poll(10_000_000, false), Ok(None));
            assert!(matches!(mgr.state(), OtaState::Receiving { .. }));

            mgr.note_request_sent(1_000);
            assert_eq!(
                mgr.poll(1_000 + cfg.ota_chunk_retry_ms - 1, false),
                Ok(None)
            );
            let mut t = 1_000 + cfg.ota_chunk_retry_ms;
            for _ in 0..cfg.ota_chunk_max_retries {
                assert_eq!(mgr.poll(t, false), Ok(Some(req1)));
                assert_eq!(
                    mgr.poll(t + 1, false),
                    Ok(None),
                    "timer restarts after a re-send"
                );
                t += cfg.ota_chunk_retry_ms;
            }
            assert_eq!(mgr.poll(t, false), Err(FaultCode::OtaVerifyFailed));
            assert_eq!(mgr.state(), OtaState::Idle);
            assert_eq!(mgr.poll(t + 1_000_000, false), Ok(None));
        });
    }

    #[test]
    fn ota_late_duplicate_chunk_is_ignored() {
        block_on(async {
            let ota_sk = SigningKey::from_bytes(&[9u8; 32]);
            let mut mgr = OtaManager::new(OtaBoard::LilyGo, 1, ota_sk.verifying_key());
            let mut storage = FakeStorage::default();
            let image = [0xABu8; 600];
            let digest: [u8; 32] = Sha256::digest(image).into();
            let manifest =
                OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);
            mgr.begin(manifest, IgnitionState::Parked, true, 12_500, &mut storage)
                .await
                .unwrap();
            let mut c1 = OtaChunkResp {
                version: 2,
                offset: 0,
                len: 512,
                data: [0; OTA_CHUNK_MAX_LEN],
            };
            c1.data.copy_from_slice(&image[..512]);
            mgr.on_chunk(&c1, &mut storage).await.unwrap();
            let before = mgr.state();
            // Same chunk again: ignored, still receiving, no new request.
            assert_eq!(
                mgr.on_chunk(&c1, &mut storage).await,
                Ok(ChunkOutcome::Ignored)
            );
            assert_eq!(mgr.state(), before);
        });
    }

    #[test]
    fn ota_verify_stream_and_post_boot_rollback() {
        block_on(async {
            let ota_sk = SigningKey::from_bytes(&[9u8; 32]);
            let ota_vk = ota_sk.verifying_key();
            let mut mgr = OtaManager::new(OtaBoard::LilyGo, 1, ota_vk);
            let mut storage = FakeStorage::default();

            let image = [0xABu8; 600];
            let digest: [u8; 32] = Sha256::digest(image).into();
            let manifest =
                OtaManifest::sign(OtaBoard::LilyGo, 2, image.len() as u32, digest, &ota_sk);

            // Unsafe state (low battery) refused.
            assert_eq!(
                mgr.begin(manifest, IgnitionState::Parked, true, 12_000, &mut storage)
                    .await,
                Err(RefusalReason::OtaUnsafeState)
            );

            // Valid begin -> streams 2 chunks (512 + 88) -> staged.
            let req1 = mgr
                .begin(manifest, IgnitionState::Parked, true, 12_500, &mut storage)
                .await
                .unwrap();
            assert_eq!(req1.offset, 0);
            assert_eq!(req1.len, OTA_CHUNK_MAX_LEN as u16);

            let mut c1 = OtaChunkResp {
                version: 2,
                offset: 0,
                len: 512,
                data: [0; OTA_CHUNK_MAX_LEN],
            };
            c1.data.copy_from_slice(&image[..512]);
            assert_eq!(
                mgr.on_chunk(&c1, &mut storage).await,
                Ok(ChunkOutcome::Next(OtaChunkReq {
                    version: 2,
                    offset: 512,
                    len: 88
                }))
            );

            let mut c2 = OtaChunkResp {
                version: 2,
                offset: 512,
                len: 88,
                data: [0; OTA_CHUNK_MAX_LEN],
            };
            c2.data[..88].copy_from_slice(&image[512..]);
            assert_eq!(
                mgr.on_chunk(&c2, &mut storage).await,
                Ok(ChunkOutcome::Staged)
            );
            assert!(storage.staged);
            assert_eq!(mgr.state(), OtaState::Staged { version: 2 });

            // Post-boot rollback if 120s window expires without confirmation.
            let mut post_storage = FakeStorage::after_update();
            let mut post_mgr = OtaManager::new(OtaBoard::LilyGo, 2, ota_vk);
            assert!(!post_mgr.awaiting_boot_confirm());
            post_mgr.init_post_boot(0, &mut post_storage).await.unwrap();
            assert!(post_mgr.awaiting_boot_confirm());
            assert_eq!(
                post_mgr.poll_boot_confirm(120_000, &mut post_storage).await,
                Ok(Some(AlertEvent::Fault(FaultCode::OtaRolledBack)))
            );
            assert!(post_storage.rolled_back);
            assert!(!post_mgr.awaiting_boot_confirm());
        });
    }
}
