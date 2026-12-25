//! That no alert and no record leaves the flash before the relay has it.

use rstart_proto::{LogBody, LogEvent, Packet, TelemetrySnapshot};
use sequential_storage::cache::NoCache;

use super::*;
use crate::offline_log::STAGED_ALERTS;
use crate::testing::Relay;
use crate::uplink::UPLINK_RTO_INITIAL_MS;
use crate::ClockSource;

/// The pause after a failed flush.
const PAUSE_MS: u64 = 30_000;
const NOW_UNIX: u32 = 1_800_000_000;
const RECORD: LogBody = LogBody::Event(LogEvent::IgnitionOn);

/// A parked module.
struct Module {
    world: Handle,
    car: Car<TestBoard>,
    saves: Saves<TestBoard>,
    budget: DataBudgetGovernor,
    journal: Journal<TestBoard>,
}

impl Module {
    async fn new() -> Self {
        let (world, _) = new_car();
        Self::with_flash(world.flash.take()).await
    }

    async fn with_flash(content: Vec<u8>) -> Self {
        Self::boot(content, true).await
    }

    /// Unless `epoch_is_saved`, the next boot loads the epoch of the one before.
    async fn boot(content: Vec<u8>, epoch_is_saved: bool) -> Self {
        let (world, car) = parked_car().await;
        world.flash.replace(content);
        let mut store = sec_store(&world);
        let mut state = store.load().await.unwrap();
        state.begin_boot(1);
        let mut saves = Saves::open(state, store, false).await;
        let journal = Journal::open(Some(TestFlash(world.clone())), LOG, &car, &mut saves).await;
        let mut budget = DataBudgetGovernor::new(world.now_ms());
        world.flash_fails_after.set((!epoch_is_saved).then_some(0));
        let saved = saves.save_at_boot(&car, &mut budget).await;
        assert_eq!(saved.is_ok(), epoch_is_saved);
        world.flash_fails_after.set(None);
        Self {
            world,
            car,
            saves,
            budget,
            journal,
        }
    }

    /// Everything but the flash is gone.
    async fn restart(self) -> Self {
        Self::with_flash(self.world.flash.take()).await
    }

    /// Returns `false` if the journal gave the alert back.
    async fn alert(&mut self) -> bool {
        let (alert, snapshot) = (AlertEvent::RemoteStartExpired, TelemetrySnapshot::default());
        let (car, saves) = (&self.car, &mut self.saves);
        self.journal
            .alert(alert, snapshot, car, saves)
            .await
            .is_ok()
    }

    async fn record(&mut self) {
        let (car, saves) = (&self.car, &mut self.saves);
        self.journal.record(RECORD, car, saves).await;
    }

    async fn keep(&mut self) {
        self.journal.keep(&mut self.car, &mut self.saves).await;
    }

    async fn next(&mut self) -> Option<Packet> {
        self.journal.next_packet(&self.car, &mut self.budget).await
    }

    async fn on_ack(&mut self, ack: &Packet) {
        self.journal.on_ack(ack, &self.car, &mut self.saves).await;
    }

    fn learn_time(&mut self, unix_s: u32, source: ClockSource) {
        let now_ms = self.world.now_ms();
        self.car.state.wall.set(now_ms, unix_s, source);
    }

    fn held(&self) -> (u32, u32) {
        let log = self.journal.log().expect("a log");
        (log.alert_count(), log.record_count())
    }

    /// A session with `relay`, long enough for everything to arrive.
    async fn talk_to(&mut self, relay: &mut Relay) {
        for _ in 0..100 {
            if let Some(packet) = self.next().await {
                let ack = relay.handle(&packet).expect("an ack");
                self.on_ack(&ack).await;
            }
            self.world.clock.advance(500);
        }
    }

    /// The power fails at the write after the next `writes`.
    fn lose_power_after(&self, writes: u32) {
        self.world.flash_fails_after.set(Some(writes));
    }

    fn has_power(&self) -> bool {
        self.world.flash_fails_after.get() != Some(0)
    }

    /// Nothing may be written to flash until [`Self::end_run`].
    async fn begin_run(&mut self) {
        let outcome = start(&mut self.car, &self.world, 1).await;
        assert_eq!(outcome, CommandOutcome::Confirmed);
        run_until_remote_running(&mut self.car, &self.world).await;
    }

    async fn end_run(&mut self) {
        self.car.stop().await;
        while self.car.flash().is_none() {
            run_for(&mut self.car, &self.world, TICK_MS).await;
        }
    }
}

