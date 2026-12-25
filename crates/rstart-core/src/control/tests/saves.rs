//! What the module saves, and that no start runs before its counter is saved.

use rstart_proto::IdleRecord;

use super::*;
use crate::testing::trip;
use crate::{ClockSource, LogSeqState, LogSeqStore, TripStore};

/// The pause after a failed save.
const PAUSE_MS: u64 = 30_000;
const REFUSED: CommandOutcome = CommandOutcome::Refused(RefusalReason::AlreadyRemoteRunning);

async fn parked_with_saves() -> (Handle, Car<TestBoard>, Saves<TestBoard>, DataBudgetGovernor) {
    let (world, car) = parked_car().await;
    let mut saves = boot_saves(&world).await;
    let mut budget = DataBudgetGovernor::new(world.now_ms());
    assert_eq!(saves.save_at_boot(&car, &mut budget).await, Ok(()));
    (world, car, saves, budget)
}

/// The counter that the next boot would find.
async fn saved_counter(world: &Handle) -> u64 {
    sec_store(world).load().await.unwrap().cmd_counter
}

/// Stores the state record of some other firmware.
pub(super) async fn make_unreadable(world: &Handle) {
    let item = &[0x5A_u8; 3].as_slice();
    let (cache, buf) = (
        &mut sequential_storage::cache::NoCache::new(),
        &mut [0; 128],
    );
    let flash = &mut TestFlash(world.clone());
    sequential_storage::map::store_item(flash, SEC_STORE, cache, buf, &1_u8, item)
        .await
        .unwrap();
}

pub(super) fn finished_run(session_id: u64) -> IdleRecord {
    IdleRecord {
        session_id,
        start_unix: 0,
        duration_ms: 60_000,
        fuel_used_ml: None,
        coverage_pct: 0,
        fuel_start_pct_x2: None,
        start_fix: None,
        outcome: IdleOutcome::Expired,
    }
}

#[test]
fn a_start_runs_only_after_its_counter_is_in_flash() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        world.flash_fails_after.set(Some(0));
        let kept = saves.keep_counter(7, &car, &mut budget).await;
        assert!(matches!(kept, Kept::Failed(_)));
        assert_eq!(car.start(None, 900, false), REFUSED);
        run_for(&mut car, &world, 2 * SELF_TEST_MS).await;
        assert_eq!(world.self_tests.get(), 0);
        assert!(car.flash().is_some());

        world.flash_fails_after.set(None);
        let Kept::InFlash(counter) = saves.keep_counter(8, &car, &mut budget).await else {
            panic!("the counter was not saved");
        };
        assert_eq!(saved_counter(&world).await, 8);
        let outcome = car.start(Some(counter), 900, false);
        assert_eq!(outcome, CommandOutcome::Confirmed);
        run_until_remote_running(&mut car, &world).await;

        // The power fails during the run. The same start is an old one for the next boot.
        drop((car, saves));
        assert_eq!(boot_saves(&world).await.state().cmd_counter, 8);
    });
}

#[test]
fn a_counter_that_counts_as_saved_survives_a_power_loss_at_any_write() {
    block_on(async {
        for writes in 0.. {
            let (world, car, mut saves, mut budget) = parked_with_saves().await;
            world.flash_fails_after.set(Some(writes));
            let kept = saves.keep_counter(7, &car, &mut budget).await;
            let counter = saved_counter(&world).await;
            if matches!(kept, Kept::InFlash(_)) {
                assert_eq!(counter, 7);
                assert!(writes > 0);
                break;
            }
            assert!(counter == 0 || counter == 7);
        }
    });
}

#[test]
fn the_counter_of_a_command_during_a_run_is_saved_once_every_output_is_idle() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        start(&mut car, &world, 1).await;
        run_for(&mut car, &world, TICK_MS).await;

        let kept = saves.keep_counter(2, &car, &mut budget).await;
        assert!(matches!(kept, Kept::InRam));
        assert_eq!(saves.state().cmd_counter, 2);
        saves.save_due(&mut car, &mut budget).await;
        assert_eq!(saved_counter(&world).await, 1);

        car.stop().await;
        while car.flash().is_none() {
            saves.save_due(&mut car, &mut budget).await;
            run_for(&mut car, &world, TICK_MS).await;
        }
        saves.save_due(&mut car, &mut budget).await;
        assert_eq!(saved_counter(&world).await, 2);
    });
}

#[test]
fn an_unreadable_store_is_never_written() {
    block_on(async {
        let (world, mut car) = parked_car().await;
        make_unreadable(&world).await;
        let before = world.flash.borrow().clone();

        let mut saves = boot_saves(&world).await;
        assert!(saves.fault());
        let mut budget = DataBudgetGovernor::new(world.now_ms());
        assert!(saves.save_at_boot(&car, &mut budget).await.is_err());
        let kept = saves.keep_counter(1, &car, &mut budget).await;
        assert!(matches!(kept, Kept::NoStore));
        // A command that came before is still an old one.
        assert_eq!(saves.state().cmd_counter, 1);

        car.queue_trip(trip(1));
        car.state.idle_done = Some(finished_run(1));
        saves.queue_idle(&mut car.state);
        saves.save_idle(&car).await;
        saves.save_due(&mut car, &mut budget).await;
        assert!(saves
            .save_all(&mut car, &mut budget, "sleep")
            .await
            .is_err());
        let permit = car.flash();
        let mut log_seq = saves.log_seq(permit.as_ref());
        assert!(log_seq.save_log_seq(&LogSeqState::default()).await.is_err());
        assert_eq!(*world.flash.borrow(), before);
    });
}

