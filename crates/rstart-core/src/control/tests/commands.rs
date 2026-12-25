//! Commands of the app and of the bench console, up to what they switch.

use rstart_proto::{Command, FaultCode, OtaChunkReq, Packet};

use super::module::Module;
use super::updates::{chunk, manifest, request_in, spoiled_chunk, SETTLE_MS};
use super::*;
use crate::OtaState;

const CONFIRMED: CommandOutcome = CommandOutcome::Confirmed;
const REFUSED: CommandOutcome = CommandOutcome::Refused(RefusalReason::FaultLatched);
const START: Command = Command::Start { run_s: 600 };
const SWITCHING_ON: [Command; 5] = [
    START,
    Command::Lock,
    Command::Unlock,
    Command::TrunkRelease,
    Command::PanicPress,
];

fn new_data_month(module: &mut Module) {
    let now_ms = module.world.now_ms();
    module.controller.link.budget = DataBudgetGovernor::new(now_ms);
}

#[test]
fn every_button_of_the_app_presses_its_own_of_the_fob() {
    let buttons = [
        (Command::Lock, &[OutputMask::LOCK][..]),
        (Command::Unlock, &[OutputMask::UNLOCK; 2]),
        (Command::TrunkRelease, &[OutputMask::TRUNK; 2]),
        (Command::PanicPress, &[OutputMask::HORN]),
    ];
    block_on(async {
        let mut module = Module::new().await;
        // Until the car is known to stand still.
        module.run(SETTLE_MS).await;
        for (command, presses) in buttons {
            assert_eq!(module.command(command).await, CONFIRMED);
            module.run(3_000).await;
            assert_eq!(module.world.presses.take(), presses);
        }
    });
}

#[test]
fn a_run_is_extended_and_stopped() {
    block_on(async {
        let mut module = Module::new().await;
        module.start(60).await;
        let extend = Command::ExtendRun { add_s: 60 };
        assert_eq!(module.command(extend).await, CONFIRMED);
        module.run(90_000).await;
        assert!(module.is_running());
        assert_eq!(module.command(Command::Stop).await, CONFIRMED);
        assert_eq!(module.world.outputs.get(), OutputMask::NONE);
    });
}

#[test]
fn a_repeated_command_gets_its_first_answer_and_runs_once() {
    block_on(async {
        let mut module = Module::new().await;
        let lock = module.sign(Command::Lock).await;
        for _ in 0..2 {
            assert_eq!(module.execute(lock).await, CONFIRMED);
            module.run(2_000).await;
        }
        assert_eq!(*module.world.presses.borrow(), [OutputMask::LOCK]);

        // The next boot has forgotten the answer, but not the number.
        let mut module = module.reboot().await;
        module.counter -= 1;
        let old = CommandOutcome::Refused(RefusalReason::ReplayOrStaleCounter);
        assert_eq!(module.command(Command::Lock).await, old);
    });
}

#[test]
fn a_command_does_not_run_before_its_counter_is_saved() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.world.flash_fails_after.set(Some(0));
        for command in SWITCHING_ON {
            assert_eq!(module.command(command).await, REFUSED);
        }
        module.run(2 * SELF_TEST_MS).await;
        assert!(module.world.presses.borrow().is_empty());
        assert_eq!(module.world.self_tests.get(), 0);

        module.world.flash_fails_after.set(None);
        assert_eq!(module.command(START).await, CONFIRMED);
        let saved = sec_store(&module.world).load().await.unwrap();
        assert_eq!(saved.cmd_counter, module.counter);
    });
}

#[test]
fn with_an_unreadable_store_only_a_stop_is_taken() {
    block_on(async {
        let world = new_world();
        saves::make_unreadable(&world).await;
        let mut module = Module::boot(world, BootRecord::Confirmed, |_| {}).await;
        for command in SWITCHING_ON {
            assert_eq!(module.command(command).await, REFUSED);
        }
        assert_eq!(module.command(Command::RequestStatus).await, REFUSED);
        assert_eq!(module.command(Command::Stop).await, CONFIRMED);
        assert!(module.world.presses.borrow().is_empty());
        assert!(module.controller.bench_start(900).await.is_err());
    });
}

#[test]
fn the_reduced_mode_switches_nothing_on_and_takes_an_update() {
    block_on(async {
        let mut module = Module::with(|settings| settings.reduced = true).await;
        for command in SWITCHING_ON {
            assert_eq!(module.command(command).await, REFUSED);
        }
        assert_eq!(
            module.controller.bench_start(900).await,
            Err(REDUCED_REFUSAL)
        );
        let begin = Command::OtaBegin(manifest());
        assert_eq!(module.command(begin).await, CONFIRMED);
        let restart = module.run_to_end(10_000).await;
        assert_eq!(restart, Next::Restart("update staged"));
        assert!(module.world.presses.borrow().is_empty());
    });
}

