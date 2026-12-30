use core::pin::pin;

use rstart_proto::{
    AlertEvent, FaultCode, OtaChunkReq, OtaChunkResp, OtaManifest, RefusalReason, TelemetrySnapshot,
};

use super::board::Board;
use super::car::{Car, Guarded};
use super::saves::Saves;
use crate::{
    BleOtaEvent, BleOtaSession, BleRadio, CarFacts, ChunkOutcome, CommandAuthenticator,
    DataBudgetGovernor, HalError, OtaManager, OtaState,
};

/// How long the Mac's notice that its update is complete may take to leave the radio (ms).
const NOTICE_MAX_MS: u64 = 2_000;

/// Updates of the firmware, over the relay and over Bluetooth, and the check of a new image.
///
/// A request for the next part of an image goes to the caller, who sends it to the relay and
/// then calls [`OtaManager::note_request_sent`]. An error is a transfer that failed.
pub struct Updates<B: Board> {
    pub ota: OtaManager,
    slots: Guarded<B::Slots>,
    /// What the boot found out about the image, until it can be raised.
    boot_alert: Option<AlertEvent>,
    ble: BleOtaSession,
    radio: B::Radio,
    /// The radio's error in the last poll, which is not printed again.
    radio_error: Option<HalError>,
    /// The notice to the Mac has had its time by then.
    notice_until_ms: u64,
}

impl<B: Board> Updates<B> {
    /// Checks the image that runs since `boot_ms`. May write to flash, so no output may be on.
    pub(super) async fn open(
        mut ota: OtaManager,
        mut slots: B::Slots,
        ble: BleOtaSession,
        radio: B::Radio,
        boot_ms: u64,
    ) -> Self {
        let checked = ota.init_post_boot(boot_ms, &mut slots).await;
        Self {
            ota,
            slots: Guarded::new(slots),
            boot_alert: alert_of_check::<B>(checked),
            ble,
            radio,
            radio_error: None,
            notice_until_ms: 0,
        }
    }

    /// Goes on with the check of a new image: a packet from the relay in time confirms it,
    /// otherwise the image before it boots next. Returns the alert to raise. Both write to flash,
    /// so nothing happens while [`Car::outputs_busy`].
    pub(super) async fn check_image(&mut self, car: &Car<B>) -> Option<AlertEvent> {
        let permit = car.flash()?;
        let slots = self.slots.open(&permit);
        let checked = self.ota.poll_boot_confirm(car.now_ms(), slots).await;
        let alert = self.boot_alert.take().or(alert_of_check::<B>(checked))?;
        B::print(format_args!("update: {alert:?}"));
        Some(alert)
    }

    /// Begins an update over the relay. Returns the request for its first part.
    pub(super) async fn begin(
        &mut self,
        manifest: OtaManifest,
        car: &Car<B>,
    ) -> Result<OtaChunkReq, RefusalReason> {
        // May write the selection of the slot that boots.
        let permit = car.flash().ok_or(RefusalReason::OtaUnsafeState)?;
        let supervisor = &car.state.supervisor;
        let allowed = supervisor.update_allowed(car.now_ms(), &car.state.engine);
        let (ignition, vbat_mv) = (supervisor.state(), car.state.snap.vbat_mv);
        let slots = self.slots.open(&permit);
        self.ota
            .begin(manifest, ignition, allowed, vbat_mv, slots)
            .await
    }

    /// Ends a transfer, or takes back a staged image.
    pub(super) async fn abort(&mut self, car: &Car<B>) -> Result<(), RefusalReason> {
        match self.ota.state() {
            OtaState::Idle | OtaState::RolledBack => {}
            OtaState::Receiving { .. } => self.ota.abort(),
            OtaState::Staged { .. } => {
                let permit = car.flash().ok_or(RefusalReason::OtaUnsafeState)?;
                self.ota.cancel(self.slots.open(&permit)).await?;
            }
        }
        Ok(())
    }

    /// Writes a part of an image, ticking meanwhile: the check of the whole image after the last
    /// one takes a while. Returns the request for the next part. While [`Car::outputs_busy`] the
    /// part is dropped, and [`Self::request_again`] asks for it later.
    pub(super) async fn on_chunk(
        &mut self,
        chunk: &OtaChunkResp,
        car: &mut Car<B>,
    ) -> Result<Option<OtaChunkReq>, FaultCode> {
        let (ota, slots) = (&mut self.ota, &mut self.slots);
        let written = car
            .write_ticking(async |permit| ota.on_chunk(chunk, slots.open(&permit)).await)
            .await;
        match written {
            Some(Ok(ChunkOutcome::Next(request))) => return Ok(Some(request)),
            Some(Ok(ChunkOutcome::Staged)) => B::print(format_args!(
                "update: staged; restarting once parked and idle"
            )),
            Some(Err(code)) => {
                B::print(format_args!("update: failed ({code:?})"));
                return Err(code);
            }
            None | Some(Ok(ChunkOutcome::Ignored)) => {}
        }
        Ok(None)
    }

