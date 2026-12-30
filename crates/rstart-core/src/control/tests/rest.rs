//! The rests of a parked module, and what comes after them.

use rstart_proto::{Command, Packet};

use super::module::{goes_on, Answers, Module};
use super::updates::manifest;
use super::*;
use crate::ntc::CABIN_PARKED_INTERVAL_MS;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const CONFIRMED: CommandOutcome = CommandOutcome::Confirmed;
const NO_EXPANDER: CommandOutcome = CommandOutcome::FaultAborted(FaultCode::ExpanderBusFault);
/// The inputs are read for this long before anything goes by them.
const FRESH_MS: u64 = 30;
/// How long the expander may take after a rest.
const EXPANDER_WAKE_MAX_MS: u64 = 1_500;
/// How long the fake expander takes.
const EXPANDER_WAKE_MS: u64 = 400;

fn may_rest(settings: &mut Settings) {
    settings.parked_rest = true;
}

/// A module that would rest now, and has done so before.
async fn resting_module() -> Module {
    resting_module_with(|_| {}).await
}

async fn resting_module_with(change: impl FnOnce(&mut Settings)) -> Module {
    let mut module = Module::with(|settings| {
        may_rest(settings);
        change(settings);
    })
    .await;
    module.world.expander_silent_ms.set(EXPANDER_WAKE_MS);
    module.run(MINUTE_MS).await;
    module.run_to_rest().await;
    module
}

impl Module {
    /// Goes on until a rest has just ended.
    async fn run_to_rest(&mut self) {
        let rests = self.world.rests.borrow().len();
        self.run_until(|module| module.world.rests.borrow().len() > rests)
            .await;
    }

    /// The same, but the module would rest again at once.
    async fn run_to_begin_of_rest(&mut self) {
        self.run_to_rest().await;
        self.controller.note_wake();
        while self.controller.rest_or_go_on() == Next::Again {
            run_for(&mut self.controller.car, &self.world, TICK_MS).await;
        }
    }

    fn would_rest(&mut self) -> bool {
        self.controller.rest_or_go_on() != Next::Again
    }

    /// The share of the last `ms` in which the module rested (%).
    fn rested_pct(&self, ms: u64) -> u64 {
        let from_ms = self.world.now_ms() - ms;
        let rests = self.world.rests.borrow();
        let rested_ms: u64 = rests
            .iter()
            .filter(|(began_ms, _)| *began_ms >= from_ms)
            .map(|(began_ms, ended_ms)| ended_ms - began_ms)
            .sum();
        rested_ms * 100 / ms
    }
}

/// Without the listens, which end most rests.
fn without_listens(settings: &mut Settings) {
    settings.can.can_parked_sample_interval_ms = 0;
}

#[test]
fn a_parked_module_rests_most_of_the_time_and_never_longer_than_allowed() {
    block_on(async {
        let mut module = resting_module().await;
        module.run(HOUR_MS).await;
        assert!(module.rested_pct(HOUR_MS) >= 90);
        // `World::rest` checks each rest; the listens keep their interval.
        let rests = module.world.rests.borrow();
        let longest_ms = rests.iter().map(|(from_ms, to_ms)| to_ms - from_ms).max();
        assert!((4_900..=REST_MAX_MS).contains(&longest_ms.unwrap()));
    });
}

#[test]
fn a_module_that_may_not_rest_never_does_and_keeps_its_expander() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(10 * MINUTE_MS).await;
        assert!(module.world.rests.borrow().is_empty());
        assert!(module.controller.car.state.expander_ok);
        assert_eq!(module.world.killed_at_ms.get(), None);
        assert!(module.world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
    });
}