/// The numbers of the first alerts of boot `boot`.
fn alert_seqs(boot: u32, count: u32) -> Vec<u32> {
    (1..=count).map(|n| boot << 16 | n).collect()
}

fn record_seqs(relay: &Relay) -> Vec<u32> {
    relay.records.iter().map(|(seq, _)| *seq).collect()
}

fn alert_seq(packet: Option<Packet>) -> Option<u32> {
    match packet {
        Some(Packet::AlertPush { alert_seq, .. }) => Some(alert_seq),
        _ => None,
    }
}

fn alert_age_s(packet: Option<Packet>) -> u32 {
    match packet {
        Some(Packet::AlertPush { age_s, .. }) => age_s,
        other => panic!("expected an alert, got {other:?}"),
    }
}

#[test]
fn alerts_and_records_outlive_restarts_until_the_relay_has_them() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.record().await;
        let alert = alert_seqs(1, 1)[0];
        for _ in 0..2 {
            assert_eq!(alert_seq(module.next().await), Some(alert));
            module = module.restart().await;
        }
        assert!(!module.journal.alerts_settled());
        module.on_ack(&Packet::AlertAck { alert_seq: alert }).await;
        assert!(module.journal.alerts_settled());

        for _ in 0..2 {
            module = module.restart().await;
            assert_eq!(module.held(), (0, 1));
            assert!(matches!(module.next().await, Some(Packet::LogPush(_))));
        }
        module.talk_to(&mut Relay::default()).await;
        module = module.restart().await;
        assert_eq!(module.held(), (0, 0));
        assert_eq!(module.next().await, None);
    });
}

#[test]
fn what_waits_for_an_answer_is_sent_at_once_in_the_next_session() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        let sent = module.next().await;
        assert!(sent.is_some());
        assert!(module.journal.awaiting_ack());
        assert!(module.journal.alert_holds_link());
        assert_eq!(module.next().await, None);
        module.journal.on_link_down();
        assert_eq!(module.next().await, sent);
    });
}

#[test]
fn a_second_answer_removes_no_alert_of_the_next_boot() {
    block_on(async {
        for epoch_is_saved in [false, true] {
            let module = Module::new().await;
            let mut module = Module::boot(module.world.flash.take(), false).await;
            module.alert().await;
            let mut module = Module::boot(module.world.flash.take(), epoch_is_saved).await;
            module.alert().await;

            // The first answer is slow, so the alert is sent twice and answered twice.
            let [first, second] = [2, 3].map(|boot| alert_seqs(boot, 1)[0]);
            for _ in 0..2 {
                assert_eq!(alert_seq(module.next().await), Some(first));
                module.world.clock.advance(UPLINK_RTO_INITIAL_MS);
            }
            for _ in 0..2 {
                module.on_ack(&Packet::AlertAck { alert_seq: first }).await;
            }
            assert_eq!(module.held().0, 1);
            assert_eq!(alert_seq(module.next().await), Some(second));
        }
    });
}

#[test]
fn a_second_answer_to_one_alert_is_none_to_the_next() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.alert().await;
        let [first, second] = alert_seqs(1, 2)[..] else {
            unreachable!()
        };
        let ack = Packet::AlertAck { alert_seq: first };
        assert_eq!(alert_seq(module.next().await), Some(first));
        module.on_ack(&ack).await;
        assert_eq!(alert_seq(module.next().await), Some(second));
        module.on_ack(&ack).await;
        assert!(module.journal.awaiting_ack());
        assert_eq!(module.next().await, None);
    });
}

#[test]
fn boots_that_cannot_save_their_epoch_have_one_each() {
    block_on(async {
        let mut content = Module::new().await.world.flash.take();
        for epoch_is_saved in [false, false, false, true, true] {
            let mut module = Module::boot(content, epoch_is_saved).await;
            module.alert().await;
            content = module.world.flash.take();
        }
        let mut relay = Relay::default();
        Module::with_flash(content).await.talk_to(&mut relay).await;
        let first_of_each: Vec<u32> = (2..=6).map(|boot| alert_seqs(boot, 1)[0]).collect();
        assert_eq!(relay.alerts, first_of_each);
    });
}

