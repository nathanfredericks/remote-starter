//! Clock-driven sender for the [`OfflineLog`]: decides what to send next and handles acks.
//! It does no network I/O; the caller sends the returned [`Packet`] and feeds acks back.
//!
//! - Alerts go first and are never budget-gated: the oldest unacknowledged alert is sent
//!   stop-and-wait, re-sent after a retransmission timeout (RTO) that starts at
//!   [`UPLINK_RTO_INITIAL_MS`] and doubles up to [`UPLINK_RTO_MAX_MS`]. No record chunk
//!   is sent while the log holds an unacknowledged alert.
//! - Records go as [`LogChunk`]s, also stop-and-wait: at most one unacknowledged chunk,
//!   with `prev_last_seq` = the relay's acknowledged cursor. The relay accepts a chunk whose
//!   `prev_last_seq` is above its cursor (it then reports `gap_hint`), so a second chunk in
//!   flight could overtake a lost first one and skip its records for good. On RTO the same
//!   range is refilled from the log and re-sent; RTO doubles to the cap and resets on
//!   progress. Chunks go at most one per [`BACKLOG_MIN_INTERVAL_MS`] and only while the
//!   data budget is below its throttle threshold.

use embedded_storage_async::nor_flash::MultiwriteNorFlash;
use rstart_proto::{LogAck, LogChunk, LogStream, Packet, StoredAlert};

use crate::clock::{mono_s, WallClock};
use crate::net::DataBudgetGovernor;
use crate::offline_log::{GapFlag, LogError, OfflineLog};
use crate::storage::LogSeqStore;

/// First retransmission timeout (ms).
pub const UPLINK_RTO_INITIAL_MS: u64 = 6_000;

/// Retransmission timeout cap (ms).
pub const UPLINK_RTO_MAX_MS: u64 = 60_000;

/// Minimum spacing of record chunk sends (ms).
pub const BACKLOG_MIN_INTERVAL_MS: u64 = 500;

/// How long after link-up an alert from an earlier boot waits for the wall clock (ms). The relay
/// sends the time right after the handshake.
pub const TIME_WAIT_MS: u64 = 10_000;

/// `AlertPush::age_s` when the age cannot be worked out.
pub const AGE_UNKNOWN: u32 = u32::MAX;

/// Sender state machine for alerts and record chunks.
pub struct Uplink {
    boot_id: u16,
    /// First call with the link up since it was last down.
    link_since_ms: Option<u64>,
    /// Alert in flight: seq and last send time.
    alert_inflight: Option<(u32, u64)>,
    alert_rto_ms: u64,
    /// Relay's acknowledged-through record seq as far as we know (`None` until the first
    /// chunk or ack this boot).
    cursor: Option<u32>,
    /// When the record chunk in flight was last sent.
    chunk_sent_ms: Option<u64>,
    rto_ms: u64,
    last_chunk_ms: Option<u64>,
    gap: GapFlag,
    gap_epoch: u32,
}

impl Uplink {
    /// Creates a sender for the current boot `boot_id` (the `boot_id` records and alerts
    /// of this boot are stored with).
    pub const fn new(boot_id: u16) -> Self {
        Self {
            boot_id,
            link_since_ms: None,
            alert_inflight: None,
            alert_rto_ms: UPLINK_RTO_INITIAL_MS,
            cursor: None,
            chunk_sent_ms: None,
            rto_ms: UPLINK_RTO_INITIAL_MS,
            last_chunk_ms: None,
            gap: GapFlag::Off,
            gap_epoch: 0,
        }
    }

    /// Age of `alert` at `now_ms` in seconds. Same boot: from the monotonic clock
    /// (`now_ms / 1000 - alert.mono_s`, so `mono_s` must come from the same clock). Earlier
    /// boot: from that boot's anchor in `log` and the current wall clock, when both are
    /// known. Otherwise [`AGE_UNKNOWN`].
    pub fn alert_age_s<F: MultiwriteNorFlash>(
        &self,
        alert: &StoredAlert,
        now_ms: u64,
        clock: &WallClock,
        log: &OfflineLog<F>,
    ) -> u32 {
        if alert.boot_id == self.boot_id {
            return mono_s(now_ms).saturating_sub(alert.mono_s);
        }
        match (clock.unix_s(now_ms), log.anchor_for(alert.boot_id)) {
            (Some(now_utc), Some(a)) => {
                let raised = i64::from(a.utc_unix) + i64::from(alert.mono_s) - i64::from(a.mono_s);
                let age = i64::from(now_utc) - raised;
                if age < 0 {
                    AGE_UNKNOWN
                } else {
                    u32::try_from(age)
                        .unwrap_or(AGE_UNKNOWN - 1)
                        .min(AGE_UNKNOWN - 1)
                }
            }
            _ => AGE_UNKNOWN,
        }
    }