/// Each of these alone keeps the module awake. Nothing else has changed.
#[test]
fn every_condition_keeps_the_module_awake_by_itself() {
    type Change = fn(&mut Module);
    let changes: [(&str, Change); 14] = [
        ("setting", |m| m.controller.settings.parked_rest = false),
        ("reduced mode", |m| {
            m.controller.car.state.supervisor.reduced = true;
        }),
        ("bench output", |m| m.world.bench_output.set(true)),
        ("command", |m| {
            let now_ms = m.world.now_ms();
            m.controller.link.hold.on_challenge(now_ms);
        }),
        ("cabin sensor", |m| {
            let now_ms = m.world.now_ms();
            m.controller.cabin.request_read();
            assert_eq!(m.controller.cabin.poll(now_ms, false), CabinAction::PowerOn);
        }),
        ("update window", |m| {
            let (now_ms, state) = (m.world.now_ms(), &mut m.controller.car.state);
            let (window, supervisor) = (&mut state.ble_window, &state.supervisor);
            let opened = window.enable_ble_ota(now_ms, supervisor, &state.engine);
            assert_eq!(opened, Ok(()));
        }),
        ("bluetooth", |m| m.air.radio_on.set(true)),
        ("search", |m| {
            let (now_ms, gps) = (m.world.now_ms(), &mut m.controller.car.state.drive.gps);
            gps.note_state(now_ms, IgnitionState::DrivingKey { off_since_ms: None }, 50);
        }),
        ("can", |m| m.controller.car.state.can.can_powered = true),
        ("listen", |m| m.controller.car.state.can.listen_now()),
        ("brake", |m| m.controller.car.state.snap.brake = true),
        ("start sense", |m| {
            m.controller.car.state.snap.start_sense = true;
        }),
        ("inputs", |m| m.controller.note_wake()),
        ("attempt to connect", |m| {
            m.controller.link.restart_called_off()
        }),
    ];
    block_on(async {
        for (what, change) in changes {
            let mut module = resting_module().await;
            module.run_to_begin_of_rest().await;
            assert!(module.would_rest(), "{what}");
            change(&mut module);
            assert!(!module.would_rest(), "{what}");
        }
    });
}

#[test]
fn a_queued_press_and_the_cooldown_after_a_failed_one_keep_the_module_awake() {
    block_on(async {
        for works in [true, false] {
            let mut module = resting_module().await;
            module.run_to_begin_of_rest().await;
            let car = &mut module.controller.car;
            if works {
                assert!(car.outputs_ready().await);
                assert_eq!(car.press(FobCommand::Lock).await, CONFIRMED);
                assert_eq!(car.state.supervisor.state(), IgnitionState::Parked);
            } else {
                assert_eq!(car.press(FobCommand::Lock).await, NO_EXPANDER);
                assert!(!car.outputs_busy());
                assert_ne!(car.state.supervisor.state(), IgnitionState::Parked);
            }
            assert!(!module.would_rest());
        }
    });
}

#[test]
fn an_update_and_a_new_image_keep_the_module_awake() {
    block_on(async {
        let mut module = resting_module().await;
        module.run_to_begin_of_rest().await;
        let controller = &mut module.controller;
        let begun = controller.updates.begin(manifest(), &controller.car).await;
        assert!(begun.is_ok(), "{begun:?}");
        assert!(!module.would_rest());

        for (record, may_rest_now) in [
            (BootRecord::Unconfirmed { boots: 1 }, false),
            (BootRecord::Confirmed, true),
        ] {
            let mut module = Module::boot(new_world(), record, may_rest).await;
            // Only a packet of the relay confirms the image.
            module.relay.answers = Answers::Nothing;
            let (now_ms, gps) = (
                module.world.now_ms(),
                &mut module.controller.car.state.drive.gps,
            );
            gps.on_fix_result(now_ms, Some(GnssFix::default()));
            module.run(MINUTE_MS).await;
            let has_rested = !module.world.rests.borrow().is_empty();
            assert_eq!(has_rested, may_rest_now);
        }
    });
}

#[test]
fn a_trip_that_waits_for_its_place_keeps_the_module_awake() {
    block_on(async {
        let mut module = resting_module().await;
        let fix_wait_ms = module.controller.settings.can.trip_end_fix_timeout_ms;
        module.drive(50, 20_000).await;
        // As if the search had been made, and nobody had told the trip.
        let (now_ms, gps) = (
            module.world.now_ms(),
            &mut module.controller.car.state.drive.gps,
        );
        assert!(gps.should_acquire_fix(now_ms + MINUTE_MS, IgnitionState::Parked, 0));
        let rests = module.world.rests.borrow().len();
        module.run(fix_wait_ms - 10_000).await;
        assert!(!module.controller.car.state.can.can_powered);
        assert_eq!(module.world.rests.borrow().len(), rests);
        module.run(MINUTE_MS).await;
        assert!(module.world.rests.borrow().len() > rests);
    });
}