#[test]
fn an_alert_of_a_boot_that_could_not_save_its_epoch_keeps_its_age() {
    block_on(async {
        let module = Module::new().await;
        let mut module = Module::boot(module.world.flash.take(), false).await;
        module.learn_time(NOW_UNIX, ClockSource::Relay);
        module.keep().await;
        module.world.clock.advance(7_200_000);
        module.alert().await;

        let mut module = module.restart().await;
        module.learn_time(NOW_UNIX + 7_200 + 3_600, ClockSource::Relay);
        let age_s = alert_age_s(module.next().await);
        assert!((3_600..3_610).contains(&age_s), "{age_s}");
    });
}

#[test]
fn the_records_of_two_boots_never_pass_for_those_of_one() {
    block_on(async {
        let mut module = Module::new().await;
        for _ in 0..3 {
            module = Module::boot(module.world.flash.take(), false).await;
            module.record().await;
        }
        let Some(Packet::LogPush(chunk)) = module.next().await else {
            panic!("no records");
        };
        let boots: Vec<u16> = chunk.records().map(|record| record.boot_id).collect();
        assert_eq!(boots, [2, 3, 4]);
        assert_eq!(chunk.boot_id, 4);
    });
}

#[test]
fn a_chunk_says_when_it_was_sent_and_what_the_relay_has() {
    block_on(async {
        let mut module = Module::new().await;
        module.record().await;
        module.talk_to(&mut Relay::default()).await;
        module.record().await;
        let mut module = module.restart().await;
        module.world.clock.advance(60_000);
        let Some(Packet::LogPush(chunk)) = module.next().await else {
            panic!("no records");
        };
        assert_eq!(u64::from(chunk.mono_now_s), module.world.now_ms() / 1_000);
        assert_eq!(chunk.prev_last_seq, 1);
    });
}

#[test]
fn alerts_have_an_age_and_their_own_number_after_an_epoch_has_run_out() {
    block_on(async {
        let mut module = Module::new().await;
        for _ in 0..0xFFFF {
            module.saves.take_alert_seq();
        }
        module.alert().await;
        module.world.clock.advance(60_000);
        assert_eq!(alert_age_s(module.next().await), 60);

        // The new epoch was not saved.
        let mut module = module.restart().await;
        module.alert().await;
        let mut relay = Relay::default();
        module.talk_to(&mut relay).await;
        assert_eq!(relay.alerts, [2 << 16 | 1, 3 << 16 | 1]);
    });
}

#[test]
fn a_repeated_ack_removes_no_other_alert() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.alert().await;
        let alerts = alert_seqs(1, 2);
        let ack = Packet::AlertAck {
            alert_seq: alerts[0],
        };
        module.on_ack(&ack).await;
        module.on_ack(&ack).await;
        let mut module = module.restart().await;
        assert_eq!(module.held().0, 1);
        assert_eq!(alert_seq(module.next().await), Some(alerts[1]));
    });
}

#[test]
fn a_relay_that_is_ahead_gets_the_records_that_follow() {
    block_on(async {
        for during_run in [false, true] {
            let mut module = Module::new().await;
            module.record().await;
            let packet = module.next().await.expect("the record");
            if during_run {
                module.begin_run().await;
                module.record().await;
            }
            let mut relay = Relay {
                cursor: 5_000,
                ..Relay::default()
            };
            let ack = relay.handle(&packet).expect("an ack");
            module.on_ack(&ack).await;
            assert!(relay.records.is_empty());
            if during_run {
                module.end_run().await;
                module.keep().await;
            }

            let mut module = module.restart().await;
            module.record().await;
            module.talk_to(&mut relay).await;
            assert_eq!(relay.records.len(), 1 + usize::from(during_run));
        }
    });
}

#[test]
fn a_power_loss_while_the_relay_acknowledges_loses_and_repeats_nothing() {
    block_on(async {
        for writes in 0.. {
            let mut module = Module::new().await;
            for _ in 0..3 {
                module.alert().await;
                module.record().await;
            }
            let mut relay = Relay::default();
            module.lose_power_after(writes);
            module.talk_to(&mut relay).await;
            let had_power = module.has_power();

            let mut module = module.restart().await;
            module.talk_to(&mut relay).await;
            assert_eq!(relay.alerts, alert_seqs(1, 3));
            assert_eq!(record_seqs(&relay), [1, 2, 3]);
            assert_eq!(module.held(), (0, 0));
            if had_power {
                assert!(writes > 6);
                break;
            }
        }
    });
}

