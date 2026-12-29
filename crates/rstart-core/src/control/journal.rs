//! Alerts and records, from when they are made until the relay has them.

use core::ops::Range;

use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash};
use rstart_proto::{AlertEvent, LogBody, LogEvent, Packet, StoredAlert, TelemetrySnapshot};

use super::board::Board;
use super::car::{Car, FlashPermit, Guarded};
use super::saves::Saves;
use crate::clock::mono_s;
use crate::uplink::Uplink;
use crate::{
    AlertPushResult, ClockSource, DataBudgetGovernor, IgnitionState, LogError, LogSeqStore,
    OfflineLog,
};

/// After moving items to flash fails, the wait before the next try (ms).
const RETRY_MS: u64 = 30_000;

/// The offline log, and what of it goes to the relay. An alert or a record stays in it until the
/// relay has acknowledged it ([`Self::on_ack`]). Only a full log loses its oldest records, and
/// one whose data is bad is erased.
pub struct Journal<B: Board> {
    log: Option<OfflineLog<B::Flash>>,
    /// The flash of a log with bad data, until that is erased.
    to_erase: Option<Guarded<B::Flash>>,
    /// Where the log keeps its alerts, and where its records.
    ranges: [Range<u32>; 2],
    uplink: Uplink,
    boot_id: u16,
    /// Where the time came from when it was last tied to this boot's seconds.
    anchored_from: Option<ClockSource>,
    /// No earlier than this: the next try after moving items to flash failed.
    retry_ms: u64,
    last_error: Option<LogError>,
}

impl<B: Board> Journal<B> {
    /// The log is in `ranges` of `flash`, first the alerts. Without `flash` this boot has none.
    /// Open it before [`Saves::save_at_boot`]: it moves the alert epoch on if an earlier boot
    /// used that one and could not save it.
    pub(super) async fn open(
        flash: Option<B::Flash>,
        ranges: [Range<u32>; 2],
        car: &Car<B>,
        saves: &mut Saves<B>,
    ) -> Self {
        let boot_id = saves.state().alert_epoch;
        let mut journal = Self {
            log: None,
            to_erase: None,
            ranges: ranges.clone(),
            uplink: Uplink::new(boot_id),
            boot_id,
            anchored_from: None,
            retry_ms: 0,
            last_error: None,
        };
        let Some(flash) = flash else { return journal };
        let permit = car.flash();
        let mut seq = saves.log_seq(permit.as_ref());
        let [alerts, records] = ranges;
        match OfflineLog::open(flash.clone(), alerts, records, &mut seq).await {
            Ok(log) => {
                B::print(format_args!(
                    "offline log: {} alerts, {} records held",
                    log.alert_count(),
                    log.record_count()
                ));
                for used in log.newest_epochs() {
                    saves.begin_epoch_after(used);
                }
                journal.boot_id = saves.state().alert_epoch;
                journal.uplink = Uplink::new(journal.boot_id);
                journal.log = Some(log);
            }
            Err(e) => {
                // After any other error the data may be intact, for the next boot.
                let erases = e.data_is_bad() && !saves.fault();
                let next = if erases {
                    "erasing it once idle"
                } else {
                    "left as it is"
                };
                B::print(format_args!("offline log: did not open ({e:?}); {next}"));
                journal.to_erase = erases.then(|| Guarded::new(flash));
            }
        }
        journal
    }

    /// The log, to look at.
    pub const fn log(&self) -> Option<&OfflineLog<B::Flash>> {
        self.log.as_ref()
    }

    /// For every pass of the main loop: moves to flash what could not be written before, erases a
    /// log with bad data, and ties this boot's seconds to the time once that is known.
    pub(super) async fn keep(&mut self, car: &mut Car<B>, saves: &mut Saves<B>) {
        self.flush(car, saves).await;
        self.erase_bad_log(car, saves).await;
        let wall = &car.state.wall;
        if self.log.is_some() && wall.anchor_due(self.anchored_from) {
            self.anchored_from = wall.source();
            self.anchor(car, saves).await;
        }
    }