#[test]
fn a_low_battery_brings_the_deep_sleep_after_an_hour_with_rests() {
    block_on(async {
        let mut module = resting_module().await;
        module.world.vbat_mv.set(12_100);
        let began_ms = module.world.now_ms();
        let next = module.run_to_end(6 * HOUR_MS).await;
        assert_eq!(next, Next::Sleep { save_age_s: 0 });
        let awake_ms = module.world.now_ms() - began_ms;
        assert!(awake_ms <= 5 * HOUR_MS + 2 * MINUTE_MS, "{awake_ms}");
        assert_eq!(module.alerts().len(), 1);
        assert!(module.rested_pct(HOUR_MS) >= 85);
    });
}

/// The converter may need a moment after a rest. The highest reading of 30 s counts, and one like
/// that of a charger begins the rest of the battery again.
#[test]
fn a_wrong_first_reading_after_a_rest_hides_no_empty_battery() {
    const EMPTY_MV: u16 = 11_400;
    for first_mv in [12_600, 13_300] {
        block_on(async {
            let mut module = resting_module().await;
            let end_ms = module.world.now_ms() + HOUR_MS;
            let mut rested = true;
            while !module.controller.battery.start_locked_out() {
                assert!(module.world.now_ms() < end_ms, "{first_mv} mV hid it");
                let vbat_mv = if rested { first_mv } else { EMPTY_MV };
                module.world.vbat_mv.set(vbat_mv);
                rested = matches!(module.pass().await, Next::Rest { .. });
            }
        });
    }
}

/// The start lockout after a deep sleep forbids the search, for as long as the battery is low.
#[test]
fn a_search_that_the_low_battery_forbids_does_not_keep_the_module_awake() {
    block_on(async {
        let world = new_world();
        let state = PersistentState {
            alert_epoch: 1,
            low_battery_lockout: true,
            ..PersistentState::default()
        };
        sec_store(&world).save(&state).await.unwrap();
        world.vbat_mv.set(CHARGING_MV);
        let mut module = Module::boot(world, BootRecord::Confirmed, |settings| {
            may_rest(settings);
            settings.slept_s = Some(900);
        })
        .await;
        module.run(1_000).await;
        module.world.vbat_mv.set(11_900);
        let car = &mut module.controller.car;
        let driving = IgnitionState::DrivingKey { off_since_ms: None };
        car.state.drive.gps.note_state(car.now_ms(), driving, 50);
        module.run(10 * MINUTE_MS).await;
        assert!(module.controller.battery.start_locked_out());
        assert!(module
            .controller
            .car
            .state
            .drive
            .gps
            .wants_fix(IgnitionState::Parked));
        assert!(module.rested_pct(5 * MINUTE_MS) >= 90);
    });
}

#[test]
fn the_module_stays_awake_until_the_relay_has_had_time_to_answer() {
    block_on(async {
        let mut module = resting_module().await;
        module.run_to_begin_of_rest().await;
        let controller = &mut module.controller;
        let keepalive = Packet::Keepalive {
            vbat_mv: RESTING_MV,
            state: 0,
        };
        let sent = controller.link.send(&mut controller.car, &keepalive).await;
        assert_eq!(sent, Ok(()));
        assert!(!module.would_rest());
        let world = module.world.clone();
        run_for(&mut module.controller.car, &world, 900).await;
        assert!(!module.would_rest());
        run_for(&mut module.controller.car, &world, 100).await;
        assert!(module.would_rest());
    });
}

#[test]
fn a_look_for_data_that_found_some_or_failed_keeps_the_module_awake() {
    block_on(async {
        for fails in [false, true] {
            let mut module = resting_module().await;
            module.run_to_begin_of_rest().await;
            module.world.clock.advance(250);
            if fails {
                module.network.out_of_reach.set(true);
            } else {
                module.send(&Packet::DistanceSupported);
            }
            let controller = &mut module.controller;
            let packet = controller.link.receive(&mut controller.car).await;
            assert_eq!(packet.is_none(), fails);
            assert!(!module.would_rest());
            module.network.out_of_reach.set(false);
            module.world.clock.advance(250);
            let controller = &mut module.controller;
            assert_eq!(controller.link.receive(&mut controller.car).await, None);
            assert!(module.would_rest());
        }
    });
}