#[test]
fn a_power_loss_at_any_write_leaves_what_was_stored_before() {
    block_on(async {
        for during_run in [false, true] {
            for writes in 0.. {
                let mut module = Module::new().await;
                module.alert().await;
                module.record().await;
                if during_run {
                    module.begin_run().await;
                } else {
                    module.lose_power_after(writes);
                }
                for _ in 0..2 {
                    module.alert().await;
                    module.record().await;
                }
                if during_run {
                    module.end_run().await;
                    module.lose_power_after(writes);
                    module.keep().await;
                }
                let had_power = module.has_power();

                let mut relay = Relay::default();
                module.restart().await.talk_to(&mut relay).await;
                let all = alert_seqs(1, 3);
                assert!(relay.alerts.contains(&all[0]));
                assert!(relay.alerts.iter().all(|seq| all.contains(seq)));
                assert_eq!(relay.records[0].0, 1);
                if had_power {
                    assert_eq!(relay.alerts, all);
                    assert_eq!(record_seqs(&relay), [1, 2, 3]);
                    assert!(writes > 0);
                    break;
                }
            }
        }
    });
}

#[test]
fn during_a_run_an_alert_waits_in_ram_and_an_ack_for_flash() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.begin_run().await;
        let writes = module.world.flash_writes.get();
        let [first, second] = alert_seqs(1, 2)[..] else {
            unreachable!()
        };
        module.on_ack(&Packet::AlertAck { alert_seq: first }).await;
        module.alert().await;
        assert_eq!(alert_seq(module.next().await), Some(second));
        module.keep().await;
        assert_eq!(module.world.flash_writes.get(), writes);

        module.end_run().await;
        module.keep().await;
        let mut module = module.restart().await;
        assert_eq!(module.held().0, 1);
        assert_eq!(alert_seq(module.next().await), Some(second));
    });
}

#[test]
fn the_first_record_of_a_module_can_be_one_of_a_run() {
    block_on(async {
        let mut module = Module::new().await;
        module.begin_run().await;
        module.record().await;
        module.end_run().await;
        module.keep().await;
        assert_eq!(module.restart().await.held().1, 1);
    });
}

#[test]
fn a_record_acknowledged_during_a_run_leaves_the_flash_after_it() {
    block_on(async {
        let mut module = Module::new().await;
        module.record().await;
        let packet = module.next().await.expect("the record");
        module.begin_run().await;
        let ack = Relay::default().handle(&packet).expect("an ack");
        module.on_ack(&ack).await;
        assert_eq!(module.held(), (0, 1));
        module.end_run().await;
        module.keep().await;
        assert_eq!(module.held(), (0, 0));
    });
}

#[test]
fn a_chunk_still_waits_for_its_answer_during_a_run() {
    block_on(async {
        let mut module = Module::new().await;
        module.record().await;
        assert!(module.next().await.is_some());
        module.begin_run().await;
        assert_eq!(module.next().await, None);
        assert!(module.journal.awaiting_ack());
    });
}

#[test]
fn no_record_overtakes_an_alert_that_an_acknowledged_one_hides() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.alert().await;
        module.record().await;
        let [first, second] = alert_seqs(1, 2)[..] else {
            unreachable!()
        };
        assert_eq!(alert_seq(module.next().await), Some(first));
        module.begin_run().await;
        module.on_ack(&Packet::AlertAck { alert_seq: first }).await;
        module.end_run().await;
        assert_eq!(module.next().await, None);
        module.keep().await;
        assert_eq!(alert_seq(module.next().await), Some(second));
    });
}

#[test]
fn an_alert_that_was_hidden_does_not_wait_for_the_answer_to_another() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.alert().await;
        let [first, second, third] = alert_seqs(1, 3)[..] else {
            unreachable!()
        };
        assert_eq!(alert_seq(module.next().await), Some(first));
        module.begin_run().await;
        module.on_ack(&Packet::AlertAck { alert_seq: first }).await;
        module.alert().await;
        assert_eq!(alert_seq(module.next().await), Some(third));
        module.end_run().await;
        module.keep().await;
        assert_eq!(alert_seq(module.next().await), Some(second));
    });
}

