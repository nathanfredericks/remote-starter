//! The last things before a sleep and before a restart.

use core::future::Future;

use rstart_proto::{Command, Packet, ParkSource};

use super::module::{Answers, Module};
use super::updates::{chunk, request_in};
use super::*;
use crate::testing::trip;

const MINUTE_MS: u64 = 60_000;
const CONFIRMED: CommandOutcome = CommandOutcome::Confirmed;
const UPDATE: Next = Next::Restart("update staged");
/// Below the voltage at which the module sleeps.
const EMPTY_MV: u16 = 11_400;
/// A low reading counts only after this long at rest, and the module sleeps soon after it.
const SETTLE_MS: u64 = 30 * MINUTE_MS;
const LOW_BATTERY: AlertEvent = AlertEvent::LowBatteryWarning { vbat_mv: EMPTY_MV };

/// A parked car whose battery is empty, shortly before the module goes to sleep for it.
async fn before_a_sleep(answers: Answers) -> Module {
    let mut module = Module::new().await;
    module.relay.answers = answers;
    module.world.vbat_mv.set(EMPTY_MV);
    module.rest(SETTLE_MS - 10_000).await;
    module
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

/// The module wakes from its sleep.
async fn wake(module: Module) -> Module {
    module
        .reboot_with(|settings| settings.slept_s = Some(14_400))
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
fn an_empty_battery_brings_a_sleep_with_everything_off() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        module.world.wants_can.set(true);
        assert_eq!(module.run_to_end(MINUTE_MS).await, Next::Sleep);
        assert_eq!(module.alerts(), [LOW_BATTERY]);
        assert_eq!(module.world.outputs.get(), OutputMask::NONE);
        assert!(!module.world.can_on.get());
        assert_eq!(module.network.calls_of("cut_supply").len(), 1);

        // The next boot wakes only to look, and sleeps on.
        let unix_s = module.world.unix_s();
        let mut module = wake(module).await;
        let wall = &module.controller.car.state.wall;
        let woken_s = wall.unix_s(module.world.now_ms()).unwrap();
        assert!(
            woken_s.abs_diff(unix_s + 14_400) <= 180,
            "{woken_s} {unix_s}"
        );
        assert_eq!(module.controller.pass().await, Next::Sleep);
        let awake_ms = uptime_ms(module.world.now_ms());
        assert!((30_000..35_000).contains(&awake_ms), "{awake_ms}");
        assert!(module.world.alerts.borrow().is_empty());
        assert!(module.network.calls_of("power_on").is_empty());

        // Charged a little, it can be reached again, and still refuses a start.
        let mut module = wake(module).await;
        module.world.vbat_mv.set(11_900);
        module.run(MINUTE_MS).await;
        let low = CommandOutcome::Refused(RefusalReason::LowBatteryLockout);
        assert_eq!(module.command(Command::Start { run_s: 600 }).await, low);
    });
}

#[test]
fn a_time_that_was_not_known_before_a_sleep_is_not_known_after_it() {
    let earlier = |state: &mut PersistentState| state.last_unix_s = BEGIN_UNIX_S;
    block_on(async {
        let mut module = Module::with_state(earlier, |_| {}).await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(EMPTY_MV);
        module.rest(SETTLE_MS - 10_000).await;
        assert_eq!(module.run_to_end(MINUTE_MS).await, Next::Sleep);
        let module = module
            .reboot_with(|settings| settings.slept_s = Some(14_400))
            .await;
        assert!(!module.controller.car.state.wall.is_known());
    });
}

#[test]
fn a_battery_that_is_charged_again_ends_the_wait_before_a_sleep() {
    block_on(async {
        let mut module = before_a_sleep(Answers::NoAcks).await;
        let world = module.world.clone();
        let charger = async {
            while !world.alerts.borrow().contains(&LOW_BATTERY) {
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
        let world = module.world.clone();
        let raise = async {
            while !world.alerts.borrow().contains(&LOW_BATTERY) {
                world.clock.sleep_ms(1).await;
            }
            world.tick_alert.set(Some(warm));
            pending::<()>().await;
        };
        match select(module.run_to_end(MINUTE_MS), raise).await {
            Either::First(next) => assert_eq!(next, Next::Sleep),
            Either::Second(()) => unreachable!(),
        }
        assert_eq!(module.alerts(), [LOW_BATTERY, warm]);
    });
}

#[test]
fn a_relay_that_stores_nothing_does_not_hold_up_a_sleep_for_long() {
    block_on(async {
        let mut module = before_a_sleep(Answers::NoAcks).await;
        let clock = module.world.clock.clone();
        // The whole wait is one pass, so a wait without end would hang here.
        let too_long = clock.sleep_ms(80_000);
        match select(module.run_to_end(MINUTE_MS), too_long).await {
            Either::First(next) => assert_eq!(next, Next::Sleep),
            Either::Second(()) => panic!("the module stays awake"),
        }
    });
}

#[test]
fn without_a_link_a_sleep_waits_for_no_answer_to_an_alert() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(EMPTY_MV);
        module.rest(SETTLE_MS - 10_000).await;
        let clock = module.world.clock.clone();
        // The battery counts as empty after 10 s.
        let too_long = clock.sleep_ms(30_000);
        match select(module.run_to_end(MINUTE_MS), too_long).await {
            Either::First(next) => assert_eq!(next, Next::Sleep),
            Either::Second(()) => panic!("the module stays awake"),
        }
    });
}

#[test]
fn an_alert_that_waits_brings_one_attempt_to_connect_after_each_sleep() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.vbat_mv.set(EMPTY_MV);
        module.rest(SETTLE_MS - 10_000).await;
        assert_eq!(module.run_to_end(MINUTE_MS).await, Next::Sleep);

        for is_in_reach in [false, true] {
            module = wake(module).await;
            module.network.out_of_reach.set(!is_in_reach);
            assert_eq!(module.pass().await, Next::Sleep);
            assert_eq!(module.network.calls_of("power_on").len(), 1);
            let expected: &[AlertEvent] = if is_in_reach { &[LOW_BATTERY] } else { &[] };
            assert_eq!(module.alerts(), expected);
            assert_eq!(module.network.calls_of("cut_supply").len(), 1);
        }
        // The relay has it.
        let mut module = wake(module).await;
        assert_eq!(module.pass().await, Next::Sleep);
        assert!(module.network.calls_of("power_on").is_empty());
    });
}

#[test]
fn an_alert_of_the_last_moment_is_saved_before_a_sleep() {
    block_on(async {
        let mut module = before_a_sleep(Answers::All).await;
        assert_eq!(sleep_with_a_key_drive(&mut module).await, Next::Sleep);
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
        while !module.world.alerts.borrow().contains(&LOW_BATTERY) {
            if !module.controller.car.outputs_busy() {
                module.counter += 1;
                let unlock = module
                    .controller
                    .run_command(module.counter, Command::Unlock);
                assert_eq!(unlock.await, CONFIRMED);
                accepted += 1;
            }
            if module.pass().await == Next::Sleep {
                break;
            }
        }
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
