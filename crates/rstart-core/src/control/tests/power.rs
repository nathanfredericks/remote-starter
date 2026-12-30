//! The last things before a sleep and before a restart.

use core::future::Future;

use rstart_proto::{Command, Packet, ParkSource, VehicleState};

use super::module::{Answers, Module};
use super::relay_link::Network;
use super::updates::{chunk, request_in};
use super::*;
use crate::testing::trip;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const CONFIRMED: CommandOutcome = CommandOutcome::Confirmed;
const UPDATE: Next = Next::Restart("update staged");
/// Below the voltage at which the module sleeps, but not too low for a start.
const LOW_MV: u16 = 12_100;
/// The owner is told after 4 h at rest, and an hour later the module sleeps.
const NOTICE_MS: u64 = 4 * HOUR_MS;
const AWAKE_MS: u64 = 5 * HOUR_MS;
const LOW_BATTERY: AlertEvent = AlertEvent::LowBatteryWarning { vbat_mv: LOW_MV };
const ASLEEP: Next = Next::Sleep { save_age_s: 0 };
const START: Command = Command::Start { run_s: 600 };

/// A parked car with a low battery, shortly before the module goes to sleep for it.
async fn before_a_sleep(answers: Answers) -> Module {
    before_a_sleep_with(answers, |_| {}).await
}

async fn before_a_sleep_with(answers: Answers, change: impl FnOnce(&mut Settings)) -> Module {
    let mut module = Module::with(change).await;
    module.relay.answers = answers;
    module.world.vbat_mv.set(LOW_MV);
    module.rest(AWAKE_MS - 10_000).await;
    module
}

/// The relay was told that the car hibernates.
fn told_of_sleep(network: &Network) -> bool {
    let relay = network.relay.borrow();
    relay.received.iter().any(|packet| {
        matches!(packet, Packet::TelemetryPush(batch)
            if batch.as_slice()[0].vehicle_state == VehicleState::Hibernating)
    })
}

/// Until the module sleeps. The modem hangs while it is switched off, and the owner runs the engine
/// on the key for a moment.
async fn sleep_with_a_key_drive(module: &mut Module) -> Next {
    module.network.hangs.set(Some("power_off"));
    let (world, network) = (module.world.clone(), module.network.clone());
    let owner = async {
        while network.hangs.get().is_some() {
            world.clock.sleep_ms(1).await;
        }
        world.drive_on_key(0, 5_000).await;
        pending::<()>().await;
    };
    match select(module.run_to_end(5 * MINUTE_MS), owner).await {
        Either::First(next) => next,
        Either::Second(()) => unreachable!(),
    }
}

/// The module wakes from the sleep that `next` has begun.
async fn wake(module: Module, next: Next) -> Module {
    let Next::Sleep { save_age_s } = next else {
        panic!("{next:?}");
    };
    module
        .world
        .clock
        .advance(u64::from(HIBERNATE_SLEEP_S) * 1_000);
    module
        .reboot_with(|settings| settings.slept_s = Some(save_age_s + HIBERNATE_SLEEP_S))
        .await
}

fn is_parked(alert: &AlertEvent) -> bool {
    matches!(
        alert,
        AlertEvent::Parked {
            source: ParkSource::KeyOff,
            ..
        }
    )
}

#[test]
fn a_low_battery_brings_one_notice_and_an_hour_later_a_sleep_with_everything_off() {
    block_on(async {
        let mut module = Module::new().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(NOTICE_MS - 10_000).await;
        assert_eq!(module.alerts(), []);
        module.rest(HOUR_MS).await;
        assert_eq!(module.alerts(), [LOW_BATTERY]);
        assert!(!told_of_sleep(&module.network));
        module.world.wants_can.set(true);
        assert_eq!(module.run_to_end(MINUTE_MS).await, ASLEEP);
        assert_eq!(module.alerts(), [LOW_BATTERY]);
        assert!(told_of_sleep(&module.network));
        assert!(!module.controller.battery.start_locked_out());
        assert_eq!(module.world.outputs.get(), OutputMask::NONE);
        assert!(!module.world.can_on.get());
        assert_eq!(module.network.calls_of("cut_supply").len(), 1);
    });
}