#[test]
fn an_update_comes_over_the_relay_and_can_be_taken_back() {
    block_on(async {
        let mut module = Module::new().await;
        module.stage_update().await;
        assert_eq!(*module.slots.image.borrow(), updates::IMAGE);
        assert_eq!(module.command(Command::OtaAbort).await, CONFIRMED);
        assert_eq!(module.controller.updates.ota.state(), OtaState::Idle);
    });
}

#[test]
fn a_part_of_an_image_that_got_lost_is_asked_for_again() {
    let is_request = |p: &Packet| matches!(p, Packet::OtaChunkReq(_));
    block_on(async {
        let mut module = Module::new().await;
        module.run(SETTLE_MS).await;
        let begin = Command::OtaBegin(manifest());
        assert_eq!(module.command(begin).await, CONFIRMED);
        assert_eq!(module.count(is_request), 1);
        let answers = module.network.relay.borrow_mut().to_car.drain(..).count();
        assert_eq!(answers, 1);
        let restart = module.run_to_end(20_000).await;
        assert_eq!(restart, Next::Restart("update staged"));
        assert_eq!(*module.slots.image.borrow(), updates::IMAGE);
    });
}

#[test]
fn an_update_outlasts_a_time_out_of_reach_and_a_run() {
    block_on(async {
        for out_of_reach in [true, false] {
            let mut module = Module::new().await;
            module.run(SETTLE_MS).await;
            let begin = Command::OtaBegin(manifest());
            assert_eq!(module.command(begin).await, CONFIRMED);
            module.network.relay.borrow_mut().to_car.clear();
            if out_of_reach {
                module.network.out_of_reach.set(true);
                module.run(180_000).await;
                module.network.out_of_reach.set(false);
            } else {
                module.start(120).await;
                module.run(115_000).await;
                assert!(module.is_running());
            }
            let state = module.controller.updates.ota.state();
            assert!(matches!(state, OtaState::Receiving { .. }), "{state:?}");
            // The module may wait 10 minutes before it tries to connect again.
            let restart = module.run_to_end(900_000).await;
            assert_eq!(restart, Next::Restart("update staged"));
        }
    });
}

#[test]
fn an_image_with_wrong_bytes_is_refused_and_the_owner_hears_of_it() {
    let failed = AlertEvent::Fault(FaultCode::OtaVerifyFailed);
    block_on(async {
        let mut module = Module::new().await;
        module.relay.spoils_image = true;
        module.run(SETTLE_MS).await;
        let begin = Command::OtaBegin(manifest());
        assert_eq!(module.command(begin).await, CONFIRMED);
        module.run(1_000).await;
        assert_eq!(module.controller.updates.ota.state(), OtaState::Idle);
        assert_eq!(module.alerts(), [failed]);

        let mut module = Module::new().await;
        let mut mac = module.begin_bluetooth_update().await;
        for _ in 0..2 {
            let request = request_in(mac.receive());
            mac.send(&spoiled_chunk(request));
            module.run(100).await;
        }
        module.run(1_000).await;
        assert_eq!(module.controller.updates.ota.state(), OtaState::Idle);
        assert_eq!(module.alerts(), [failed]);
    });
}

#[test]
fn above_the_data_cap_no_update_begins_or_goes_on() {
    let begin = Command::OtaBegin(manifest());
    block_on(async {
        let mut module = Module::new().await;
        module.run(SETTLE_MS).await;
        module.use_up_data();
        let refused = CommandOutcome::Refused(RefusalReason::OtaUnsafeState);
        assert_eq!(module.command(begin).await, refused);

        new_data_month(&mut module);
        assert_eq!(module.command(begin).await, CONFIRMED);
        module.use_up_data();
        let first = OtaChunkReq {
            version: manifest().firmware_version,
            offset: 0,
            len: 512,
        };
        let answer = Packet::OtaChunkResp(chunk(first));
        module.controller.on_packet(answer).await;
        assert!(module.slots.image.borrow().is_empty());
        module.run(1_000).await;
        assert_eq!(module.controller.updates.ota.state(), OtaState::Idle);
        let given_up = AlertEvent::Fault(FaultCode::OtaVerifyFailed);
        assert_eq!(*module.world.alerts.borrow(), [given_up]);
    });
}