    /// Moves to flash what could not be written before, and removes what the relay acknowledged
    /// meanwhile. After a failure not again for [`RETRY_MS`].
    pub(super) async fn flush(&mut self, car: &Car<B>, saves: &mut Saves<B>) {
        let now_ms = car.now_ms();
        if now_ms < self.retry_ms {
            return;
        }
        let flushed = self.flush_now(car, saves).await;
        if flushed.is_err() {
            self.retry_ms = now_ms.saturating_add(RETRY_MS);
        }
        self.note(flushed, "flush");
    }

    /// The last flush before a "sleep" or a "restart" (`what`). It waits for no pause.
    pub(super) async fn save_all(&mut self, car: &Car<B>, saves: &mut Saves<B>, what: &str) {
        if let Err(e) = self.flush_now(car, saves).await {
            B::print(format_args!(
                "offline log: flush before {what} failed ({e:?})"
            ));
        }
    }

    async fn flush_now(&mut self, car: &Car<B>, saves: &mut Saves<B>) -> Result<(), LogError> {
        let permit = car.flash();
        match with_permit(&mut self.log, permit.as_ref()) {
            Some(log) => log.flush(&mut saves.log_seq(permit.as_ref())).await,
            None => Ok(()),
        }
    }

    /// Once, with the car parked and idle, because it takes seconds.
    async fn erase_bad_log(&mut self, car: &mut Car<B>, saves: &mut Saves<B>) {
        if car.outputs_busy() || car.state.supervisor.state() != IgnitionState::Parked {
            return;
        }
        let Some(mut flash) = self.to_erase.take() else {
            return;
        };
        let ranges = self.ranges.clone();
        let erase = async |permit: FlashPermit<'_>| {
            let mut seq = saves.log_seq(Some(&permit));
            erase_and_open::<B>(flash.open(&permit), ranges, &mut seq).await
        };
        self.log = car.write_ticking(erase).await.flatten();
    }

    /// Stores an alert. An `Err` gives it back: there is no usable log, so only the caller can
    /// send it.
    pub(super) async fn alert(
        &mut self,
        alert: AlertEvent,
        snapshot: TelemetrySnapshot,
        car: &Car<B>,
        saves: &mut Saves<B>,
    ) -> Result<(), StoredAlert> {
        let alert_seq = saves.take_alert_seq();
        let stored = StoredAlert {
            alert_seq,
            boot_id: self.boot_id,
            mono_s: mono_s(car.now_ms()),
            alert,
            snapshot,
        };
        let permit = car.flash();
        let Some(log) = with_permit(&mut self.log, permit.as_ref()) else {
            return Err(stored);
        };
        let pushed = log.push_alert(stored).await;
        if pushed == Ok(AlertPushResult::Refused) {
            B::print(format_args!(
                "alert {alert_seq} ({}) refused: alert log and staging full ({} refused)",
                alert.name(),
                log.dropped_alerts()
            ));
        }
        self.note(pushed, "alert").ok_or(stored)?;
        // The relay may have acknowledged the last anchor, which removes it here. This one stays
        // until the alert is acknowledged: alerts go first.
        self.anchor(car, saves).await;
        Ok(())
    }

    /// Stores a record. Without a usable log it is lost.
    pub(super) async fn record(&mut self, body: LogBody, car: &Car<B>, saves: &mut Saves<B>) {
        let permit = car.flash();
        let Some(log) = with_permit(&mut self.log, permit.as_ref()) else {
            return;
        };
        let (at_s, mut seq) = (mono_s(car.now_ms()), saves.log_seq(permit.as_ref()));
        let pushed = log.push_record(body, self.boot_id, at_s, &mut seq).await;
        self.note(pushed, "record");
    }

    /// Ties this boot's seconds to the time, if that is known. The next boot needs it to tell how
    /// old an alert is.
    async fn anchor(&mut self, car: &Car<B>, saves: &mut Saves<B>) {
        if let Some(utc_unix) = car.state.wall.unix_s(car.now_ms()) {
            let anchor = LogBody::Event(LogEvent::Anchor { utc_unix });
            self.record(anchor, car, saves).await;
        }
    }

    /// What to send now, if anything: the oldest alert, else records. Ask only while there is a
    /// session.
    pub(super) async fn next_packet(
        &mut self,
        car: &Car<B>,
        budget: &mut DataBudgetGovernor,
    ) -> Option<Packet> {
        let permit = car.flash();
        let log = with_permit(&mut self.log, permit.as_ref())?;
        let (now_ms, wall) = (car.now_ms(), &car.state.wall);
        let packet = self.uplink.next_action(now_ms, wall, log, budget).await;
        self.note(packet, "uplink").flatten()
    }

    /// Takes an `AlertAck` or a `LogAck`: the relay has stored what it names.
    pub(super) async fn on_ack(&mut self, ack: &Packet, car: &Car<B>, saves: &mut Saves<B>) {
        let permit = car.flash();
        let Some(log) = with_permit(&mut self.log, permit.as_ref()) else {
            return;
        };
        match *ack {
            Packet::AlertAck { alert_seq } => {
                let removed = self.uplink.on_alert_ack(alert_seq, log).await;
                self.note(removed, "alert ack");
            }
            Packet::LogAck(ack) => {
                let mut seq = saves.log_seq(permit.as_ref());
                let removed = self.uplink.on_log_ack(ack, log, &mut seq).await;
                self.note(removed, "log ack");
            }
            _ => {}
        }
    }

    /// A new session, or the modem was away: what waits for an answer is sent again.
    pub(super) fn on_link_down(&mut self) {
        self.uplink.on_link_down();
    }

    /// An alert or records were sent and not acknowledged yet.
    pub(super) const fn awaiting_ack(&self) -> bool {
        self.uplink.awaiting_ack()
    }

    /// Every alert has been acknowledged.
    pub(super) fn alerts_settled(&self) -> bool {
        let log = self.log.as_ref();
        log.is_none_or(|log| self.uplink.alerts_settled(log))
    }

    /// An alert keeps the modem on LTE ([`Uplink::alert_holds_link`]).
    pub(super) fn alert_holds_link(&self) -> bool {
        let log = self.log.as_ref();
        log.is_some_and(|log| self.uplink.alert_holds_link(log))
    }

    /// The same, but only for an alert that can be sent. One that the flash does not give out
    /// never reaches the end of its timeout.
    pub(super) fn sendable_alert_waits(&self) -> bool {
        let log = self.log.as_ref();
        self.alert_holds_link() && log.is_some_and(|log| log.peek_alert().is_some())
    }

    /// Prints an error, but not the same one again and again.
    fn note<T>(&mut self, result: Result<T, LogError>, what: &str) -> Option<T> {
        if let Err(e) = result {
            if self.last_error.replace(e) != Some(e) {
                B::print(format_args!("offline log: {what} failed ({e:?})"));
            }
        }
        result.ok()
    }
}