#[test]
fn a_rest_ends_in_time_for_what_comes_next() {
    let check_gaps = |times: &[u64], gap_ms: u64| {
        assert!(times.len() >= 4);
        for pair in times.windows(2) {
            assert!((pair[1] - pair[0]).abs_diff(gap_ms) <= 100, "{times:?}");
        }
    };
    block_on(async {
        // The keepalives and the cabin readings, which are not due together.
        let mut module = resting_module_with(without_listens).await;
        let asked_ms = module.controller.cabin_asked_ms.unwrap() - 77_000;
        module.controller.cabin_asked_ms = Some(asked_ms);
        let (mut sent, mut read) = (Vec::new(), vec![asked_ms]);
        let end_ms = module.world.now_ms() + 4 * CABIN_PARKED_INTERVAL_MS;
        let is_keepalive = |p: &Packet| matches!(p, Packet::Keepalive { .. });
        while module.world.now_ms() < end_ms {
            let keepalives = module.count(is_keepalive);
            assert!(goes_on(&module.pass().await));
            if module.count(is_keepalive) > keepalives {
                sent.push(module.world.now_ms());
            }
            let asked_ms = module.controller.cabin_asked_ms.unwrap();
            if read.last() != Some(&asked_ms) {
                read.push(asked_ms);
            }
        }
        check_gaps(&sent, 3 * MINUTE_MS);
        check_gaps(&read, CABIN_PARKED_INTERVAL_MS);

        // The attempts to connect: 30 s, 2 min and 10 min after a failed one.
        module.network.out_of_reach.set(true);
        module.run(20 * MINUTE_MS).await;
        assert!(!module.controller.link.is_up());
        assert!(module.rested_pct(15 * MINUTE_MS) >= 95);
        let attempts = module.network.calls_of("power_on");
        let waits: Vec<u64> = attempts[1..].windows(2).map(|w| w[1] - w[0]).collect();
        for (wait_ms, planned_ms) in waits.iter().zip([2 * MINUTE_MS, 10 * MINUTE_MS]) {
            assert!(wait_ms.abs_diff(planned_ms) <= 100, "{waits:?}");
        }
    });
}

#[test]
fn a_relay_that_acknowledges_nothing_does_not_keep_the_module_awake() {
    block_on(async {
        let mut module = resting_module().await;
        module.relay.answers = Answers::NoAcks;
        module.raise(AlertEvent::RemoteStartExpired).await;
        module.world.flash_fails_after.set(Some(0));
        module
            .controller
            .saves
            .edit(|state| state.odometer_km = Some(1));
        module.run(3 * HOUR_MS).await;
        assert!(!module.controller.journal.alerts_settled());
        assert!(module.rested_pct(3 * HOUR_MS) > 90);
    });
}