/// Three days of looks at the battery.
#[test]
fn a_look_that_finds_nothing_new_writes_nothing_and_the_time_stays_right() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        let mut next = module.run_to_end(MINUTE_MS).await;
        let flash = module.world.flash.borrow().clone();
        for _ in 0..3 * 24 * 4 {
            module = wake(module, next).await;
            next = module.controller.pass().await;
            let awake_ms = uptime_ms(module.world.now_ms());
            assert!((30_000..35_000).contains(&awake_ms), "{awake_ms}");
            assert_eq!(module.world.flash_writes.get(), 0);
            assert_eq!(module.world.outputs.get(), OutputMask::NONE);
            assert!(module.world.alerts.borrow().is_empty());
            assert!(module.network.calls_of("power_on").is_empty());
            assert_eq!(module.network.calls_of("cut_supply").len(), 1);
        }
        assert!(*module.world.flash.borrow() == flash);

        let module = wake(module, next).await;
        let wall = &module.controller.car.state.wall;
        let woken_s = wall.unix_s(module.world.now_ms()).unwrap();
        // Each look is counted in whole seconds, half of one off at most.
        let ahead_s = i64::from(woken_s) - i64::from(module.world.unix_s());
        assert!((-150..=150).contains(&ahead_s), "{ahead_s}");
    });
}

#[test]
fn only_a_charger_or_12_40_v_ends_the_sleep_and_then_a_start_is_allowed() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        let mut next = module.run_to_end(MINUTE_MS).await;
        for vbat_mv in [11_850, 12_399, 13_199] {
            module.world.vbat_mv.set(vbat_mv);
            module = wake(module, next).await;
            next = module.pass().await;
            let is_charged = vbat_mv >= 12_400;
            assert_eq!(next == Next::Again, is_charged, "{vbat_mv} mV");
        }
        // The one of 13.199 V.
        assert_eq!(module.command(START).await, CONFIRMED);

        let mut module = before_a_sleep(Answers::All).await;
        let next = module.run_to_end(MINUTE_MS).await;
        module.world.vbat_mv.set(CHARGING_MV);
        let mut module = wake(module, next).await;
        module.run(1_000).await;
        assert!(uptime_ms(module.world.now_ms()) < 5_000);
        assert_eq!(module.command(START).await, CONFIRMED);
    });
}

#[test]
fn a_module_that_is_plugged_in_again_takes_a_start() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(module.run_to_end(MINUTE_MS).await, ASLEEP);
        let mut module = module.reboot().await;
        assert_eq!(module.command(START).await, CONFIRMED);
    });
}

/// The news of the sleep goes out above the data cap, so its end does too: until then the app offers
/// no start.
#[test]
fn the_relay_hears_at_once_that_the_module_is_awake_again() {
    let is_news = |p: &Packet| {
        matches!(p, Packet::TelemetryPush(batch)
            if batch.as_slice()[0].vehicle_state == VehicleState::Parked)
    };
    block_on(async {
        for (is_over_cap, was_unplugged) in [(false, false), (true, false), (true, true)] {
            let mut module = before_a_sleep(Answers::All).await;
            if is_over_cap {
                module.use_up_data();
            }
            let next = module.run_to_end(MINUTE_MS).await;
            assert!(told_of_sleep(&module.network));
            module.world.vbat_mv.set(12_500);
            let mut module = if was_unplugged {
                module.reboot().await
            } else {
                wake(module, next).await
            };
            module.run(40_000).await;
            assert_eq!(module.count(is_news), 1, "{is_over_cap} {was_unplugged}");
        }
    });
}

#[test]
fn a_battery_that_gets_too_low_in_the_sleep_locks_starts_out_with_one_save() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        let next = module.run_to_end(MINUTE_MS).await;
        module.world.vbat_mv.set(11_800);
        let mut module = wake(module, next).await;
        assert_eq!(module.pass().await, ASLEEP);
        assert!(module.controller.saves.state().low_battery_lockout);
        assert!(module.network.calls_of("power_on").is_empty());
        let mut module = wake(module, ASLEEP).await;
        assert!(matches!(
            module.pass().await,
            Next::Sleep { save_age_s: 900.. }
        ));
        assert_eq!(module.world.flash_writes.get(), 0);

        module.world.vbat_mv.set(CHARGING_MV);
        let mut module = wake(module, ASLEEP).await;
        module.run(1_000).await;
        let low = CommandOutcome::Refused(RefusalReason::LowBatteryLockout);
        assert_eq!(module.command(START).await, low);
    });
}

