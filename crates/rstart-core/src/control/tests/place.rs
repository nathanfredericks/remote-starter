//! When the module looks for its place, and what becomes of the answer.

use rstart_proto::{Command, LogBody, LogEvent, Packet};

use super::module::{Answers, Module};
use super::*;

const DRIVE_MS: u64 = 20_000;
/// The car must have stood this long before the module looks for its place.
const PARKED_MS: u64 = 15_000;
const GNSS: &str = "acquire_gnss_fix";

fn fixes(module: &Module) -> usize {
    module.network.calls_of(GNSS).len()
}

#[test]
fn a_drive_ends_with_one_fix_that_the_trip_and_the_next_boot_get() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.drive(50, DRIVE_MS).await;
        assert_eq!(fixes(&module), 0);
        module.run(60_000).await;
        assert_eq!(fixes(&module), 1);
        assert!(module
            .records()
            .iter()
            .any(|r| matches!(r, LogBody::Fix(_))));
        let ends_there = |p: &Packet| matches!(p, Packet::TripPush(trip) if trip.end_fix.is_some());
        assert_eq!(module.count(ends_there), 1);

        let module = module.reboot().await;
        let fix = module.controller.saves.state().last_parked_fix.unwrap();
        assert_eq!((fix.lat_e7, fix.stale), (449_000_000, false));
        assert!(fix.unix_s > BEGIN_UNIX_S);
    });
}

#[test]
fn a_look_without_a_fix_is_recorded_and_ends_the_trip_all_the_same() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.network.hangs.set(Some(GNSS));
        module.drive(50, DRIVE_MS).await;
        module.run(3 * 60_000).await;
        assert_eq!(fixes(&module), 1);
        let fault = LogBody::Event(LogEvent::GnssFault);
        assert!(module.records().contains(&fault));
        assert_eq!(module.count(|p| matches!(p, Packet::TripPush(_))), 1);
        assert_eq!(module.controller.saves.state().last_parked_fix, None);
    });
}

#[test]
fn a_car_that_drove_off_meanwhile_is_not_where_the_fix_says() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.network.fix_ms.set(20_000);
        module.drive(50, DRIVE_MS).await;
        let world = module.world.clone();
        let owner = async {
            world.clock.sleep_ms(PARKED_MS + 5_000).await;
            world.drive_on_key(50, DRIVE_MS).await;
        };
        let Either::Second(()) = select(module.run(60_000), owner).await else {
            unreachable!()
        };
        assert_eq!(fixes(&module), 1);
        assert_eq!(module.controller.saves.state().last_parked_fix, None);
    });
}

#[test]
fn a_finished_trip_is_in_flash_before_the_network_is_used() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.drive(50, DRIVE_MS).await;
        module.network.fix_ms.set(5_000);
        let (world, network) = (module.world.clone(), module.network.clone());
        let power_fails = async {
            while network.calls_of(GNSS).is_empty() {
                world.clock.sleep_ms(1).await;
            }
            network.hangs.set(Some("udp_send"));
            world.clock.sleep_ms(6_000).await;
        };
        let Either::Second(()) = select(module.run(60_000), power_fails).await else {
            unreachable!()
        };
        assert_eq!(network.hangs.get(), None);
        let module = module.reboot().await;
        assert!(module.controller.car.state.trips.peek_oldest().is_some());
    });
}

#[test]
fn only_without_the_relay_does_the_time_come_from_the_satellites() {
    const FIX_UNIX_S: u32 = BEGIN_UNIX_S + 1_000;
    block_on(async {
        for (answers, unix_s) in [(Answers::Nothing, FIX_UNIX_S), (Answers::All, BEGIN_UNIX_S)] {
            let mut module = Module::new().await;
            module.relay.answers = answers;
            module.network.fix_unix_s.set(Some(FIX_UNIX_S));
            module.run(PARKED_MS - 1_000).await;
            // It does not correct the time after the look.
            module.relay.answers = Answers::Nothing;
            module.run(2_000).await;
            assert_eq!(fixes(&module), 1);
            let wall = &module.controller.car.state.wall;
            let known_s = wall.unix_s(module.world.now_ms()).unwrap();
            assert!(known_s.abs_diff(unix_s) < 100, "{known_s}");
        }
    });
}

#[test]
fn what_was_sent_before_the_look_goes_again_after_it() {
    block_on(async {
        let mut module = Module::new().await;
        module.relay.answers = Answers::NoAcks;
        module.run(PARKED_MS - 500).await;
        let is_log = |p: &Packet| matches!(p, Packet::LogPush(_));
        let before = module.count(is_log);
        assert!(before > 0);
        module.run(1_000).await;
        assert_eq!(fixes(&module), 1);
        assert_eq!(module.count(is_log), before + 1);
    });
}

/// A module that has never seen its place looks for it as soon as it may.
#[test]
fn the_relay_can_reach_the_car_while_it_matters() {
    const LONG_MS: u64 = 40_000;
    block_on(async {
        // The battery was nearly empty before the sleep.
        let low = |state: &mut PersistentState| state.low_battery_lockout = true;
        for (slept_s, looks) in [(Some(1), 0), (None, 1)] {
            let mut module = Module::with_state(low, |settings| settings.slept_s = slept_s).await;
            // A charger keeps it awake, but does not end the lockout.
            module.world.vbat_mv.set(CHARGING_MV);
            module.run(2 * LONG_MS).await;
            assert_eq!(fixes(&module), looks);
        }

        let mut module = Module::with(|settings| settings.reduced = true).await;
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 0);

        // Something is switched on at the bench.
        let mut module = Module::new().await;
        module.world.bench_output.set(true);
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 0);

        // An alert waits for the relay, but there is no session.
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.raise(AlertEvent::RemoteStartExpired).await;
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 1);

        // An image that waits for a packet of the relay, and an alert that does.
        let new_image = BootRecord::Unconfirmed { boots: 1 };
        let mut module = Module::boot(new_world(), new_image, |_| {}).await;
        module.relay.answers = Answers::Nothing;
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 0);
        module.relay.answers = Answers::NoAcks;
        module.raise(AlertEvent::RemoteStartExpired).await;
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 0);
        module.relay.answers = Answers::All;
        module.run(LONG_MS).await;
        assert_eq!(fixes(&module), 1);

        // A command is on its way, then another may follow, and then the engine runs.
        let mut module = Module::new().await;
        module.run(PARKED_MS - 1_000).await;
        // The answer comes late, because the start waits for the fob press before it.
        let too_short = module.sign(Command::Start { run_s: 1 }).await;
        module.run(9_000).await;
        module.controller.run_command(0, Command::Unlock).await;
        let invalid = CommandOutcome::Refused(RefusalReason::InvalidArgument);
        assert_eq!(module.execute(too_short).await, invalid);
        module.run(4_500).await;
        assert_eq!(fixes(&module), 0);
        module.start(60).await;
        module.run(LONG_MS).await;
        assert!(module.is_running());
        assert_eq!(fixes(&module), 0);
        module.run(60_000).await;
        assert_eq!(fixes(&module), 1);
    });
}