#[test]
fn nothing_is_written_while_nothing_has_changed() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        let writes = world.flash_writes.get();
        saves.edit(|state| state.low_battery_lockout = false);
        saves.save_due(&mut car, &mut budget).await;
        saves.save_idle(&car).await;
        assert_eq!(world.flash_writes.get(), writes);

        saves.edit(|state| state.low_battery_lockout = true);
        saves.save_due(&mut car, &mut budget).await;
        assert!(sec_store(&world).load().await.unwrap().low_battery_lockout);
        let writes = world.flash_writes.get();
        saves.save_due(&mut car, &mut budget).await;
        assert_eq!(world.flash_writes.get(), writes);
    });
}

#[test]
fn an_edit_that_changes_nothing_keeps_the_change_before_it() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        saves.edit(|state| state.cmd_counter = 5);
        saves.edit(|state| state.low_battery_lockout = false);
        saves.save_due(&mut car, &mut budget).await;
        assert_eq!(saved_counter(&world).await, 5);
    });
}

#[test]
fn each_failed_save_is_tried_again_after_its_pause() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        saves.edit(|state| state.cmd_counter = 5);
        car.queue_trip(trip(6));
        car.state.idle_done = Some(finished_run(4));
        saves.queue_idle(&mut car.state);

        world.flash_fails_after.set(Some(0));
        saves.save_idle(&car).await;
        saves.save_due(&mut car, &mut budget).await;
        world.flash_fails_after.set(None);

        for (wait_ms, saved) in [(PAUSE_MS - 1, false), (1, true)] {
            world.clock.advance(wait_ms);
            saves.save_idle(&car).await;
            saves.save_due(&mut car, &mut budget).await;
            let next_boot = boot_saves(&world).await;
            assert_eq!(next_boot.state().cmd_counter == 5, saved);
            assert_eq!(next_boot.idle.due(0), saved.then_some(finished_run(4)));
            let trips = sec_store(&world).load_trips().await.unwrap();
            assert_eq!(trips.peek_oldest(), saved.then_some(&trip(6)));
            assert_eq!(car.state.trips_dirty, !saved);
        }
    });
}

#[test]
fn a_command_does_not_wait_for_the_pause_after_a_failed_save() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        saves.edit(|state| state.low_battery_lockout = true);
        world.flash_fails_after.set(Some(0));
        saves.save_due(&mut car, &mut budget).await;
        world.flash_fails_after.set(None);

        let kept = saves.keep_counter(7, &car, &mut budget).await;
        assert!(matches!(kept, Kept::InFlash(_)));
        assert_eq!(saved_counter(&world).await, 7);
    });
}

#[test]
fn trips_that_could_not_be_loaded_do_not_hold_up_the_state() {
    block_on(async {
        for sleeps in [false, true] {
            let (world, mut car, ..) = parked_with_saves().await;
            let mut store = sec_store(&world);
            let state = store.load().await.unwrap();
            world.flash_read_fails_after.set(Some(0));
            assert!(store.load_trips().await.is_err());
            let mut saves = Saves::<TestBoard>::open(state, store, false).await;

            saves.edit(|state| state.cmd_counter = 5);
            car.queue_trip(trip(1));
            let mut budget = DataBudgetGovernor::new(world.now_ms());
            if sleeps {
                let saved = saves.save_all(&mut car, &mut budget, "sleep").await;
                assert_eq!(saved, Ok(()));
            } else {
                saves.save_due(&mut car, &mut budget).await;
            }
            assert!(car.state.trips_dirty);
            assert_eq!(saved_counter(&world).await, 5);
        }
    });
}

#[test]
fn a_finished_trip_is_saved_together_with_the_number_of_the_next() {
    block_on(async {
        for restarts in [false, true] {
            let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
            drive_on_key(&mut car, &world, 50, 20_000).await;
            world.rpm.set(None);
            world.vbat_mv.set(RESTING_MV);
            let fix_ms = car.state.can.config().trip_end_fix_timeout_ms;
            run_for(&mut car, &world, fix_ms + 30_000).await;
            if restarts {
                let saved = saves.save_all(&mut car, &mut budget, "restart").await;
                assert_eq!(saved, Ok(()));
            } else {
                saves.save_due(&mut car, &mut budget).await;
            }

            let mut store = sec_store(&world);
            let trips = store.load_trips().await.unwrap();
            let id = trips.peek_oldest().unwrap().trip_id;
            assert_eq!(store.load().await.unwrap().next_trip_id, id + 1);
        }
    });
}