#[test]
fn a_time_that_was_not_known_before_a_sleep_is_not_known_after_it() {
    let earlier = |state: &mut PersistentState| state.last_unix_s = BEGIN_UNIX_S;
    block_on(async {
        let mut module = Module::with_state(earlier, |_| {}).await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(LOW_MV);
        module.rest(AWAKE_MS - 10_000).await;
        let next = module.run_to_end(MINUTE_MS).await;
        let module = wake(module, next).await;
        assert!(!module.controller.car.state.wall.is_known());
    });
}

#[test]
fn the_time_stays_right_when_the_save_before_a_sleep_fails() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        module.world.flash_fails_after.set(Some(0));
        let next = module.run_to_end(MINUTE_MS).await;
        assert!(matches!(next, Next::Sleep { save_age_s: 1.. }), "{next:?}");
        module.world.flash_fails_after.set(None);
        let module = wake(module, next).await;
        let wall = &module.controller.car.state.wall;
        let woken_s = wall.unix_s(module.world.now_ms()).unwrap();
        assert!(woken_s.abs_diff(module.world.unix_s()) <= 2);
    });
}

#[test]
fn a_battery_that_is_charged_again_ends_the_wait_before_a_sleep() {
    block_on(async {
        let mut module = before_a_sleep(Answers::NoAcks).await;
        let (world, network) = (module.world.clone(), module.network.clone());
        let charger = async {
            while !told_of_sleep(&network) {
                world.clock.sleep_ms(100).await;
            }
            world.clock.sleep_ms(1_000).await;
            world.vbat_mv.set(CHARGING_MV);
            pending::<()>().await;
        };
        // It asserts that the module goes on.
        select(module.run(2 * MINUTE_MS), charger).await;
        assert_eq!(module.command(Command::Lock).await, CONFIRMED);
    });
}

#[test]
fn an_alert_of_a_tick_reaches_the_relay_before_a_sleep() {
    let warm = AlertEvent::WarmupReady { coolant_c: 60 };
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        let (world, network) = (module.world.clone(), module.network.clone());
        let raise = async {
            while !told_of_sleep(&network) {
                world.clock.sleep_ms(1).await;
            }
            world.tick_alert.set(Some(warm));
            pending::<()>().await;
        };
        match select(module.run_to_end(MINUTE_MS), raise).await {
            Either::First(next) => assert_eq!(next, ASLEEP),
            Either::Second(()) => unreachable!(),
        }
        assert_eq!(module.alerts(), [LOW_BATTERY, warm]);
    });
}

#[test]
fn a_relay_that_does_not_answer_does_not_hold_up_a_sleep_for_long() {
    for answers in [Answers::NoAcks, Answers::Nothing] {
        block_on(async {
            let mut module = before_a_sleep(Answers::All).await;
            module.relay.answers = answers;
            module.raise(AlertEvent::RemoteStartExpired).await;
            let clock = module.world.clock.clone();
            // The whole wait is one pass, so a wait without end would hang here.
            let too_long = clock.sleep_ms(80_000);
            match select(module.run_to_end(MINUTE_MS), too_long).await {
                Either::First(next) => assert_eq!(next, ASLEEP),
                Either::Second(()) => panic!("the module stays awake"),
            }
        });
    }
}

#[test]
fn the_news_of_a_sleep_goes_again_until_the_relay_answers() {
    block_on(async {
        let mut module = before_a_sleep(Answers::Nothing).await;
        assert_eq!(module.run_to_end(MINUTE_MS).await, ASLEEP);
        let is_news = |p: &Packet| matches!(p, Packet::Keepalive { state: 6, .. });
        assert!((2..=8).contains(&module.count(is_news)));

        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(module.run_to_end(MINUTE_MS).await, ASLEEP);
        assert_eq!(module.count(is_news), 1);
    });
}

#[test]
fn without_a_link_a_sleep_waits_for_no_answer_to_an_alert() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(LOW_MV);
        module.rest(AWAKE_MS - 10_000).await;
        let clock = module.world.clock.clone();
        // The hour ends after 10 s.
        let too_long = clock.sleep_ms(30_000);
        match select(module.run_to_end(MINUTE_MS), too_long).await {
            Either::First(next) => assert_eq!(next, ASLEEP),
            Either::Second(()) => panic!("the module stays awake"),
        }
    });
}