    /// Whether to hold `alert` back because only the current time is missing for its age. The
    /// relay keeps the first copy it gets, and sends no notification for one of unknown age.
    fn waits_for_time<F: MultiwriteNorFlash>(
        &self,
        alert: &StoredAlert,
        link_ms: u64,
        clock: &WallClock,
        log: &OfflineLog<F>,
    ) -> bool {
        link_ms < TIME_WAIT_MS
            && !clock.is_known()
            && alert.boot_id != self.boot_id
            && log.anchor_for(alert.boot_id).is_some()
    }

    /// What to send now, if anything. Call it every loop iteration (and right after
    /// pushing an alert) while the link is up; send the packet and account its bytes in
    /// `budget`.
    pub async fn next_action<F: MultiwriteNorFlash>(
        &mut self,
        now_ms: u64,
        clock: &WallClock,
        log: &mut OfflineLog<F>,
        budget: &mut DataBudgetGovernor,
    ) -> Result<Option<Packet>, LogError> {
        let link_ms = now_ms.saturating_sub(*self.link_since_ms.get_or_insert(now_ms));
        if let Some(alert) = log.peek_alert() {
            match self.alert_inflight {
                Some((seq, at)) if seq == alert.alert_seq => {
                    if now_ms < at.saturating_add(self.alert_rto_ms) {
                        return Ok(None);
                    }
                    self.alert_rto_ms = (self.alert_rto_ms * 2).min(UPLINK_RTO_MAX_MS);
                }
                _ if self.waits_for_time(&alert, link_ms, clock, log) => return Ok(None),
                _ => {}
            }
            self.alert_inflight = Some((alert.alert_seq, now_ms));
            return Ok(Some(Packet::AlertPush {
                alert_seq: alert.alert_seq,
                boot_id: alert.boot_id,
                age_s: self.alert_age_s(&alert, now_ms, clock, log),
                alert: alert.alert,
                snapshot: alert.snapshot,
            }));
        }
        // The next flush brings a hidden alert to light. It goes first too: once the relay has
        // the anchor among the records, the next boot could not tell how old the alert is.
        if log.alert_count() > 0 {
            return Ok(None);
        }

        if !log.flash_allowed() || log.flash_record_count() == 0 {
            return Ok(None);
        }
        if let Some(t) = self.last_chunk_ms {
            if now_ms < t.saturating_add(BACKLOG_MIN_INTERVAL_MS) {
                return Ok(None);
            }
        }
        if !budget.allow_optional_telemetry(now_ms) {
            return Ok(None);
        }
        let retransmit = match self.chunk_sent_ms {
            Some(at) if now_ms < at.saturating_add(self.rto_ms) => return Ok(None),
            Some(_) => true,
            None => false,
        };
        let cursor = match self.cursor {
            Some(c) => c,
            None => {
                let c = log.first_record_seq().saturating_sub(1);
                self.cursor = Some(c);
                c
            }
        };
        if self.gap == GapFlag::Off && log.history_gap() {
            self.gap = GapFlag::Pending;
            self.gap_epoch = log.gap_epoch();
        }
        let mut chunk = LogChunk::new(self.boot_id, mono_s(now_ms), cursor);
        log.fill_chunk(&mut chunk, &mut self.gap).await?;
        if chunk.is_empty() {
            return Ok(None);
        }
        if retransmit {
            self.rto_ms = (self.rto_ms * 2).min(UPLINK_RTO_MAX_MS);
        }
        self.chunk_sent_ms = Some(now_ms);
        self.last_chunk_ms = Some(now_ms);
        Ok(Some(Packet::LogPush(chunk)))
    }

    /// Handles `AlertAck { alert_seq }`: stops the alert's retransmission and pops it. After an
    /// `Err` the next flush pops it.
    pub async fn on_alert_ack<F: MultiwriteNorFlash>(
        &mut self,
        alert_seq: u32,
        log: &mut OfflineLog<F>,
    ) -> Result<(), LogError> {
        if matches!(self.alert_inflight, Some((s, _)) if s == alert_seq) {
            self.alert_inflight = None;
            self.alert_rto_ms = UPLINK_RTO_INITIAL_MS;
        }
        log.ack_alert(alert_seq).await
    }