/// S2: no output comes on before the ticks, the expander and fresh inputs are back.
#[test]
fn an_output_after_a_rest_waits_for_the_tick_the_expander_and_fresh_inputs() {
    block_on(async {
        for silent_ms in [0, EXPANDER_WAKE_MS] {
            let mut module = resting_module().await;
            let lock = module.sign(Command::Lock).await;
            // The hold is over, and the module rests again.
            module.run(MINUTE_MS).await;
            module.run_to_rest().await;
            let world = module.world.clone();
            world.expander_silent_ms.set(silent_ms);
            world.longest_unfed_ms.set(0);
            let (woke_ms, ticks) = (world.now_ms(), world.in_guard.borrow().len());
            assert!(world.reset_held.get());
            module.controller.note_wake();
            let counter = lock.payload.monotonic_counter;
            let outcome = module.controller.run_command(counter, Command::Lock).await;
            assert_eq!(outcome, CONFIRMED);
            assert_eq!(*world.presses.borrow(), [OutputMask::LOCK]);
            let waited_ms = world.now_ms() - woke_ms;
            let expected_ms = silent_ms.max(FRESH_MS);
            let in_time = expected_ms..expected_ms + 30;
            assert!(in_time.contains(&waited_ms), "{waited_ms}");
            let ticked = world.in_guard.borrow().len() - ticks;
            assert!(ticked as u64 >= waited_ms / LONGEST_GAP_MS, "{ticked}");
            assert!(world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
        }
    });
}

/// S3: nothing is written to flash with a press queued, also right after a wake.
#[test]
fn flash_waits_for_a_press_that_is_queued_right_after_a_wake() {
    block_on(async {
        let mut module = resting_module().await;
        assert!(module.controller.car.flash().is_some());
        module.controller.note_wake();
        let car = &mut module.controller.car;
        assert!(car.outputs_ready().await);
        for button in [FobCommand::Lock, FobCommand::Unlock] {
            assert_eq!(car.press(button).await, CONFIRMED);
            assert!(car.flash().is_none());
        }
        let mut waited = 0;
        while module.controller.car.outputs_busy() {
            assert!(module.controller.car.flash().is_none());
            // The fake flash also fails the test when it is written meanwhile.
            module.controller.saves.edit(|state| state.last_unix_s += 1);
            assert!(goes_on(&module.pass().await));
            waited += 1;
        }
        assert!(waited > 100);
        assert!(module.controller.car.flash().is_some());
    });
}

/// S5: one fob output at a time, with a gap after each, and no rest cuts either short.
#[test]
fn presses_around_a_rest_keep_their_length_and_their_gap() {
    let config = IgnitionConfig::default_config();
    block_on(async {
        let mut module = resting_module().await;
        for button in [Command::Unlock, Command::Lock] {
            assert_eq!(module.command(button).await, CONFIRMED);
        }
        let mut changes = vec![(module.world.now_ms(), module.world.outputs.get())];
        let rests = module.world.rests.borrow().len();
        while module.world.rests.borrow().len() == rests {
            assert!(goes_on(&module.pass().await));
            let outputs = module.world.outputs.get();
            if changes.last().unwrap().1 != outputs {
                changes.push((module.world.now_ms(), outputs));
            }
        }
        let (unlock, lock, off) = (OutputMask::UNLOCK, OutputMask::LOCK, OutputMask::NONE);
        let masks: Vec<OutputMask> = changes.iter().map(|(_, mask)| *mask).collect();
        assert_eq!(masks.last(), Some(&off));
        assert!(
            [unlock, lock].iter().any(|b| masks.contains(b)),
            "{masks:?}"
        );
        assert_eq!(*module.world.presses.borrow(), [unlock, unlock, lock]);
        for pair in changes.windows(2).skip(1) {
            let lasted_ms = pair[1].0 - pair[0].0;
            let least_ms = match pair[0].1 == off {
                true => config.fob_gap_ms,
                false => config.fob_press_ms,
            };
            assert!(lasted_ms + TICK_MS >= least_ms, "{changes:?}");
        }
        assert!(!module.controller.car.state.supervisor.fob_busy());
    });
}

/// S6: the brake that went down during a rest is known before a start is decided.
#[test]
fn a_brake_pressed_during_a_rest_refuses_a_start_at_once() {
    block_on(async {
        let mut module = resting_module().await;
        module.world.press_brake(0, MINUTE_MS);
        module.controller.note_wake();
        assert!(!module.controller.car.state.snap.brake, "not read yet");
        let start = Command::Start { run_s: 600 };
        let outcome = module.controller.run_command(1, start).await;
        let pressed = CommandOutcome::Refused(RefusalReason::BrakePressed);
        assert_eq!(outcome, pressed);

        // And one that goes down in a run after a rest ends it.
        let mut module = resting_module().await;
        module.start(600).await;
        module.world.press_brake(100, MINUTE_MS);
        module.run(1_000).await;
        assert!(module.world.killed_at_ms.get().is_some());
        assert!(!module.ignition().is_session());
    });
}

/// The brake tap goes unseen, which the wording of S2 allows.
#[test]
fn a_brake_held_until_after_a_rest_is_seen_and_ends_the_rests() {
    block_on(async {
        let mut module = resting_module().await;
        module.world.press_brake(1_000, MINUTE_MS);
        module.run(REST_MAX_MS + 500).await;
        assert!(module.controller.car.state.snap.brake);
        let rests = module.world.rests.borrow().len();
        module.run(30_000).await;
        assert_eq!(module.world.rests.borrow().len(), rests);
    });
}

#[test]
fn a_silent_expander_refuses_every_command_that_needs_it() {
    block_on(async {
        let start = Command::Start { run_s: 600 };
        for command in [
            start,
            Command::Lock,
            Command::TrunkRelease,
            Command::PanicPress,
        ] {
            let mut module = resting_module().await;
            module.world.expander_silent_ms.set(u64::MAX);
            module.controller.note_wake();
            let asked_ms = module.world.now_ms();
            let outcome = module.controller.run_command(1, command).await;
            assert_eq!(outcome, NO_EXPANDER);
            let waited_ms = module.world.now_ms() - asked_ms;
            let in_time = EXPANDER_WAKE_MAX_MS..EXPANDER_WAKE_MAX_MS + 30;
            assert!(in_time.contains(&waited_ms), "{waited_ms}");
            assert!(module.world.presses.borrow().is_empty());
            assert!(!module.ignition().is_session());
            // The command can never run again.
            let saved = sec_store(&module.world).load().await.unwrap();
            assert_eq!(saved.cmd_counter, 1);
        }
    });
}

#[test]
fn a_challenge_wakes_the_expander_before_the_command_comes() {
    block_on(async {
        let mut module = resting_module().await;
        assert!(module.world.reset_held.get());
        let lock = module.sign(Command::Lock).await;
        assert!(!module.world.reset_held.get());
        module.run(EXPANDER_WAKE_MS + 50).await;
        assert!(module.controller.car.state.expander_ok);
        let asked_ms = module.world.now_ms();
        assert_eq!(module.execute(lock).await, CONFIRMED);
        assert!(module.world.now_ms() - asked_ms <= 300);
    });
}

#[test]
fn the_expander_works_again_when_the_owner_drives_and_for_the_cabin_sensor() {
    block_on(async {
        let mut module = resting_module().await;
        module.drive(50, 20_000).await;
        assert!(!module.world.reset_held.get());
        assert!(module.controller.car.state.expander_ok);

        module.run_to_rest().await;
        let readings = module.world.aux_writes.get();
        module.run(CABIN_PARKED_INTERVAL_MS).await;
        assert_eq!(module.world.aux_writes.get(), readings + 2);
        assert!(module.controller.cabin.reading().is_some());
    });
}

/// The car's buses talk for `ms`.
async fn run_awake(module: &mut Module, ms: u64) {
    let end_ms = module.world.now_ms() + ms;
    while module.world.now_ms() < end_ms {
        if module.world.can_on.get() {
            let frame = CanFrame {
                id: 0x350,
                ..CanFrame::default()
            };
            let frames = &module.world.frames;
            frames.borrow_mut().push_back((CanBusId::Hs, frame));
        }
        assert!(goes_on(&module.pass().await));
    }
}

#[test]
fn the_last_lock_press_outlasts_the_rests() {
    block_on(async {
        let mut module = resting_module().await;
        assert_eq!(module.command(Command::Lock).await, CONFIRMED);
        run_awake(&mut module, 12_000).await;
        module.run(10 * MINUTE_MS).await;
        assert!(module.rested_pct(5 * MINUTE_MS) >= 90);
        let can = &module.controller.car.state.can;
        assert_eq!(can.lock_state, LockState::Locked);
        assert!(can.lock_is_from_press());
        // Neither does the wake of the expander for the next command forget it.
        module.sign(Command::RequestStatus).await;
        module.run(100).await;
        assert!(!module.controller.car.state.expander_ok);
        let can = &module.controller.car.state.can;
        assert_eq!(can.lock_state, LockState::Locked);
    });
}

#[test]
fn two_datagrams_at_one_wake_are_both_read_before_the_next_rest() {
    block_on(async {
        let mut module = resting_module().await;
        module.send(&Packet::ChallengeReq { req_id: 1 });
        module.send(&Packet::ChallengeReq { req_id: 2 });
        // Without the hold of a command, which would keep the module awake.
        let rests = module.world.rests.borrow().len();
        module.run(600).await;
        assert!(module.network.relay.borrow().to_car.is_empty());
        assert_eq!(module.world.rests.borrow().len(), rests);

        let mut module = resting_module().await;
        for _ in 0..2 {
            module.send(&Packet::DistanceSupported);
        }
        let rests = module.world.rests.borrow().len();
        module
            .run_until(|m| m.world.rests.borrow().len() > rests)
            .await;
        assert!(module.network.relay.borrow().to_car.is_empty());
    });
}

/// The last look for data was a moment ago, and it would be long until the next.
#[test]
fn a_datagram_that_ends_a_rest_at_once_is_read_in_the_next_pass() {
    block_on(async {
        let mut module = resting_module().await;
        while !matches!(module.controller.pass().await, Next::Rest { .. }) {
            module.controller.car.idle().await;
        }
        module.send(&Packet::DistanceSupported);
        assert!(goes_on(&module.controller.pass().await));
        assert!(module.network.relay.borrow().to_car.is_empty());
        assert!(!module.would_rest());
    });
}

#[test]
fn a_loss_that_was_told_during_a_rest_brings_a_new_session() {
    block_on(async {
        let mut module = resting_module().await;
        let sessions = module.network.relay.borrow().car_keys.len();
        module.network.is_lost.set(true);
        module.run(MINUTE_MS).await;
        assert_eq!(module.network.relay.borrow().car_keys.len(), sessions + 1);
        assert!(module.controller.link.is_up());
    });
}

/// From the first byte of a command to its answer, whenever it comes.
#[test]
fn a_command_during_a_rest_is_answered_within_seconds() {
    block_on(async {
        let mut module = resting_module().await;
        for n in 0..20 {
            module.run(MINUTE_MS + 250 * n).await;
            let began_ms = module.world.now_ms();
            let button = [Command::Lock, Command::Unlock][n as usize % 2];
            assert_eq!(module.command(button).await, CONFIRMED);
            let took_ms = module.world.now_ms() - began_ms;
            assert!(took_ms <= 2_500, "{took_ms}");
        }
    });
}

#[test]
fn a_sleep_test_of_the_console_begins_only_with_everything_off_and_kill_held() {
    type Change = fn(&mut Module);
    let refused: [(&str, Change); 8] = [
        ("bench output", |m| m.world.bench_output.set(true)),
        ("can", |m| m.world.wants_can.set(true)),
        ("press", |m| {
            let car = &mut m.controller.car;
            assert_eq!(block_on(car.press(FobCommand::Lock)), CONFIRMED);
        }),
        ("cooldown after a failed press", |m| {
            m.world.expander_up_at_ms.set(u64::MAX);
            let car = &mut m.controller.car;
            assert_eq!(block_on(car.press(FobCommand::Lock)), NO_EXPANDER);
            assert!(!car.outputs_busy());
        }),
        ("reduced mode", |m| {
            m.controller.car.state.supervisor.reduced = true;
        }),
        ("bluetooth", |m| m.air.radio_on.set(true)),
        ("command", |m| {
            let now_ms = m.world.now_ms();
            m.controller.link.hold.on_challenge(now_ms);
        }),
        ("update", |m| {
            let controller = &mut m.controller;
            let begun = block_on(controller.updates.begin(manifest(), &controller.car));
            assert!(begun.is_ok());
        }),
    ];
    let module = || async {
        let mut module = Module::new().await;
        module.run(MINUTE_MS).await;
        module
    };
    block_on(async {
        for (what, change) in refused {
            let mut module = module().await;
            change(&mut module);
            let world = module.world.clone();
            let answer = module.controller.bench_before_sleep().await;
            assert!(answer.is_err(), "{what}");
            assert!(!world.reset_held.get(), "{what}");
        }

        let mut module = module().await;
        let world = module.world.clone();
        // Also when a listen has just begun.
        module.controller.car.state.can.listen_now();
        let answer = module.controller.bench_before_sleep().await;
        assert_eq!(answer, Ok(()));
        assert!(!module.controller.car.state.can.can_powered);
        assert!(world.reset_held.get());

        // Off again, the expander works again without a command.
        module.controller.bench_allow_rest(false);
        module.run(2_000).await;
        assert!(module.controller.car.state.expander_ok);
    });
}

#[test]
fn the_console_switches_the_rests_on_and_off() {
    block_on(async {
        let mut module = Module::new().await;
        module.controller.bench_allow_rest(true);
        module.run(2 * MINUTE_MS).await;
        let rests = module.world.rests.borrow().len();
        assert!(rests > 0);
        module.controller.bench_allow_rest(false);
        module.run(MINUTE_MS).await;
        assert_eq!(module.world.rests.borrow().len(), rests);
        assert!(module.controller.car.state.expander_ok);
    });
}