#[test]
fn an_alert_that_waits_brings_one_attempt_to_connect_every_4_h_of_sleep() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(LOW_MV);
        module.rest(AWAKE_MS - 10_000).await;
        let mut next = module.run_to_end(MINUTE_MS).await;

        for is_in_reach in [false, true] {
            let mut looks = 0;
            loop {
                module = wake(module, next).await;
                module.network.out_of_reach.set(!is_in_reach);
                next = module.pass().await;
                looks += 1;
                if !module.network.calls_of("power_on").is_empty() {
                    break;
                }
                assert_eq!(module.world.flash_writes.get(), 0);
            }
            assert_eq!(looks, 16);
            assert_eq!(next, ASLEEP);
            assert_eq!(module.network.calls_of("power_on").len(), 1);
            let expected: &[AlertEvent] = if is_in_reach { &[LOW_BATTERY] } else { &[] };
            assert_eq!(module.alerts(), expected);
            assert_eq!(module.network.calls_of("cut_supply").len(), 1);
        }
        // The relay has it.
        for _ in 0..20 {
            module = wake(module, next).await;
            next = module.pass().await;
            assert!(module.network.calls_of("power_on").is_empty());
        }
    });
}

#[test]
fn a_start_in_the_last_second_of_the_hour_runs() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        module.run(8_500).await;
        assert_eq!(module.command(START).await, CONFIRMED);
        module.run_until(Module::is_running).await;
        module.run(MINUTE_MS).await;
        assert_eq!(module.command(Command::Stop).await, CONFIRMED);
        module.world.vbat_mv.set(LOW_MV);
        // The battery begins its rest again.
        module.rest(NOTICE_MS - MINUTE_MS).await;
        assert_eq!(module.alerts(), [LOW_BATTERY]);
        module.rest(2 * MINUTE_MS).await;
        assert_eq!(module.alerts(), [LOW_BATTERY; 2]);
    });
}

#[test]
fn a_start_without_a_run_in_the_hour_does_not_put_the_sleep_off_for_long() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(module.command(START).await, CONFIRMED);
        assert_eq!(module.command(Command::Stop).await, CONFIRMED);
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, ASLEEP);
        let is_low = |alert: &&AlertEvent| matches!(alert, AlertEvent::LowBatteryWarning { .. });
        assert_eq!(module.alerts().iter().filter(is_low).count(), 1);
    });
}

#[test]
fn a_key_start_in_the_last_moment_ends_the_sleep() {
    block_on(async {
        for after_a_sleep in [false, true] {
            let mut module = before_a_sleep(Answers::All).await;
            let mut begin_ms = 10_000;
            if after_a_sleep {
                let next = module.run_to_end(MINUTE_MS).await;
                module = wake(module, next).await;
                begin_ms = 29_900;
            }
            let world = module.world.clone();
            let owner = async {
                world.clock.sleep_ms(begin_ms).await;
                // The starter turns, and a few seconds later the alternator charges.
                world.start_stuck.set(true);
                world.clock.sleep_ms(1_500).await;
                world.start_stuck.set(false);
                world.clock.sleep_ms(4_000).await;
                world.vbat_mv.set(CHARGING_MV);
                pending::<()>().await;
            };
            select(module.run(2 * MINUTE_MS), owner).await;
            assert_eq!(module.command(Command::Lock).await, CONFIRMED);
        }
    });
}

#[test]
fn a_start_sense_wire_that_is_always_high_does_not_hold_up_a_sleep_for_long() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        module.world.start_stuck.set(true);
        let clock = module.world.clock.clone();
        match select(module.run_to_end(MINUTE_MS), clock.sleep_ms(80_000)).await {
            Either::First(next) => assert_eq!(next, ASLEEP),
            Either::Second(()) => panic!("the module stays awake"),
        }
    });
}