#[test]
fn an_alert_that_an_acknowledged_one_hides_is_not_settled() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.alert().await;
        let [first, second] = alert_seqs(1, 2)[..] else {
            unreachable!()
        };
        assert_eq!(alert_seq(module.next().await), Some(first));
        module.begin_run().await;
        module.on_ack(&Packet::AlertAck { alert_seq: first }).await;
        module.end_run().await;
        module.world.flash_read_fails_after.set(Some(0));
        module.keep().await;
        assert_eq!(module.next().await, None);
        assert!(!module.journal.alerts_settled());
        assert!(module.journal.alert_holds_link());

        module.world.clock.advance(PAUSE_MS);
        module.keep().await;
        assert_eq!(alert_seq(module.next().await), Some(second));
        module.on_ack(&Packet::AlertAck { alert_seq: second }).await;
        assert!(module.journal.alerts_settled());
    });
}

#[test]
fn records_the_relay_has_are_not_waited_for_when_the_flash_fails() {
    block_on(async {
        for reads in 0.. {
            let mut module = Module::new().await;
            module.record().await;
            let packet = module.next().await.expect("the record");
            let ack = Relay::default().handle(&packet).expect("an ack");
            module.world.flash_read_fails_after.set(Some(reads));
            module.on_ack(&ack).await;
            assert!(!module.journal.awaiting_ack(), "read {reads} failed");
            if module.world.flash_read_fails_after.take().is_some() {
                assert!(reads > 0);
                break;
            }
        }
    });
}

#[test]
fn an_ack_that_meets_a_flash_failure_is_applied_by_the_next_flush() {
    block_on(async {
        let writes = (0..4).map(|n| (Some(n), None));
        let reads = (0..14).map(|n| (None, Some(n)));
        for (writes, reads) in writes.chain(reads) {
            let mut module = Module::new().await;
            module.alert().await;
            module.record().await;
            module.record().await;
            let mut relay = Relay::default();
            for left in [(0, 2), (0, 0)] {
                let packet = module.next().await.expect("a packet");
                let ack = relay.handle(&packet).expect("an ack");
                module.world.flash_fails_after.set(writes);
                module.world.flash_read_fails_after.set(reads);
                module.on_ack(&ack).await;
                module.world.flash_fails_after.set(None);
                module.world.flash_read_fails_after.set(None);
                module.keep().await;
                assert_eq!(module.held(), left, "{writes:?} {reads:?}");
            }

            // A count that is wrong shows only after the next ones.
            module.alert().await;
            module.record().await;
            module.talk_to(&mut relay).await;
            assert_eq!(module.held(), (0, 0), "{writes:?} {reads:?}");
        }
    });
}

#[test]
fn an_ack_that_meets_a_flash_failure_removes_no_other_alert() {
    block_on(async {
        for writes in 0..4 {
            let mut module = Module::new().await;
            module.alert().await;
            module.alert().await;
            let mut relay = Relay::default();
            let packet = module.next().await.expect("the first alert");
            let ack = relay.handle(&packet).expect("an ack");
            module.lose_power_after(writes);
            module.on_ack(&ack).await;
            module.world.flash_fails_after.set(None);
            module.keep().await;
            module.talk_to(&mut relay).await;
            assert_eq!(relay.alerts, alert_seqs(1, 2), "write {writes} failed");
            assert_eq!(module.held().0, 0);
        }
    });
}

#[test]
fn a_relay_that_is_ahead_is_believed_although_the_flash_fails() {
    block_on(async {
        let mut module = Module::new().await;
        module.record().await;
        let packet = module.next().await.expect("the record");
        let mut relay = Relay {
            cursor: 5_000,
            ..Relay::default()
        };
        let ack = relay.handle(&packet).expect("an ack");
        module.lose_power_after(0);
        module.on_ack(&ack).await;
        module.world.flash_fails_after.set(None);
        module.keep().await;
        assert_eq!(module.held(), (0, 0));

        module.record().await;
        let mut module = module.restart().await;
        module.talk_to(&mut relay).await;
        assert_eq!(record_seqs(&relay), [5_001]);
    });
}

#[test]
fn an_answer_ends_the_long_timeout_of_alerts_although_the_flash_fails() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        // The relay cannot store it for a while.
        while module.journal.alert_holds_link() {
            module.next().await;
            module.world.clock.advance(1_000);
        }
        module.world.flash_read_fails_after.set(Some(0));
        let alert_seq = alert_seqs(1, 1)[0];
        module.on_ack(&Packet::AlertAck { alert_seq }).await;
        assert!(!module.journal.awaiting_ack());

        module.alert().await;
        assert!(module.journal.alert_holds_link());
        module.keep().await;
        assert!(module.next().await.is_some());
        module.world.clock.advance(UPLINK_RTO_INITIAL_MS);
        assert!(module.next().await.is_some());
    });
}