    /// Handles a cumulative [`LogAck`] (an `Alerts` stream ack is treated as
    /// [`Self::on_alert_ack`]); `gap_hint` is informational only. Let `A` be
    /// `acked_through_seq` and `C` our cursor:
    /// - `A <= C`: a duplicate or stale ack, ignored (an unanswered chunk is re-sent on RTO).
    /// - `A > C`: records `<= A` are popped, the chunk in flight is settled (if `A` is below
    ///   its last seq the relay stored nothing new and the next chunk starts at `A + 1`), RTO
    ///   resets. This also covers records sent before a reboot.
    /// - `A` at or above the next seq this device would assign (the device's seqs restarted
    ///   below the relay's cursor, e.g. after its flash was wiped): the next seq is bumped to
    ///   `A + 1` and persisted, and every queued record (all `<= A`) is dropped as acked.
    ///
    /// After an `Err` the next flush pops the records, and the next one written saves the seq.
    pub async fn on_log_ack<F: MultiwriteNorFlash, S: LogSeqStore>(
        &mut self,
        ack: LogAck,
        log: &mut OfflineLog<F>,
        seq_store: &mut S,
    ) -> Result<(), LogError> {
        if ack.stream == LogStream::Alerts {
            return self.on_alert_ack(ack.acked_through_seq, log).await;
        }
        let a = ack.acked_through_seq;
        if matches!(self.cursor, Some(c) if a <= c) {
            return Ok(());
        }
        self.cursor = Some(a);
        self.chunk_sent_ms = None;
        self.rto_ms = UPLINK_RTO_INITIAL_MS;
        if let GapFlag::OnSeq(s) = self.gap {
            if s <= a {
                log.clear_history_gap(self.gap_epoch);
                self.gap = GapFlag::Off;
            }
        }
        let bumped = log.bump_next_seq(a.saturating_add(1), seq_store).await;
        let popped = log.ack_records_through(a).await;
        bumped.and(popped.map(|_| ()))
    }

    /// Link lost: forget what is in flight. The oldest alert and the chunk after the
    /// acknowledged cursor are re-sent once the link is back. Their timeouts stay: a relay
    /// that cannot store them gets them no more often for a new session.
    pub fn on_link_down(&mut self) {
        self.link_since_ms = None;
        self.alert_inflight = None;
        self.chunk_sent_ms = None;
        self.last_chunk_ms = None;
    }

    /// An alert or a record chunk has been sent and not yet acknowledged.
    pub const fn awaiting_ack(&self) -> bool {
        self.alert_inflight.is_some() || self.chunk_sent_ms.is_some()
    }

    /// Every alert has been acknowledged, a hidden one too (safe to hibernate as far as alerts
    /// go).
    pub fn alerts_settled<F: MultiwriteNorFlash>(&self, log: &OfflineLog<F>) -> bool {
        log.alert_count() == 0
    }

    /// Whether an unacknowledged alert keeps the modem on LTE. No longer once its timeout has
    /// reached the cap, 90 s after the first send: a relay that cannot store it may still answer
    /// keepalives, so the session goes on, and the parked fix cannot wait for that.
    pub fn alert_holds_link<F: MultiwriteNorFlash>(&self, log: &OfflineLog<F>) -> bool {
        !self.alerts_settled(log) && self.alert_rto_ms < UPLINK_RTO_MAX_MS
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use core::ops::Range;
    use std::vec;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use rstart_proto::{AlertEvent, LogBody, LogEvent, TelemetrySnapshot, ValidityFlags};

    use super::*;
    use crate::clock::ClockSource;
    use crate::config::{CanProfileConfig, NetOtaConfig};
    use crate::offline_log::{MemFlash, MEM_FLASH_PAGE, STAGED_RECORDS};
    use crate::session::SessionWatch;
    use crate::storage::PersistentState;
    use crate::testing::{InMemoryStateStore, Relay};

    const PAGE: u32 = MEM_FLASH_PAGE as u32;
    const ALERTS: Range<u32> = 0..2 * PAGE;
    const RECORDS: Range<u32> = 2 * PAGE..6 * PAGE;

    struct Rig<'a> {
        log: OfflineLog<MemFlash<'a>>,
        up: Uplink,
        store: InMemoryStateStore,
        budget: DataBudgetGovernor,
        clock: WallClock,
    }