/// It is not taken for someone who starts the engine at every look.
#[test]
fn a_start_sense_wire_that_is_always_high_makes_no_look_write_or_connect() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(LOW_MV);
        module.rest(AWAKE_MS - 10_000).await;
        // The relay does not have the last notice.
        let mut next = module.run_to_end(MINUTE_MS).await;
        for _ in 0..10 {
            module = wake(module, next).await;
            module.world.start_stuck.set(true);
            next = module.controller.pass().await;
            assert!(matches!(next, Next::Sleep { .. }), "{next:?}");
            assert!(uptime_ms(module.world.now_ms()) < 65_000);
            assert_eq!(module.world.flash_writes.get(), 0);
            assert!(module.network.calls_of("power_on").is_empty());
        }
    });
}

/// Whatever goes on when the hour ends goes on to its own end.
#[test]
fn a_sleep_waits_for_a_command_an_update_and_the_bluetooth_window() {
    block_on(async {
        // The app has asked for a challenge, and signs it.
        let mut module = before_a_sleep(Answers::All).await;
        module.run(8_000).await;
        let lock = module.sign(Command::Lock).await;
        module.run(5_000).await;
        assert_eq!(module.execute(lock).await, CONFIRMED);
        assert_eq!(module.run_to_end(2 * MINUTE_MS).await, ASLEEP);
        assert_eq!(*module.world.presses.borrow(), [OutputMask::LOCK]);

        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(module.command(Command::EnableBleOta).await, CONFIRMED);
        let window_ms = module.world.now_ms();
        assert_eq!(module.run_to_end(HOUR_MS).await, ASLEEP);
        assert!(module.world.now_ms() - window_ms > 2 * MINUTE_MS);

        let mut module = before_a_sleep(Answers::All).await;
        module.world.vbat_mv.set(12_300);
        module.stage_update().await;
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, UPDATE);
    });
}

#[test]
fn an_alert_of_the_last_moment_is_saved_before_a_sleep() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(sleep_with_a_key_drive(&mut module).await, ASLEEP);
        assert!(!module.alerts().iter().any(is_parked));
        let mut module = module.reboot().await;
        module.run(5_000).await;
        assert!(module.alerts().iter().any(is_parked));
    });
}

#[test]
fn a_restart_waits_for_a_fob_press_and_for_the_relay() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.run(MINUTE_MS / 2).await;
        // Another update waits its own time.
        assert_eq!(module.command(Command::OtaAbort).await, CONFIRMED);
        module.stage_update().await;
        // Until just before the wait for the relay ends.
        module.run(MINUTE_MS - 1_000).await;
        assert_eq!(module.command(Command::Unlock).await, CONFIRMED);
        assert_eq!(module.run_to_end(10_000).await, UPDATE);
        assert_eq!(*module.world.presses.borrow(), [OutputMask::UNLOCK; 2]);
    });
}

#[test]
fn a_restart_waits_until_the_bus_of_the_car_is_quiet() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        for _ in 0..2 * MINUTE_MS / 100 {
            let frame = (CanBusId::Hs, CanFrame::default());
            module.world.frames.borrow_mut().push_back(frame);
            module.run(100).await;
        }
        assert_eq!(module.run_to_end(10_000).await, UPDATE);
    });
}

#[test]
fn a_restart_waits_for_the_end_of_a_run_and_keeps_its_record() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.start(60).await;
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, UPDATE);
        let mut module = module.reboot().await;
        module.relay.answers = Answers::All;
        module.run(5_000).await;
        let expired =
            |p: &Packet| matches!(p, Packet::IdlePush(run) if run.outcome == IdleOutcome::Expired);
        assert_eq!(module.count(expired), 1);
    });
}

#[test]
fn a_restart_waits_until_a_finished_trip_is_saved() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.fix_ms.set(30_000);
        module.drive(50, 60_000).await;
        assert_eq!(module.run_to_end(10 * MINUTE_MS).await, UPDATE);
        let module = module.reboot().await;
        assert!(module.controller.car.state.trips.peek_oldest().is_some());
    });
}

#[test]
fn a_sleep_waits_for_a_fob_press() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        let mut accepted = 0;
        // One press after the other, so that one is under way when the module wants to sleep.
        let end_ms = module.world.now_ms() + 20_000;
        loop {
            let presses_on = module.world.now_ms() < end_ms;
            if presses_on && !module.controller.car.outputs_busy() {
                module.counter += 1;
                let unlock = module
                    .controller
                    .run_command(module.counter, Command::Unlock);
                assert_eq!(unlock.await, CONFIRMED);
                accepted += 1;
            }
            if module.pass().await == ASLEEP {
                break;
            }
            assert!(module.world.now_ms() < end_ms + MINUTE_MS);
        }
        assert!(accepted > 5);
        assert_eq!(module.world.presses.borrow().len(), 2 * accepted);
    });
}