#[test]
fn an_alert_that_finds_log_and_ram_full_is_not_given_back() {
    block_on(async {
        let mut module = Module::new().await;
        module.begin_run().await;
        for _ in 0..=STAGED_ALERTS {
            assert!(module.alert().await);
        }
        assert_eq!(module.journal.log().unwrap().dropped_alerts(), 1);
    });
}

#[test]
fn a_failed_flush_is_tried_again_after_its_pause() {
    block_on(async {
        for sleeps in [false, true] {
            let mut module = Module::new().await;
            module.begin_run().await;
            module.alert().await;
            module.end_run().await;
            module.lose_power_after(0);
            module.keep().await;
            module.world.flash_fails_after.set(None);
            let writes = module.world.flash_writes.get();

            if sleeps {
                let (car, saves) = (&module.car, &mut module.saves);
                module.journal.save_all(car, saves, "sleep").await;
            } else {
                module.world.clock.advance(PAUSE_MS - 1);
                module.keep().await;
                assert_eq!(module.world.flash_writes.get(), writes);
                module.world.clock.advance(1);
                module.keep().await;
            }
            assert_eq!(module.restart().await.held().0, 1);
        }
    });
}

/// Puts an item among the alerts that the module did not write.
async fn push_foreign(module: &Module, item: &[u8]) {
    let flash = &mut TestFlash(module.world.clone());
    sequential_storage::queue::push(flash, LOG[0].clone(), &mut NoCache::new(), item, false)
        .await
        .unwrap();
}

#[test]
fn alerts_that_this_version_cannot_read_hold_up_nothing() {
    block_on(async {
        // As a newer version leaves them, when an update is rolled back.
        let mut module = Module::new().await;
        for _ in 0..2 {
            push_foreign(&module, &[0xEE; 20]).await;
            module.alert().await;
        }
        module.record().await;
        let mut module = module.restart().await;
        for (seq, left) in alert_seqs(1, 2).into_iter().zip([1, 0]) {
            assert_eq!(alert_seq(module.next().await), Some(seq));
            module.on_ack(&Packet::AlertAck { alert_seq: seq }).await;
            assert_eq!(module.held(), (left, 1));
        }
        assert!(matches!(module.next().await, Some(Packet::LogPush(_))));
        assert_eq!(module.restart().await.held(), (0, 1));
    });
}

/// The content of a flash whose log holds an item larger than any that the module writes.
async fn flash_with_a_bad_log() -> Vec<u8> {
    let module = Module::new().await;
    push_foreign(&module, &[0x5A; 256]).await;
    module.world.flash.take()
}

#[test]
fn a_log_with_bad_data_is_erased_once_the_car_is_parked_and_idle() {
    block_on(async {
        let bad = flash_with_a_bad_log().await;
        let log = LOG[0].start as usize..LOG[1].end as usize;
        for on_key in [false, true] {
            let mut module = Module::with_flash(bad.clone()).await;
            if on_key {
                drive_on_key(&mut module.car, &module.world, 0, 10_000).await;
                assert!(module.car.flash().is_some());
            } else {
                module.begin_run().await;
            }
            module.keep().await;
            assert!(!module.alert().await);
            assert_eq!(module.world.flash.borrow()[log.clone()], bad[log.clone()]);
        }

        let mut module = Module::with_flash(bad).await;
        module.car.press(FobCommand::Lock).await;
        while module.car.outputs_busy() {
            module.keep().await;
            assert!(module.journal.log().is_none());
            run_for(&mut module.car, &module.world, TICK_MS).await;
        }
        module.world.longest_unfed_ms.set(0);
        module.keep().await;
        run_for(&mut module.car, &module.world, TICK_MS).await;
        assert!(module.world.longest_unfed_ms.get() <= PAGE_ERASE_MS + LONGEST_GAP_MS);
        assert!(module.alert().await);
        module.keep().await;
        assert_eq!(module.restart().await.held().0, 1);
    });
}

#[test]
fn a_log_full_of_foreign_bytes_is_erased() {
    block_on(async {
        let mut content = Module::new().await.world.flash.take();
        content[LOG[0].start as usize..LOG[1].end as usize].fill(0x5A);
        let mut module = Module::with_flash(content).await;
        module.keep().await;
        module.alert().await;
        assert_eq!(module.restart().await.held().0, 1);
    });
}