#[test]
fn an_accepted_start_switches_bluetooth_off_before_its_self_test() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(SETTLE_MS).await;
        assert_eq!(module.command(Command::EnableBleOta).await, CONFIRMED);
        module.run(100).await;
        assert!(module.air.radio_on.get());

        module.world.press_brake(0, 1_000);
        assert_ne!(module.command(START).await, CONFIRMED);
        assert!(module.air.radio_on.get());
        module.run(1_000).await;
        assert_eq!(module.command(START).await, CONFIRMED);
        assert!(!module.air.radio_on.get());
        assert_eq!(module.world.self_tests.get(), 0);
    });
}

#[test]
fn a_start_waits_for_the_fob_press_before_it() {
    block_on(async {
        let mut module = Module::new().await;
        assert_eq!(module.command(Command::Unlock).await, CONFIRMED);
        assert!(module.controller.car.outputs_busy());
        assert_eq!(module.command(START).await, CONFIRMED);
        assert_eq!(*module.world.presses.borrow(), [OutputMask::UNLOCK; 2]);
    });
}

/// The one moment at which a start might pass every check without a saved counter: a session has
/// ended, and its last output goes off 3 s later.
#[test]
fn a_start_around_the_end_of_a_session_is_refused_or_saved_first() {
    let (mut refused, mut confirmed) = (0, 0);
    block_on(async {
        for wait_ms in 2_950..3_050 {
            let mut module = Module::new().await;
            // Until the brake is known to be released.
            module.run(100).await;
            assert_eq!(module.controller.run_command(1, START).await, CONFIRMED);
            module.run(4_500).await;
            module.controller.run_command(2, Command::Stop).await;
            module.run(wait_ms - wait_ms % TICK_MS).await;
            module.world.clock.advance(wait_ms % TICK_MS);
            if module.controller.run_command(3, START).await == CONFIRMED {
                let saved = sec_store(&module.world).load().await.unwrap();
                assert_eq!(saved.cmd_counter, 3);
                confirmed += 1;
            } else {
                refused += 1;
            }
        }
    });
    assert!(refused > 0 && confirmed > 0, "{refused} {confirmed}");
}

/// The fakes check that flash is never written with an output on or a press waiting, and that no
/// two fob outputs are ever on.
#[test]
fn random_commands_and_brake_presses_keep_the_rules() {
    let mut random = random(1);
    block_on(async {
        let mut module = Module::new().await;
        module.world.flash_write_ms.set(3);
        let mut starts = 0;
        for _ in 0..100 {
            let command = match random(8) {
                0..=2 => Command::Start { run_s: 60 },
                3 => Command::Stop,
                n => SWITCHING_ON[n as usize - 3],
            };
            let outcome = module.command(command).await;
            starts += u32::from(command == Command::Start { run_s: 60 } && outcome == CONFIRMED);
            if random(3) == 0 {
                module.world.press_brake(u64::from(random(3_000)), 400);
            }
            module.run(u64::from(random(9_000))).await;
        }
        assert!(starts > 10, "{starts}");
    });
}

#[test]
fn a_start_from_the_bench_is_refused_with_a_low_battery() {
    let locked_out = |state: &mut PersistentState| state.low_battery_lockout = true;
    block_on(async {
        let mut module = Module::with_state(locked_out, |_| {}).await;
        module.run(100).await;
        let low = CommandOutcome::Refused(RefusalReason::LowBatteryLockout);
        assert_eq!(module.controller.bench_start(900).await, Ok(low));
    });
}

#[test]
fn a_start_from_the_bench_keeps_every_check_and_can_be_cancelled() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(100).await;
        let (world, controller) = (module.world.clone(), &mut module.controller);
        // Left from an earlier command.
        world.bench_cancelled.set(true);
        world.press_brake(0, 1_000);
        controller.car.tick().await;
        run_for(&mut controller.car, &world, 100).await;
        let pressed = Ok(CommandOutcome::Refused(RefusalReason::BrakePressed));
        assert_eq!(controller.bench_start(900).await, pressed);
        run_for(&mut controller.car, &world, 1_000).await;

        // The start waits until a bench output has been off for a while.
        world.bench_output.set(true);
        let switch_off = async {
            world.clock.sleep_ms(BENCH_WAIT_MS / 2).await;
            world.bench_cancelled.set(true);
            pending::<()>().await;
        };
        let Either::First(outcome) = select(controller.bench_start(900), switch_off).await else {
            unreachable!()
        };
        assert_eq!(outcome, Err("cancelled, not run"));
        assert!(controller.car.flash().is_some());
        assert_eq!(controller.bench_start(900).await, Ok(CONFIRMED));
    });
}