/// The state replaces the fuel level that a fill-up was measured from.
#[test]
fn no_power_loss_keeps_a_new_state_without_its_alert() {
    const BEFORE: Option<u8> = Some(40);
    let empty = |state: &mut PersistentState| state.prev_end_fuel_pct_x2 = BEFORE;
    let is_refuel = |alert: &AlertEvent| matches!(alert, AlertEvent::RefuelDetected { .. });
    block_on(async {
        for writes in 0.. {
            let mut module = Module::with_state(empty, |_| {}).await;
            module.relay.answers = Answers::NoAcks;
            module.run(1_000).await;
            module.world.fuel.set(200);
            module.world.flash_fails_after.set(Some(writes));
            module.drive(0, 40_000).await;
            assert!(module.world.alerts.borrow().iter().any(is_refuel));

            let mut module = module.reboot().await;
            let is_new = module.controller.saves.state().prev_end_fuel_pct_x2 != BEFORE;
            module.run(5_000).await;
            let is_told = module.alerts().iter().any(is_refuel);
            assert!(is_told || !is_new, "after {writes} writes");
            if is_new {
                break;
            }
        }
    });
}

/// Goes on until the modem has begun to stop for a restart, and then does `then`. Returns how the
/// passes ended, or `None` if they still go on when `then` is over.
async fn while_the_modem_stops(
    module: &mut Module,
    then: impl Future<Output = ()>,
) -> Option<Next> {
    let (world, network) = (module.world.clone(), module.network.clone());
    let events = async {
        while network.calls_of("before_restart").is_empty() {
            world.clock.sleep_ms(1).await;
        }
        then.await;
    };
    match select(module.run_to_end(5 * MINUTE_MS), events).await {
        Either::First(next) => Some(next),
        Either::Second(()) => None,
    }
}

#[test]
fn the_ticks_go_on_while_the_modem_stops_and_what_they_find_is_saved() {
    let warm = AlertEvent::WarmupReady { coolant_c: 60 };
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.stop_ms.set(20_000);
        module.world.longest_unfed_ms.set(0);
        let world = module.world.clone();
        let tick_alert = async {
            world.clock.sleep_ms(10_000).await;
            world.tick_alert.set(Some(warm));
            pending::<()>().await;
        };
        let next = while_the_modem_stops(&mut module, tick_alert).await;
        assert_eq!(next, Some(UPDATE));
        let stops = module.network.calls_of("before_restart");
        assert_eq!(stops.len(), 1);
        assert!(module.world.now_ms() >= stops[0] + 20_000);
        assert!(module.world.longest_unfed_ms.get() <= LONGEST_GAP_MS);

        let mut module = module.reboot().await;
        module.run(5_000).await;
        assert!(module.alerts().contains(&warm));
    });
}

#[test]
fn a_key_turn_while_the_modem_stops_calls_the_restart_off() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.stop_ms.set(5_000);
        let world = module.world.clone();
        let key_drive = async { world.drive_on_key(0, 20_000).await };
        let next = while_the_modem_stops(&mut module, key_drive).await;
        assert_eq!(next, None);
        assert_eq!(module.network.calls_of("before_restart").len(), 1);
        assert_eq!(module.network.relay.borrow().car_keys.len(), 2);
        assert_eq!(module.command(Command::Lock).await, CONFIRMED);

        // It comes once the car is parked again.
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, UPDATE);
        assert_eq!(module.network.calls_of("before_restart").len(), 2);
    });
}

#[test]
fn an_output_that_is_on_after_the_modem_stopped_calls_the_restart_off() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.stop_ms.set(5_000);
        let world = module.world.clone();
        let output = async {
            world.bench_output.set(true);
            world.clock.sleep_ms(10_000).await;
        };
        // A write to flash with the output on would fail the test.
        let next = while_the_modem_stops(&mut module, output).await;
        assert_eq!(next, None);
        module.world.bench_output.set(false);
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, UPDATE);
    });
}