    impl<'a> Rig<'a> {
        fn new(mem: &'a mut [u8], store: InMemoryStateStore, boot: u16) -> Self {
            let mut store = store;
            let log = block_on(OfflineLog::open(
                MemFlash::new(mem),
                ALERTS,
                RECORDS,
                &mut store,
            ))
            .unwrap();
            Self {
                log,
                up: Uplink::new(boot),
                store,
                budget: DataBudgetGovernor::new(0),
                clock: WallClock::new(),
            }
        }

        fn records(&mut self, n: u32) {
            for i in 0..n {
                let body = LogBody::Telem(TelemetrySnapshot {
                    vbat_mv: i as u16,
                    ..Default::default()
                });
                block_on(self.log.push_record(body, 1, i, &mut self.store)).unwrap();
            }
        }

        fn anchor(&mut self, boot: u16, mono_s: u32, utc_unix: u32) {
            let body = LogBody::Event(LogEvent::Anchor { utc_unix });
            block_on(self.log.push_record(body, boot, mono_s, &mut self.store)).unwrap();
        }

        fn alert(&mut self, seq: u32, mono_s: u32, boot: u16) {
            let a = StoredAlert {
                alert_seq: seq,
                boot_id: boot,
                mono_s,
                alert: AlertEvent::RemoteStartExpired,
                snapshot: TelemetrySnapshot::default(),
            };
            block_on(self.log.push_alert(a)).unwrap();
        }

        fn next(&mut self, now: u64) -> Option<Packet> {
            block_on(
                self.up
                    .next_action(now, &self.clock, &mut self.log, &mut self.budget),
            )
            .unwrap()
        }

        fn deliver(&mut self, ack: Packet) {
            block_on(async {
                match ack {
                    Packet::LogAck(a) => {
                        self.up.on_log_ack(a, &mut self.log, &mut self.store).await
                    }
                    Packet::AlertAck { alert_seq } => {
                        self.up.on_alert_ack(alert_seq, &mut self.log).await
                    }
                    _ => Ok(()),
                }
            })
            .unwrap();
        }

        /// Runs a lossless exchange with `relay` until nothing is left to send.
        fn drain(&mut self, relay: &mut Relay, mut now: u64) -> u64 {
            for _ in 0..10_000 {
                now += BACKLOG_MIN_INTERVAL_MS;
                match self.next(now) {
                    Some(p) => {
                        if let Some(ack) = relay.handle(&p) {
                            self.deliver(ack);
                        }
                    }
                    None if self.log.is_empty() => return now,
                    None => {}
                }
            }
            panic!("drain did not finish");
        }
    }

    fn chunk(p: Option<Packet>) -> LogChunk {
        match p {
            Some(Packet::LogPush(c)) => c,
            other => panic!("expected LogPush, got {other:?}"),
        }
    }

    /// How many records of `chunk` tell of a loss before them.
    fn flagged(chunk: &LogChunk) -> usize {
        chunk
            .records()
            .filter(|r| matches!(r.body, LogBody::Telem(s) if s.flags & ValidityFlags::HISTORY_GAP != 0))
            .count()
    }

    fn mem() -> Vec<u8> {
        vec![0xFF; 6 * MEM_FLASH_PAGE]
    }