#[test]
fn a_save_takes_over_what_others_keep() {
    const UNIX_S: u32 = 1_800_000_000;
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        saves.edit(|state| state.last_unix_s = 1_700_000_000);
        saves.save_due(&mut car, &mut budget).await;
        let saved = sec_store(&world).load().await.unwrap();
        assert_eq!(saved.last_unix_s, 1_700_000_000, "the time is unknown");

        budget.record_datagram(world.now_ms(), 5_000);
        car.state.can.odometer_km = Some(123_456);
        let wall = &mut car.state.wall;
        wall.set(world.now_ms(), UNIX_S, ClockSource::Relay);
        let _ = saves.keep_counter(1, &car, &mut budget).await;
        let saved = sec_store(&world).load().await.unwrap();
        assert_eq!(saved.last_unix_s, UNIX_S);
        assert!(saved.budget_used_kb >= 5);
        assert_eq!(saved.odometer_km, Some(123_456));
        assert_eq!(saved.cached_fuel.unwrap().fuel_pct_x2, FUEL_PCT_X2);
    });
}

#[test]
fn everything_is_saved_before_a_sleep_whatever_failed_last() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        start(&mut car, &world, 1).await;
        run_for(&mut car, &world, TICK_MS).await;
        let _ = saves.keep_counter(2, &car, &mut budget).await;
        car.queue_trip(trip(6));
        // The first does not fit in its slot, so it can never be saved.
        car.state.idle_done = Some(IdleRecord {
            duration_ms: u32::MAX,
            ..finished_run(3)
        });
        saves.queue_idle(&mut car.state);
        car.state.idle_done = Some(finished_run(4));
        car.shut_down().await;
        // The fake flash learns of the outputs in a tick, and there is none after this.
        world.outputs_busy.set(false);

        let saved = saves.save_all(&mut car, &mut budget, "sleep").await;
        assert_eq!(saved, Ok(()));
        assert_eq!(saved_counter(&world).await, 2);
        let trips = sec_store(&world).load_trips().await.unwrap();
        assert_eq!(trips.peek_oldest(), Some(&trip(6)));
    });
}

#[test]
fn a_run_found_finished_at_the_last_moment_is_saved_before_a_restart() {
    block_on(async {
        let (world, mut car, mut saves, mut budget) = parked_with_saves().await;
        car.state.idle_done = Some(finished_run(4));
        let saved = saves.save_all(&mut car, &mut budget, "restart").await;
        assert_eq!(saved, Ok(()));
        let next_boot = boot_saves(&world).await;
        assert_eq!(next_boot.idle.due(0), Some(finished_run(4)));
    });
}

#[test]
fn alert_numbers_go_up_over_a_full_epoch_and_a_boot() {
    block_on(async {
        for (epoch, next_epoch) in [(5, 6), (u16::MAX, 1)] {
            let (world, mut car, ..) = parked_with_saves().await;
            let state = PersistentState {
                alert_epoch: epoch,
                ..PersistentState::default()
            };
            let mut saves = Saves::<TestBoard>::open(state, sec_store(&world), false).await;
            let mut budget = DataBudgetGovernor::new(world.now_ms());
            saves.save_at_boot(&car, &mut budget).await.unwrap();
            for n in 1..=0xFFFF {
                assert_eq!(saves.take_alert_seq(), u32::from(epoch) << 16 | n);
            }
            assert_eq!(saves.take_alert_seq(), next_epoch << 16 | 1);
            saves.save_due(&mut car, &mut budget).await;
            let saved = sec_store(&world).load().await.unwrap();
            assert_eq!(u32::from(saved.alert_epoch), next_epoch);
        }
    });
}

#[test]
fn an_epoch_begins_after_a_used_one_unless_it_is_later() {
    block_on(async {
        for (epoch, used, then) in [
            (7, 6, 7),
            (7, 7, 8),
            (7, 9, 10),
            (1, u16::MAX, 1),
            (u16::MAX, u16::MAX, 1),
            (u16::MAX, 2, 3),
        ] {
            let (world, ..) = parked_with_saves().await;
            let state = PersistentState {
                alert_epoch: epoch,
                ..PersistentState::default()
            };
            let mut saves = Saves::<TestBoard>::open(state, sec_store(&world), false).await;
            saves.begin_epoch_after(used);
            assert_eq!(saves.state().alert_epoch, then);
            assert_eq!(saves.take_alert_seq(), u32::from(then) << 16 | 1);
        }
    });
}

#[test]
fn the_log_gets_its_store_only_with_a_permit() {
    let state = LogSeqState {
        seq_ceiling: 64,
        history_gap: true,
    };
    block_on(async {
        let (world, car, mut saves, _) = parked_with_saves().await;
        assert!(saves.log_seq(None).save_log_seq(&state).await.is_err());
        assert!(saves.log_seq(None).load_log_seq().await.is_err());
        let permit = car.flash();
        let mut store = saves.log_seq(permit.as_ref());
        assert_eq!(store.save_log_seq(&state).await, Ok(()));
        assert_eq!(store.load_log_seq().await, Ok(state));
        assert_eq!(sec_store(&world).load_log_seq().await, Ok(state));
    });
}