#[test]
fn a_start_sent_while_the_modem_stops_never_runs() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.stop_ms.set(5_000);
        let cmd = module.sign(Command::Start { run_s: 900 }).await;
        let network = module.network.clone();
        let app = async {
            let start = Packet::CommandExec { req_id: 1, cmd };
            network.relay.borrow_mut().send(&start);
            pending::<()>().await;
        };
        let next = while_the_modem_stops(&mut module, app).await;
        assert_eq!(next, Some(UPDATE));
        assert_eq!(module.network.relay.borrow().to_car.len(), 1);
        assert_eq!(module.ignition(), IgnitionState::Parked);

        // Nor does it if it comes again after the restart.
        let mut module = module.reboot().await;
        module.run(1_000).await;
        let outcome = module.execute(cmd).await;
        assert!(matches!(outcome, CommandOutcome::Refused(_)), "{outcome:?}");
    });
}

#[test]
fn a_modem_that_does_not_stop_holds_up_no_restart() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.network.hangs.set(Some("before_restart"));
        assert_eq!(module.run_to_end(5 * MINUTE_MS).await, UPDATE);
        let stop_ms = module.world.now_ms() - module.network.calls_of("before_restart")[0];
        assert!((30_000..31_000).contains(&stop_ms), "{stop_ms}");
    });
}

#[test]
fn a_restart_waits_until_the_mac_knows_that_its_update_is_complete() {
    block_on(async {
        let mut module = Module::new().await;
        let mut mac = module.begin_bluetooth_update().await;
        for _ in 0..2 {
            let request = request_in(mac.receive());
            mac.send(&Packet::OtaChunkResp(chunk(request)));
            module.run(100).await;
        }
        module.run(1_000).await;
        assert!(matches!(mac.receive(), Packet::AlertPush { .. }));
        assert_eq!(module.run_to_end(100).await, UPDATE);
    });
}

#[test]
fn a_restart_saves_a_trip_that_could_not_be_saved_a_moment_ago() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.run(MINUTE_MS - 5_000).await;
        module.controller.car.queue_trip(trip(1));
        module.world.flash_fails_after.set(Some(0));
        module.run(1_000).await;
        module.world.flash_fails_after.set(None);
        // The restart comes before the next try of an ordinary save.
        assert_eq!(module.run_to_end(20_000).await, UPDATE);
        let module = module.reboot().await;
        assert!(module.controller.car.state.trips.peek_oldest().is_some());
    });
}

#[test]
fn a_restart_saves_an_alert_that_could_not_be_saved_a_moment_ago() {
    let warm = AlertEvent::WarmupReady { coolant_c: 60 };
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.run(MINUTE_MS - 5_000).await;
        module.world.flash_fails_after.set(Some(0));
        module.raise(warm).await;
        module.run(1_000).await;
        module.world.flash_fails_after.set(None);
        // The restart comes before the log's next try.
        assert_eq!(module.run_to_end(20_000).await, UPDATE);
        let mut module = module.reboot().await;
        module.run(5_000).await;
        assert!(module.alerts().contains(&warm));
    });
}

#[test]
fn what_cannot_be_saved_holds_up_no_restart() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        module.controller.car.queue_trip(trip(1));
        module.world.flash_fails_after.set(Some(0));
        assert_eq!(module.run_to_end(2 * MINUTE_MS).await, UPDATE);
    });
}

/// The heartbeat stops after 500 ms without a tick, and then every output goes off. Real flash
/// takes less than 1 ms for each of these writes.
#[test]
fn a_slow_flash_does_not_stop_the_heartbeat() {
    block_on(async {
        for write_ms in [20, 50] {
            let world = new_world();
            world.flash_write_ms.set(write_ms);
            let mut module = Module::boot(world, BootRecord::Confirmed, |_| {}).await;
            // Long enough for every page to be erased.
            for _ in 0..200 {
                module.raise(AlertEvent::RemoteStartExpired).await;
                module.controller.saves.edit(|state| state.cmd_counter += 1);
                module.run(1_000).await;
            }
            let longest_ms = module.world.longest_unfed_ms.get();
            assert!((4 * write_ms..500).contains(&longest_ms), "{longest_ms}");
        }
    });
}