    #[test]
    fn alerts_go_first_and_block_records_until_acked() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(5);
        rig.alert(1, 0, 1);
        rig.alert(2, 0, 1);
        let p = rig.next(10_000).unwrap();
        assert!(matches!(
            p,
            Packet::AlertPush {
                alert_seq: 1,
                age_s: 10,
                ..
            }
        ));
        assert_eq!(
            rig.next(10_500),
            None,
            "stop-and-wait: nothing until the ack"
        );
        rig.deliver(Packet::AlertAck { alert_seq: 1 });
        assert!(matches!(
            rig.next(10_600),
            Some(Packet::AlertPush { alert_seq: 2, .. })
        ));
        rig.deliver(Packet::AlertAck { alert_seq: 2 });
        assert!(rig.up.alerts_settled(&rig.log));
        assert_eq!(chunk(rig.next(10_700)).first_seq(), 1);
    }

    #[test]
    fn alert_rto_doubles_to_cap() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.alert(7, 0, 1);
        let mut t = 0;
        assert!(rig.next(t).is_some());
        let mut gaps = Vec::new();
        for _ in 0..6 {
            let rto = rig.up.alert_rto_ms;
            assert_eq!(rig.next(t + rto - 1), None);
            t += rto;
            assert!(matches!(
                rig.next(t),
                Some(Packet::AlertPush { alert_seq: 7, .. })
            ));
            gaps.push(rto);
        }
        assert_eq!(gaps, vec![6_000, 12_000, 24_000, 48_000, 60_000, 60_000]);
        rig.deliver(Packet::AlertAck { alert_seq: 7 });
        assert_eq!(rig.up.alert_rto_ms, UPLINK_RTO_INITIAL_MS);
    }

    #[test]
    fn a_new_session_keeps_the_timeouts_until_an_ack() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(5);
        assert!(rig.next(0).is_some());
        assert!(rig.next(6_000).is_some());
        rig.alert(1, 0, 1);
        assert!(rig.next(6_100).is_some());
        assert!(rig.next(12_100).is_some());
        rig.up.on_link_down();
        assert_eq!((rig.up.alert_rto_ms, rig.up.rto_ms), (12_000, 12_000));
        // Sent at once, and only then does the wait go on.
        assert!(matches!(rig.next(20_000), Some(Packet::AlertPush { .. })));
        assert_eq!(rig.next(31_999), None);
        rig.deliver(Packet::AlertAck { alert_seq: 1 });
        assert_eq!(rig.up.alert_rto_ms, UPLINK_RTO_INITIAL_MS);
    }

    #[test]
    fn an_alert_the_relay_cannot_store_lets_go_of_the_modem_in_time_for_the_parked_fix() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        let mut watch = SessionWatch::default();
        rig.alert(1, 0, 1);
        let mut held_s = 0;
        for t in (0..CanProfileConfig::default_config().trip_end_fix_timeout_ms).step_by(1_000) {
            rig.next(t);
            // It answers the keepalives, so the session does not end.
            if t % 60_000 == 0 {
                watch.on_packet(t, &Packet::TimeSync { unix_s: 0 });
            }
            assert!(!watch.is_dead(t, rig.up.awaiting_ack()));
            held_s += u32::from(rig.up.alert_holds_link(&rig.log));
        }
        assert_eq!(held_s, 90);

        // Once the relay stores again, the next alert goes before the fix.
        rig.deliver(Packet::AlertAck { alert_seq: 1 });
        rig.alert(2, 300, 1);
        assert!(rig.up.alert_holds_link(&rig.log));
    }

    #[test]
    fn alert_age_across_boots() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            5,
        );
        rig.alert(1, 100, 4);
        // Unknown: no anchor for boot 4, wall clock unknown.
        assert!(matches!(
            rig.next(0),
            Some(Packet::AlertPush {
                age_s: AGE_UNKNOWN,
                ..
            })
        ));
        rig.anchor(4, 50, 1_800_000_000);
        assert!(matches!(
            rig.next(6_000),
            Some(Packet::AlertPush {
                age_s: AGE_UNKNOWN,
                ..
            })
        ));
        rig.clock.set(0, 1_800_001_000, ClockSource::Relay);
        // Raised at 1_800_000_050; now (18 s) 1_800_001_018.
        assert!(matches!(
            rig.next(18_000),
            Some(Packet::AlertPush { age_s: 968, .. })
        ));
    }

    #[test]
    fn an_alert_gets_its_age_from_the_last_anchor_of_its_boot() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            5,
        );
        rig.alert(1, 100, 4);
        rig.anchor(4, 40, 1_700_000_000);
        rig.anchor(4, 50, 1_800_000_000);
        rig.anchor(3, 50, 1_750_000_000);
        // Raised at 1_800_000_050.
        rig.clock.set(0, 1_800_001_050, ClockSource::Relay);
        assert!(matches!(
            rig.next(0),
            Some(Packet::AlertPush { age_s: 1_000, .. })
        ));
        // A time before that cannot be right.
        rig.clock.set(6_000, 1_800_000_000, ClockSource::Relay);
        assert!(matches!(
            rig.next(6_000),
            Some(Packet::AlertPush {
                age_s: AGE_UNKNOWN,
                ..
            })
        ));
    }

    /// A log with alert 1 raised in boot 4 and never acknowledged, opened again in boot 5.
    fn after_a_reset(mem: &mut [u8]) -> Rig<'_> {
        let mut rig = Rig::new(mem, InMemoryStateStore::new(PersistentState::default()), 4);
        rig.anchor(4, 50, 1_800_000_000);
        // The relay has that anchor, so the log no longer does: the alert brings another.
        rig.drain(&mut Relay::default(), 60_000);
        rig.alert(1, 100, 4);
        rig.anchor(4, 100, 1_800_000_050);
        let store = rig.store;
        Rig::new(mem, store, 5)
    }

    #[test]
    fn an_alert_from_before_a_reset_waits_for_the_time() {
        let mut m = mem();
        let mut rig = after_a_reset(&mut m);
        assert_eq!(rig.next(3_000), None);
        rig.clock.set(3_500, 1_800_000_110, ClockSource::Relay);
        assert!(matches!(
            rig.next(3_500),
            Some(Packet::AlertPush { age_s: 60, .. })
        ));
    }

    #[test]
    fn an_alert_from_before_a_reset_goes_without_the_time_after_a_while() {
        let mut m = mem();
        let mut rig = after_a_reset(&mut m);
        assert_eq!(rig.next(3_000), None);
        assert_eq!(rig.next(3_000 + TIME_WAIT_MS - 1), None);
        assert!(matches!(
            rig.next(3_000 + TIME_WAIT_MS),
            Some(Packet::AlertPush {
                age_s: AGE_UNKNOWN,
                ..
            })
        ));
    }

    #[test]
    fn an_alert_from_before_a_reset_waits_for_the_time_in_every_session() {
        let mut m = mem();
        let mut rig = after_a_reset(&mut m);
        assert_eq!(rig.next(0), None);
        assert_eq!(rig.next(3_000), None);
        rig.up.on_link_down();
        assert_eq!(rig.next(60_000), None);
        rig.clock.set(60_500, 1_800_000_110, ClockSource::Relay);
        assert!(matches!(
            rig.next(60_500),
            Some(Packet::AlertPush { age_s: 60, .. })
        ));
    }

    #[test]
    fn record_rto_doubles_to_cap() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(5);
        assert!(!rig.up.awaiting_ack());
        let mut t = 0;
        assert_eq!(chunk(rig.next(t)).first_seq(), 1);
        for rto in [6_000, 12_000, 24_000, 48_000, 60_000, 60_000] {
            assert!(rig.up.awaiting_ack());
            assert_eq!(rig.next(t + rto - 1), None);
            t += rto;
            assert_eq!(chunk(rig.next(t)).first_seq(), 1);
        }
    }

    #[test]
    fn records_stop_and_wait_with_rto_backoff() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(100);
        let c1 = chunk(rig.next(0));
        assert_eq!((c1.prev_last_seq, c1.first_seq()), (0, 1));
        assert!(rig.up.chunk_sent_ms.is_some());
        assert_eq!(rig.next(500), None, "one chunk in flight at most");
        assert_eq!(rig.next(5_999), None);
        // RTO: the same range again, refilled from the log.
        let again = chunk(rig.next(6_000));
        assert_eq!(again.record_bytes(), c1.record_bytes());
        assert_eq!(again.prev_last_seq, c1.prev_last_seq);
        assert_eq!(rig.up.rto_ms, 12_000);
        assert_eq!(rig.next(17_999), None);
        assert!(rig.next(18_000).is_some());
        assert_eq!(rig.up.rto_ms, 24_000);
        // Progress: cumulative ack pops, resets the RTO, next chunk follows the cursor.
        let mut relay = Relay::default();
        let ack = relay.handle(&Packet::LogPush(c1)).unwrap();
        rig.deliver(ack);
        assert_eq!(rig.up.rto_ms, UPLINK_RTO_INITIAL_MS);
        assert_eq!(rig.log.first_record_seq(), c1.last_seq() + 1);
        assert_eq!(rig.next(18_400), None, "500 ms pacing");
        let c2 = chunk(rig.next(18_500));
        assert_eq!(c2.prev_last_seq, c1.last_seq());
        assert_eq!(c2.first_seq(), c1.last_seq() + 1);
    }

    #[test]
    fn stale_duplicate_and_bogus_acks() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(60);
        let c1 = chunk(rig.next(0));
        let ack = |s: u32, gap_hint: bool| {
            Packet::LogAck(LogAck {
                stream: LogStream::Records,
                acked_through_seq: s,
                gap_hint,
            })
        };
        rig.deliver(ack(c1.last_seq(), false));
        let c2 = chunk(rig.next(500));
        // A stale lower ack and a duplicate are ignored; gap_hint is informational.
        rig.deliver(ack(3, true));
        rig.deliver(ack(c1.last_seq(), true));
        assert_eq!(rig.up.cursor, Some(c1.last_seq()));
        assert!(rig.up.chunk_sent_ms.is_some());
        // An ack below the chunk's last seq (relay stored nothing new past it) settles it;
        // the next chunk starts right after the ack.
        rig.deliver(ack(c2.first_seq() + 1, false));
        let c3 = chunk(rig.next(1_000));
        assert_eq!(c3.prev_last_seq, c2.first_seq() + 1);
        assert_eq!(c3.first_seq(), c2.first_seq() + 2);
        // Link drop: the chunk in flight is forgotten and re-sent from the cursor.
        rig.up.on_link_down();
        assert_eq!(chunk(rig.next(1_100)).first_seq(), c3.first_seq());
    }

    #[test]
    fn an_ack_of_the_alert_stream_removes_no_record() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        let seq = 1 << 16 | 1;
        rig.records(5);
        rig.alert(seq, 0, 1);
        rig.deliver(Packet::LogAck(LogAck {
            stream: LogStream::Alerts,
            acked_through_seq: seq,
            gap_hint: false,
        }));
        assert_eq!((rig.log.alert_count(), rig.log.record_count()), (0, 5));
    }

    #[test]
    fn relay_cursor_ahead_of_device_seqs_bumps_next_seq() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(10);
        let mut relay = Relay {
            cursor: 5_000,
            ..Default::default()
        };
        // prev 0 < relay cursor: nothing stored, cursor re-acked.
        let p = rig.next(0).unwrap();
        let ack = relay.handle(&p).unwrap();
        rig.deliver(ack);
        assert!(relay.records.is_empty());
        assert_eq!(rig.log.record_count(), 0, "queued records dropped as acked");
        assert_eq!(rig.log.last_seq(), 5_000);
        rig.records(3);
        rig.drain(&mut relay, 1_000);
        assert_eq!(
            relay.records.iter().map(|r| r.0).collect::<Vec<_>>(),
            vec![5_001, 5_002, 5_003]
        );
        assert!(block_on(rig.store.load_log_seq()).unwrap().seq_ceiling > 5_001);
    }

    #[test]
    fn budget_gates_backlog_but_not_alerts() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        let mut cfg = NetOtaConfig::default_config();
        cfg.budget_throttle_bytes = 1_000;
        rig.budget = DataBudgetGovernor::with_config(0, cfg);
        rig.budget.record_datagram(0, 2_000);
        rig.records(10);
        assert_eq!(rig.next(0), None);
        rig.alert(1, 0, 1);
        assert!(matches!(rig.next(1), Some(Packet::AlertPush { .. })));
        rig.deliver(Packet::AlertAck { alert_seq: 1 });
        assert_eq!(rig.next(1_000), None);
    }

    #[test]
    fn full_drain_in_order_with_history_gap_once() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(600); // overflows the 4-page record range
        assert!(rig.log.history_gap());
        let first = rig.log.first_record_seq();
        let mut relay = Relay::default();
        rig.drain(&mut relay, 0);
        let seqs: Vec<u32> = relay.records.iter().map(|r| r.0).collect();
        assert_eq!(seqs, (first..=600).collect::<Vec<_>>());
        let flagged: Vec<u32> = relay.records.iter().filter(|r| r.1).map(|r| r.0).collect();
        assert_eq!(
            flagged,
            vec![first],
            "HISTORY_GAP on exactly the first record after the gap"
        );
        assert!(!rig.log.history_gap());
        assert!(rig.log.is_empty());
        // More records later carry no flag.
        rig.records(5);
        rig.drain(&mut relay, 100_000);
        assert_eq!(relay.records.iter().filter(|r| r.1).count(), 1);
    }

    #[test]
    fn each_loss_is_told_once() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        let mut relay = Relay::default();
        for now in [0, 100_000] {
            rig.records(600); // overflows the 4-page record range
            rig.drain(&mut relay, now);
        }
        assert_eq!(relay.records.iter().filter(|r| r.1).count(), 2);
    }

    #[test]
    fn gap_flag_survives_retransmission() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(600);
        let c1 = chunk(rig.next(0));
        let c1b = chunk(rig.next(6_000));
        assert_eq!((flagged(&c1), flagged(&c1b)), (1, 1));
        assert!(
            rig.log.history_gap(),
            "cleared only once the flagged record is acked"
        );
    }

    #[test]
    fn a_loss_is_told_again_until_the_flagged_record_is_acked() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        let ack = |s: u32| {
            Packet::LogAck(LogAck {
                stream: LogStream::Records,
                acked_through_seq: s,
                gap_hint: false,
            })
        };
        rig.records(600); // overflows the 4-page record range
        for _ in 0..3 {
            rig.anchor(1, 0, 1_800_000_000);
        }
        rig.deliver(ack(600));
        rig.records(1);
        // Only a telemetry record can carry the flag, and that is the last of the chunk.
        assert_eq!(flagged(&chunk(rig.next(0))), 1);
        rig.deliver(ack(602));
        assert_eq!(flagged(&chunk(rig.next(1_000))), 1);
    }

    #[test]
    fn a_loss_while_the_one_before_is_told_is_told_too() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(600); // overflows the 4-page record range
        let sent = chunk(rig.next(0));
        assert_eq!(flagged(&sent), 1);
        rig.records(300);
        let ack = Relay::default().handle(&Packet::LogPush(sent));
        rig.deliver(ack.expect("an ack"));
        assert!(rig.log.history_gap());
        assert_eq!(flagged(&chunk(rig.next(1_000))), 1);
    }

    #[test]
    fn a_loss_that_grows_while_flash_is_off_limits_is_told_once() {
        let mut m = mem();
        let mut rig = Rig::new(
            &mut m,
            InMemoryStateStore::new(PersistentState::default()),
            1,
        );
        rig.records(600); // overflows the 4-page record range
        rig.log.set_flash_allowed(false);
        rig.records(STAGED_RECORDS as u32 + 1);
        assert_eq!(rig.next(0), None);
        rig.records(1);
        rig.log.set_flash_allowed(true);
        let sent = chunk(rig.next(1_000));
        assert_eq!(flagged(&sent), 1);
        let ack = Relay::default().handle(&Packet::LogPush(sent));
        rig.deliver(ack.expect("an ack"));
        assert!(!rig.log.history_gap());
    }

    #[test]
    fn a_loss_is_not_told_with_a_record_the_relay_may_have() {
        for restarts in [false, true] {
            let mut m = mem();
            let mut rig = Rig::new(
                &mut m,
                InMemoryStateStore::new(PersistentState::default()),
                1,
            );
            rig.records(4);
            let mut relay = Relay::default();
            relay.handle(&rig.next(0).expect("records")); // and its answer is lost
            rig.log.set_flash_allowed(false);
            rig.records(STAGED_RECORDS as u32 + 1);
            rig.log.set_flash_allowed(true);
            block_on(rig.log.flush(&mut rig.store)).unwrap();
            if restarts {
                let store = rig.store;
                rig = Rig::new(&mut m, store, 2);
            }
            rig.drain(&mut relay, 0);
            rig.records(1);
            rig.drain(&mut relay, 100_000);

            // Record 5 is lost. After a restart the car cannot tell what it sent before.
            let tells = if restarts { rig.log.last_seq() } else { 6 };
            let flagged: Vec<u32> = relay.records.iter().filter(|r| r.1).map(|r| r.0).collect();
            assert_eq!(flagged, [tells]);
            assert!(!rig.log.history_gap());
        }
    }

    #[test]
    fn reboot_mid_backlog_continues_without_duplicates() {
        let mut m = mem();
        let mut relay = Relay::default();
        let store = {
            let mut rig = Rig::new(
                &mut m,
                InMemoryStateStore::new(PersistentState::default()),
                1,
            );
            rig.records(200);
            rig.alert(1, 0, 1);
            rig.alert(2, 0, 1);
            // Alert 1 delivered, its ack lost; then two chunks, the second's ack lost.
            let p = rig.next(0).unwrap();
            relay.handle(&p);
            let c = rig.next(6_000).unwrap();
            let a = relay.handle(&c).unwrap();
            rig.deliver(a);
            let p = rig.next(6_100).unwrap();
            let a = relay.handle(&p).unwrap();
            rig.deliver(a);
            let c = rig.next(7_000).unwrap();
            let a = relay.handle(&c).unwrap();
            rig.deliver(a);
            let c = rig.next(8_000).unwrap();
            relay.handle(&c);
            rig.store
        };
        let mut rig = Rig::new(&mut m, store, 2);
        rig.records(10);
        rig.drain(&mut relay, 0);
        let seqs: Vec<u32> = relay.records.iter().map(|r| r.0).collect();
        let mut sorted = seqs.clone();
        sorted.dedup();
        assert_eq!(sorted, seqs, "no record stored twice");
        assert!(seqs.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(seqs.len(), 210);
        assert_eq!(relay.alerts, vec![1, 2]);
    }
}