#[test]
fn a_power_loss_while_a_log_is_erased_leaves_one_that_works() {
    block_on(async {
        let bad = flash_with_a_bad_log().await;
        for writes in 0.. {
            let mut module = Module::with_flash(bad.clone()).await;
            module.lose_power_after(writes);
            module.keep().await;
            let had_power = module.journal.log().is_some();
            // Not again in this boot.
            module.world.flash_fails_after.set(None);
            let writes_so_far = module.world.flash_writes.get();
            module.keep().await;
            assert_eq!(module.world.flash_writes.get(), writes_so_far);

            let mut module = module.restart().await;
            module.keep().await;
            assert!(module.alert().await);
            if had_power {
                assert!(writes >= 4);
                break;
            }
        }
    });
}

#[test]
fn a_log_that_erasing_may_not_help_is_left_as_it_is() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        let good = module.world.flash.take();
        let bad = flash_with_a_bad_log().await;
        let too_small = [LOG[0].clone(), LOG[1].end..LOG[1].end];
        for (content, ranges, state_unreadable) in [(good, too_small, false), (bad, LOG, true)] {
            let (world, mut car) = parked_car().await;
            world.flash.replace(content);
            let (state, store) = (PersistentState::default(), sec_store(&world));
            let mut saves = Saves::open(state, store, state_unreadable).await;
            let flash = Some(TestFlash(world.clone()));
            let mut journal = Journal::open(flash, ranges, &car, &mut saves).await;
            journal.keep(&mut car, &mut saves).await;
            assert!(journal.log().is_none());
            assert_eq!(world.flash_writes.get(), 0);
        }
    });
}

#[test]
fn without_a_log_nothing_holds_up_the_rest() {
    block_on(async {
        let mut module = Module::new().await;
        module.journal = Journal::open(None, LOG, &module.car, &mut module.saves).await;
        let writes = module.world.flash_writes.get();
        assert!(!module.alert().await);
        module.record().await;
        module.keep().await;
        assert_eq!(module.next().await, None);
        assert!(module.journal.alerts_settled());
        assert!(!module.journal.alert_holds_link());
        assert_eq!(module.world.flash_writes.get(), writes);
    });
}

#[test]
fn the_time_is_logged_once_it_is_known_and_with_every_alert() {
    block_on(async {
        let mut module = Module::new().await;
        module.alert().await;
        module.keep().await;
        assert_eq!(module.held(), (1, 0));

        for (source, records) in [
            (ClockSource::Restored, 1),
            (ClockSource::Relay, 2),
            (ClockSource::Relay, 2),
        ] {
            module.learn_time(NOW_UNIX, source);
            module.keep().await;
            assert_eq!(module.held(), (1, records));
        }
        module.alert().await;
        assert_eq!(module.held(), (2, 3));

        // The next boot can tell how old the alerts are.
        let mut module = module.restart().await;
        module.learn_time(NOW_UNIX + 3_600, ClockSource::Relay);
        let age_s = alert_age_s(module.next().await);
        assert!((3_600..3_610).contains(&age_s));
    });
}

#[test]
fn an_alert_that_had_to_wait_in_ram_keeps_its_age() {
    block_on(async {
        for during_run in [false, true] {
            let mut module = Module::new().await;
            module.learn_time(NOW_UNIX, ClockSource::Relay);
            module.keep().await;
            // The relay has the anchor now, so the log no longer does.
            module.talk_to(&mut Relay::default()).await;
            assert_eq!(module.held(), (0, 0));
            if during_run {
                module.begin_run().await;
                module.alert().await;
                module.end_run().await;
            } else {
                module.lose_power_after(0);
                module.alert().await;
                module.world.flash_fails_after.set(None);
            }
            module.keep().await;

            let mut module = module.restart().await;
            module.learn_time(NOW_UNIX + 3_600, ClockSource::Relay);
            let age_s = alert_age_s(module.next().await);
            assert!((3_500..3_600).contains(&age_s), "{age_s}");
        }
    });
}

#[test]
fn a_time_learned_without_a_log_is_logged_once_there_is_one() {
    block_on(async {
        let mut module = Module::with_flash(flash_with_a_bad_log().await).await;
        module.begin_run().await;
        module.learn_time(NOW_UNIX, ClockSource::Relay);
        module.keep().await;
        module.end_run().await;
        module.keep().await;
        assert_eq!(module.held(), (0, 1));
    });
}