/// The log, for one use. Without a permit it leaves flash alone and keeps new items in RAM.
fn with_permit<'a, F: MultiwriteNorFlash>(
    log: &'a mut Option<OfflineLog<F>>,
    permit: Option<&'a FlashPermit<'_>>,
) -> Option<&'a mut OfflineLog<F>> {
    let log = log.as_mut()?;
    log.set_flash_allowed(permit.is_some());
    Some(log)
}

async fn erase_and_open<B: Board>(
    flash: &mut B::Flash,
    ranges: [Range<u32>; 2],
    seq: &mut impl LogSeqStore,
) -> Option<OfflineLog<B::Flash>> {
    B::print(format_args!("offline log: erasing trk_log"));
    for range in ranges.clone() {
        if let Err(e) = flash.erase(range.start, range.end).await {
            B::print(format_args!(
                "offline log: erase failed ({e:?}); running without it"
            ));
            return None;
        }
    }
    let [alerts, records] = ranges;
    match OfflineLog::open(flash.clone(), alerts, records, seq).await {
        Ok(log) => {
            B::print(format_args!("offline log: erased and opened"));
            Some(log)
        }
        Err(e) => {
            B::print(format_args!(
                "offline log: still does not open ({e:?}); running without it"
            ));
            None
        }
    }
}
