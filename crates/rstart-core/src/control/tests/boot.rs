//! What a boot takes over from the one before.

use rstart_proto::{Command, FaultCode};

use super::module::{Answers, Module};
use super::updates::SETTLE_MS;
use super::*;
use crate::testing::trip;
use crate::{OtaState, TripStore};

const HOUR_MS: u64 = 3_600_000;

/// What a state from the middle of a month was saved with.
fn used(state: &mut PersistentState) {
    state.budget_used_kb = 5_000;
    state.budget_elapsed_s = 1_000_000;
    state.last_unix_s = BEGIN_UNIX_S;
}

#[test]
fn only_after_a_sleep_is_the_time_known_at_once() {
    block_on(async {
        for (slept_s, unix_s) in [
            (None, None),
            (Some(14_400), Some(BEGIN_UNIX_S + 14_400)),
            (Some(SLEPT_UNKNOWN), None),
        ] {
            let module = Module::with_state(used, |settings| settings.slept_s = slept_s).await;
            let wall = &module.controller.car.state.wall;
            assert_eq!(wall.unix_s(module.world.now_ms()), unix_s);
        }
        // Nor with no time saved.
        let unknown = |settings: &mut Settings| settings.slept_s = Some(SLEPT_UNKNOWN);
        let module = Module::with(unknown).await;
        assert!(!module.controller.car.state.wall.is_known());
    });
}

#[test]
fn the_data_month_goes_on_and_a_sleep_counts() {
    block_on(async {
        for (slept_s, counted_s) in [(None, 0), (Some(14_400), 14_400), (Some(SLEPT_UNKNOWN), 0)] {
            let mut module = Module::with_state(used, |settings| settings.slept_s = slept_s).await;
            let budget = &mut module.controller.link.budget;
            let (used_kb, elapsed_s) = budget.export(module.world.now_ms());
            assert_eq!(used_kb, 5_000);
            assert_eq!(elapsed_s, 1_000_000 + counted_s);
        }
    });
}

#[test]
fn a_welded_start_contact_still_refuses_a_start_after_a_reset() {
    let start = Command::Start { run_s: 600 };
    block_on(async {
        let mut module = Module::new().await;
        assert_eq!(module.command(start).await, CommandOutcome::Confirmed);
        let cranks = |module: &Module| module.world.outputs.get().contains(OutputMask::START);
        module.run_until(cranks).await;
        module.world.start_stuck.set(true);
        module.run(5_000).await;
        let stuck = AlertEvent::Fault(FaultCode::StartStuck);
        assert_eq!(*module.world.alerts.borrow(), [stuck]);
        assert_eq!(module.world.outputs.get(), OutputMask::NONE);

        let mut module = module.reboot().await;
        let refused = CommandOutcome::Refused(RefusalReason::FaultLatched);
        assert_eq!(module.command(start).await, refused);
    });
}

#[test]
fn an_image_that_was_never_confirmed_is_reported_and_its_crashes_are_forgotten() {
    block_on(async {
        CRASHES_FORGOTTEN.set(false);
        let world = new_world();
        let too_often = BootRecord::Unconfirmed { boots: 4 };
        let mut module = Module::boot(world, too_often, |settings| {
            settings.reduced = true;
        })
        .await;
        assert!(CRASHES_FORGOTTEN.get());
        assert_eq!(module.controller.updates.ota.state(), OtaState::RolledBack);

        // The relay does not store it. The restart does not wait for ever, and the log keeps it.
        module.relay.answers = Answers::NoAcks;
        let restart = module.run_to_end(2 * 60_000).await;
        assert_eq!(restart, Next::Restart("rollback"));
        let mut module = module.reboot().await;
        module.relay.answers = Answers::All;
        module.run(SETTLE_MS).await;
        let rolled_back = AlertEvent::Fault(FaultCode::OtaRolledBack);
        assert_eq!(module.alerts(), [rolled_back]);
    });
}

#[test]
fn the_reduced_mode_ends_after_an_hour() {
    block_on(async {
        let mut module = Module::with(|settings| settings.reduced = true).await;
        assert!(module.controller.journal.log().is_none());
        module.rest(HOUR_MS - SETTLE_MS).await;
        let restart = module.run_to_end(2 * SETTLE_MS).await;
        assert_eq!(restart, Next::Restart("end of the reduced mode"));
        assert!(!module.world.can_on.get());
    });
}

#[test]
fn a_new_trip_never_gets_the_number_of_one_that_waits() {
    block_on(async {
        let first = |state: &mut PersistentState| state.next_trip_id = 1;
        let mut module = Module::with_state(first, |_| {}).await;
        // The power fails after the trip was saved, but before the state.
        let mut trips = TripQueue::new();
        trips.push(trip(9));
        sec_store(&module.world).save_trips(&trips).await.unwrap();
        module = module.reboot().await;
        assert_eq!(module.controller.saves.state().next_trip_id, 10);
    });
}

#[test]
fn one_failed_read_loses_no_trip() {
    block_on(async {
        let mut trips = TripQueue::new();
        trips.push(trip(1));
        for reads in 0.. {
            let world = new_world();
            sec_store(&world).save_trips(&trips).await.unwrap();
            world.flash_read_fails_after.set(Some(reads));
            let module = Module::boot(world, BootRecord::Confirmed, |_| {}).await;
            let trips = &module.controller.car.state.trips;
            assert!(trips.peek_oldest().is_some(), "after {reads} reads");
            if module.world.flash_read_fails_after.get().is_some() {
                break;
            }
        }
    });
}

/// The relay tells the boots apart by their number.
#[test]
fn every_boot_has_a_number_of_its_own_from_the_start() {
    block_on(async {
        let mut module = Module::new().await;
        for number in 2..5 {
            assert_eq!(module.controller.saves.state().alert_epoch, number);
            // The power fails before the first pass.
            module = module.reboot().await;
        }
    });
}

/// The relay ignores the numbers that it has seen from the module before.
#[test]
fn with_an_erased_store_the_numbers_begin_somewhere_else() {
    block_on(async {
        let module = Module::boot(new_world(), BootRecord::Confirmed, |_| {}).await;
        let state = module.controller.saves.state();
        assert!(state.alert_epoch > 1);
        assert!(state.next_trip_id > 0);
    });
}

#[test]
fn the_last_odometer_reading_and_consumption_are_known_after_a_boot() {
    let known = |state: &mut PersistentState| {
        state.odometer_km = Some(61_234);
        state.l_per_100km_x10 = 87;
    };
    block_on(async {
        let module = Module::with_state(known, |_| {}).await;
        assert_eq!(module.controller.snapshot().odometer_km, 61_234);
        assert_eq!(module.controller.car.state.can.l_per_100km_x10, 87);
    });
}