    /// The last request, to be sent again, when no answer has come for a while. Gives the
    /// transfer up after a few times, and at once when the data budget is used up (`over_cap`).
    pub(super) fn request_again(
        &mut self,
        now_ms: u64,
        over_cap: bool,
    ) -> Result<Option<OtaChunkReq>, FaultCode> {
        let request = self.ota.poll(now_ms, over_cap);
        match request {
            Ok(None) => {}
            Ok(Some(OtaChunkReq { offset, .. })) => B::print(format_args!(
                "update: chunk request sent again (offset {offset})"
            )),
            Err(code) => B::print(format_args!("update: download given up ({code:?})")),
        }
        request
    }

    /// Switches the radio on and off with the update window, and serves the owner's Mac while
    /// the window is open. A transfer writes to flash, so it waits while [`Car::outputs_busy`].
    pub(super) async fn poll_bluetooth(
        &mut self,
        car: &mut Car<B>,
        saves: &mut Saves<B>,
        budget: &mut DataBudgetGovernor,
        auth: &mut CommandAuthenticator,
        rng: &mut B::Rng,
        snapshot: TelemetrySnapshot,
    ) -> Result<(), FaultCode> {
        let now_ms = car.now_ms();
        let state = &mut car.state;
        let is_open = state
            .ble_window
            .is_ble_window_open(now_ms, &state.supervisor, &state.engine);
        let polled = if is_open {
            self.serve_mac(car, saves, budget, auth, rng, snapshot)
                .await
        } else if self.radio.is_enabled() {
            let close = self.ble.close(&mut self.radio, &mut self.ota);
            Some(car.guard(pin!(close)).await)
        } else {
            None
        };
        let Some(polled) = polled else { return Ok(()) };

        let error = polled.err();
        if let Some(error) = error.filter(|_| error != self.radio_error) {
            B::print(format_args!("bluetooth update: radio error ({error:?})"));
        }
        self.radio_error = error;
        match polled {
            Ok(Some(event)) => self.on_bluetooth_event(event, car.now_ms()),
            Ok(None) | Err(_) => Ok(()),
        }
    }

    /// `None` while [`Car::outputs_busy`].
    async fn serve_mac(
        &mut self,
        car: &mut Car<B>,
        saves: &mut Saves<B>,
        budget: &mut DataBudgetGovernor,
        auth: &mut CommandAuthenticator,
        rng: &mut B::Rng,
        snapshot: TelemetrySnapshot,
    ) -> Option<Result<Option<BleOtaEvent>, HalError>> {
        let now_ms = car.now_ms();
        let supervisor = &car.state.supervisor;
        let facts = CarFacts {
            now_ms,
            ignition_state: supervisor.state(),
            update_allowed: supervisor.update_allowed(now_ms, &car.state.engine),
            vbat_mv: car.state.snap.vbat_mv,
            snapshot,
        };
        let saved_counter = saves.state().cmd_counter;
        let mut counter = saved_counter;
        let Self {
            ota,
            slots,
            ble,
            radio,
            ..
        } = self;
        let polled = car
            .write_ticking(async |permit| {
                let slots = slots.open(&permit);
                ble.poll(&facts, &mut counter, radio, rng, auth, ota, slots)
                    .await
            })
            .await;
        if counter != saved_counter {
            // The command has run by now. A failed save is tried again later.
            let _ = saves.keep_counter(counter, car, budget).await;
        }
        polled
    }

    fn on_bluetooth_event(&mut self, event: BleOtaEvent, now_ms: u64) -> Result<(), FaultCode> {
        match event {
            BleOtaEvent::HandshakeCompleted => {
                B::print(format_args!("bluetooth update: client connected"));
            }
            BleOtaEvent::OtaStarted { version } => {
                B::print(format_args!("bluetooth update: receiving v{version}"));
            }
            BleOtaEvent::OtaAborted => B::print(format_args!("bluetooth update: aborted")),
            BleOtaEvent::OtaStaged { version } => {
                self.notice_until_ms = now_ms.saturating_add(NOTICE_MAX_MS);
                B::print(format_args!(
                    "bluetooth update: v{version} staged; restarting once parked and idle"
                ));
            }
            BleOtaEvent::OtaFailed(code) => {
                B::print(format_args!("bluetooth update: failed ({code:?})"));
                return Err(code);
            }
        }
        Ok(())
    }

    /// Switches the radio off at once, for an accepted start: the next pass of the main loop
    /// begins with the self-test, which takes seconds.
    pub(super) async fn close_bluetooth(&mut self) {
        let _ = self.ble.close(&mut self.radio, &mut self.ota).await;
    }

    /// The Mac knows that its update is complete, or has had the time to hear it: a restart may
    /// take the radio away.
    pub(super) fn bluetooth_done(&self, now_ms: u64) -> bool {
        !self.radio.tx_pending() || now_ms >= self.notice_until_ms
    }

    /// An update is on its way, a new image has yet to prove itself, or the radio is on.
    pub(super) fn is_busy(&self) -> bool {
        self.ota.state() != OtaState::Idle
            || self.ota.awaiting_boot_confirm()
            || self.radio.is_enabled()
    }

    /// The session with the owner's Mac, to look at.
    pub const fn bluetooth(&self) -> &BleOtaSession {
        &self.ble
    }
}

/// The alert that a step of the check of a new image raises. After an error the check goes on
/// later.
fn alert_of_check<B: Board>(checked: Result<Option<AlertEvent>, HalError>) -> Option<AlertEvent> {
    checked.unwrap_or_else(|e| {
        B::print(format_args!(
            "update: boot check failed ({e:?}); trying again"
        ));
        None
    })
}
