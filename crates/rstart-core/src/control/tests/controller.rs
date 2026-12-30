//! What else belongs to a pass of the main loop.

use rstart_proto::{
    Command, FaultCode, LogAck, LogBody, LogEvent, LogStream, OtaChunkReq, Packet,
    UNKNOWN_CABIN_C_X10,
};

use super::module::{Answers, Module};
use super::updates::{chunk, manifest};
use super::*;
use crate::testing::trip;

const MINUTE_MS: u64 = 60_000;
/// Refuses a start, but brings no sleep.
const LOW_MV: u16 = 11_800;
/// Brings a sleep.
const EMPTY_MV: u16 = 11_400;

#[test]
fn a_brake_ends_a_run_while_the_modem_hangs() {
    block_on(async {
        for method in ["udp_send", "udp_recv"] {
            let mut module = Module::new().await;
            module.start(600).await;
            module.world.longest_unfed_ms.set(0);
            module.network.hangs.set(Some(method));
            let (world, network) = (module.world.clone(), module.network.clone());
            let driver = async {
                while network.hangs.get().is_some() {
                    world.clock.sleep_ms(1).await;
                }
                world.press_brake(1_000, 1_000);
                world.clock.sleep_ms(1_000 + KILL_WITHIN_MS).await;
            };
            let Either::Second(()) = select(module.run(2 * MINUTE_MS), driver).await else {
                unreachable!()
            };
            assert_eq!(module.world.outputs.get(), OutputMask::NONE);
            assert!(module.world.longest_unfed_ms.get() <= LONGEST_GAP_MS);
        }
    });
}

#[test]
fn an_alert_of_a_tick_is_told_and_sent_once() {
    block_on(async {
        let mut module = Module::new().await;
        module.start(60).await;
        module.run(3 * MINUTE_MS).await;
        assert_eq!(
            *module.world.alerts.borrow(),
            [AlertEvent::RemoteStartExpired]
        );
        assert_eq!(module.alerts(), [AlertEvent::RemoteStartExpired]);
    });
}

#[test]
fn an_alert_during_a_run_is_in_flash_soon_after_it() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.run(1_000).await;
        module.counter += 1;
        let start = Command::Start { run_s: 60 };
        module.controller.run_command(module.counter, start).await;
        module.run(MINUTE_MS).await;
        assert!(module.is_running());
        module
            .raise(AlertEvent::WarmupReady { coolant_c: 60 })
            .await;
        module.run(MINUTE_MS).await;
        // The power fails.
        let mut module = module.reboot().await;
        module.run(5_000).await;
        let warm = AlertEvent::WarmupReady { coolant_c: 60 };
        assert_eq!(module.alerts(), [warm, AlertEvent::RemoteStartExpired]);
    });
}

#[test]
fn without_a_log_an_alert_is_sent_at_once() {
    block_on(async {
        let mut module = Module::with(|settings| settings.reduced = true).await;
        module.run(1_000).await;
        module.raise(AlertEvent::RemoteStartExpired).await;
        assert_eq!(module.alerts(), [AlertEvent::RemoteStartExpired]);
        // There is nothing to send it from again.
        module.relay.answers = Answers::NoAcks;
        module.run(MINUTE_MS).await;
        assert_eq!(module.alerts().len(), 1);
    });
}

#[test]
fn a_silent_relay_is_given_up_sooner_while_something_waits_for_it() {
    block_on(async {
        for (alert_waits, sessions) in [(false, 1), (true, 2)] {
            let mut module = Module::new().await;
            module.run(MINUTE_MS).await;
            // No keepalive tells of the silence in this time.
            module.use_up_data();
            module.relay.answers = Answers::Nothing;
            if alert_waits {
                module.raise(AlertEvent::RemoteStartExpired).await;
            }
            module.run(4 * MINUTE_MS).await;
            assert_eq!(module.network.relay.borrow().car_keys.len(), sessions);
        }
    });
}

#[test]
fn a_relay_that_has_forgotten_the_session_gets_a_new_one_within_a_minute_of_a_keepalive() {
    let interval_ms = crate::PowerGpsConfig::default_config().normal_keepalive_ms;
    block_on(async {
        let mut module = Module::new().await;
        module.run(MINUTE_MS).await;
        module.relay.answers = Answers::Nothing;
        module.rest(interval_ms + MINUTE_MS + 5_000).await;
        assert_eq!(module.network.relay.borrow().car_keys.len(), 2);
    });
}

#[test]
fn above_the_data_cap_no_trip_waits_for_the_relay() {
    block_on(async {
        for (over_cap, sessions) in [(false, 2), (true, 1)] {
            let mut module = Module::new().await;
            module.run(MINUTE_MS).await;
            module.relay.answers = Answers::Nothing;
            module.controller.car.queue_trip(trip(1));
            module.run(1_000).await;
            if over_cap {
                module.use_up_data();
            }
            module.run(4 * MINUTE_MS).await;
            assert_eq!(module.network.relay.borrow().car_keys.len(), sessions);
        }
    });
}

#[test]
fn a_battery_at_rest_refuses_a_start_but_one_under_load_does_not() {
    let start = Command::Start { run_s: 600 };
    block_on(async {
        // The start itself pulls the voltage down, here for longer than a battery is watched.
        let mut module =
            Module::with(|settings| settings.ignition.bypass_lead_ms = MINUTE_MS).await;
        module.rest(31 * MINUTE_MS).await;
        assert_eq!(module.command(start).await, CommandOutcome::Confirmed);
        module.world.vbat_mv.set(EMPTY_MV);
        module.run(80_000).await;
        assert!(module.is_running());

        let mut module = Module::new().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(31 * MINUTE_MS).await;
        assert_eq!(
            module.alerts(),
            [AlertEvent::LowBatteryWarning { vbat_mv: LOW_MV }]
        );
        let low = CommandOutcome::Refused(RefusalReason::LowBatteryLockout);
        assert_eq!(module.command(start).await, low);
        // The next boot knows it from the start.
        let mut module = module.reboot().await;
        module.world.vbat_mv.set(RESTING_MV);
        assert_eq!(module.command(start).await, low);
    });
}

#[test]
fn a_drive_on_the_key_ends_the_lockout_of_a_low_battery() {
    let start = Command::Start { run_s: 600 };
    let locked_out = |state: &mut PersistentState| state.low_battery_lockout = true;
    block_on(async {
        let mut module = Module::with_state(locked_out, |_| {}).await;
        let low = CommandOutcome::Refused(RefusalReason::LowBatteryLockout);
        assert_eq!(module.command(start).await, low);
        module.drive(50, 20_000).await;
        module.run(2 * MINUTE_MS).await;
        assert_eq!(module.command(start).await, CommandOutcome::Confirmed);
    });
}

/// Whether a parked car listens to CAN, which takes current from the battery.
async fn listens(module: &mut Module) -> bool {
    for _ in 0..60 {
        module.rest(1).await;
        if module.world.can_on.get() {
            return true;
        }
    }
    false
}

#[test]
fn a_low_battery_slows_neither_the_listens_nor_the_keepalives() {
    let is_keepalive = |p: &Packet| matches!(p, Packet::Keepalive { .. });
    block_on(async {
        let mut module = Module::new().await;
        module.world.vbat_mv.set(LOW_MV);
        module.rest(31 * MINUTE_MS).await;
        assert!(module.controller.battery.start_locked_out());
        assert!(listens(&mut module).await);
        let before = module.count(is_keepalive);
        module.rest(60 * MINUTE_MS).await;
        assert_eq!(module.count(is_keepalive) - before, 20);
    });
}

#[test]
fn an_update_restarts_the_module_although_starts_are_locked_out() {
    let locked_out = |state: &mut PersistentState| state.low_battery_lockout = true;
    block_on(async {
        let mut module = Module::with_state(locked_out, |_| {}).await;
        // Enough for an update, but not to end the lockout.
        module.world.vbat_mv.set(12_300);
        module.stage_update().await;
        let restart = module.run_to_end(2 * MINUTE_MS).await;
        assert_eq!(restart, Next::Restart("update staged"));
    });
}

#[test]
fn a_weak_battery_brings_a_reminder_once_a_day_with_the_cabin_deciding_how_weak() {
    const DAY_MS: u64 = 24 * 60 * MINUTE_MS;
    const WEAK_MV: u16 = 12_300;
    block_on(async {
        // The test car's cabin has 25 degrees. Without a sensor it may be cold.
        for (has_cabin_sensor, reminders) in [(true, 0), (false, 2)] {
            let mut module =
                Module::with(|settings| settings.has_cabin_sensor = has_cabin_sensor).await;
            module.world.vbat_mv.set(WEAK_MV);
            module.rest(2 * DAY_MS + MINUTE_MS).await;
            let weak = AlertEvent::LowBatteryWarning { vbat_mv: WEAK_MV };
            assert_eq!(module.alerts(), vec![weak; reminders]);
        }
    });
}

#[test]
fn a_start_that_fails_brings_no_second_reminder_but_a_run_does() {
    const WEAK_MV: u16 = 12_100;
    let start = Command::Start { run_s: 600 };
    block_on(async {
        for (rpm, reminders) in [(None, 1), (Some(900), 2)] {
            let mut module = Module::new().await;
            module.world.vbat_mv.set(WEAK_MV);
            module.rest(31 * MINUTE_MS).await;
            assert_eq!(module.command(start).await, CommandOutcome::Confirmed);
            if rpm.is_none() {
                module.command(Command::Stop).await;
            } else {
                module.run_until(|module| module.is_running()).await;
                module.run(10_000).await;
                module.command(Command::Stop).await;
            }
            module.world.vbat_mv.set(WEAK_MV);
            module.rest(40 * MINUTE_MS).await;
            let is_low =
                |alert: &&AlertEvent| matches!(alert, AlertEvent::LowBatteryWarning { .. });
            assert_eq!(module.alerts().iter().filter(is_low).count(), reminders);
        }
    });
}

#[test]
fn a_fuel_level_from_before_the_boot_gets_its_age_with_the_time() {
    block_on(async {
        let mut module = Module::new().await;
        assert_eq!(module.controller.snapshot().fuel_age_min, u16::MAX);
        module.run(1_000).await;
        assert_eq!(module.controller.snapshot().fuel_age_min, 60);

        // Unless the car has told a new one before.
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.world.fuel.set(200);
        module.drive(0, 5_000).await;
        module.network.out_of_reach.set(false);
        module.run(MINUTE_MS).await;
        assert!(module.controller.car.state.wall.is_known());
        assert!(module.controller.snapshot().fuel_age_min <= 1);
    });
}

#[test]
fn the_cabin_is_measured_now_and_then_and_its_sensor_is_off_between() {
    block_on(async {
        let mut module = Module::new().await;
        assert_eq!(
            module.controller.snapshot().cabin_c_x10,
            UNKNOWN_CABIN_C_X10
        );
        module.run(5_000).await;
        assert_ne!(
            module.controller.snapshot().cabin_c_x10,
            UNKNOWN_CABIN_C_X10
        );
        assert!(!module.world.aux_on.get());
        let writes = module.world.aux_writes.get();
        module.rest(30 * MINUTE_MS).await;
        assert_eq!(module.world.aux_writes.get() - writes, 4);

        let mut module = Module::with(|settings| settings.has_cabin_sensor = false).await;
        module.run(5_000).await;
        assert_eq!(module.world.aux_writes.get(), 0);
    });
}

#[test]
fn the_cabin_reading_uses_the_thermistor_of_the_settings() {
    block_on(async {
        // The test car's sensor sits at half the supply: its reference temperature.
        let mut module = Module::with(|settings| settings.ntc.ntc_t_c_x10 = 209).await;
        module.run(5_000).await;
        assert_eq!(module.controller.snapshot().cabin_c_x10, 209);
    });
}

#[test]
fn a_drive_on_the_key_leaves_two_records() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.drive(0, 5_000).await;
        module.run(5_000).await;
        let is_key = |record: &LogBody| {
            matches!(
                record,
                LogBody::Event(LogEvent::IgnitionOn | LogEvent::IgnitionOff)
            )
        };
        let mut records = module.records();
        records.retain(is_key);
        let [on, off] = [LogEvent::IgnitionOn, LogEvent::IgnitionOff].map(LogBody::Event);
        assert_eq!(records, [on, off]);
    });
}

#[test]
fn a_warm_engine_is_told_once_in_a_run() {
    block_on(async {
        let mut module = Module::new().await;
        module.world.coolant_c.set(20);
        module.start(600).await;
        module.run(MINUTE_MS).await;
        assert_eq!(module.world.alerts.borrow().len(), 0);
        module.world.coolant_c.set(80);
        module.run(MINUTE_MS).await;
        let warm = AlertEvent::WarmupReady { coolant_c: 80 };
        assert_eq!(*module.world.alerts.borrow(), [warm]);
    });
}

#[test]
fn a_new_image_is_confirmed_by_a_packet_from_the_relay_or_taken_back() {
    block_on(async {
        let new_image = BootRecord::Unconfirmed { boots: 1 };
        let mut module = Module::boot(new_world(), new_image, |_| {}).await;
        module.run(1_000).await;
        let completed = AlertEvent::OtaCompleted {
            firmware_version: updates::RUNNING_VERSION,
        };
        assert_eq!(module.alerts(), [completed]);

        let mut module = Module::boot(new_world(), new_image, |_| {}).await;
        module.relay.answers = Answers::Nothing;
        let restart = module.run_to_end(5 * MINUTE_MS).await;
        assert_eq!(restart, Next::Restart("rollback"));
        let rolled_back = AlertEvent::Fault(FaultCode::OtaRolledBack);
        assert_eq!(*module.world.alerts.borrow(), [rolled_back]);
    });
}

#[test]
fn the_state_of_the_car_is_sent_when_it_changes() {
    block_on(async {
        let mut module = Module::new().await;
        // The relay ignores a number that an earlier boot may have used.
        let boot_id = u32::from(module.controller.saves.state().alert_epoch);
        let is_status = |p: &Packet| match p {
            Packet::TelemetryPush(batch) => batch.batch_seq >> 16 == boot_id,
            _ => false,
        };
        module.run(MINUTE_MS).await;
        assert_eq!(module.count(is_status), 0);
        // The start, the run, and the end.
        module.start(60).await;
        module.run(MINUTE_MS + 5_000).await;
        assert!(!module.is_running());
        assert_eq!(module.count(is_status), 3);
    });
}

#[test]
fn a_run_that_began_out_of_reach_is_told_in_the_next_session() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(1_000).await;
        module.network.out_of_reach.set(true);
        module
            .run_until(|module| !module.controller.link.is_up())
            .await;
        module.counter += 1;
        let start = Command::Start { run_s: 900 };
        let outcome = module.controller.run_command(module.counter, start).await;
        assert_eq!(outcome, CommandOutcome::Confirmed);
        module.run_until(Module::is_running).await;
        module.run(1_000).await;

        let is_status = |p: &Packet| matches!(p, Packet::TelemetryPush(_));
        assert_eq!(module.count(is_status), 0);
        module.network.out_of_reach.set(false);
        module
            .run_until(|module| module.controller.link.is_up())
            .await;
        module.run(1_000).await;
        assert!(module.is_running());
        assert_eq!(module.count(is_status), 1);
    });
}

/// Whatever comes over the link, only a fresh command that the owner signed switches something
/// on.
#[test]
fn an_idle_car_stays_idle_through_a_day_of_random_packets() {
    let mut random = random(1);
    block_on(async {
        let mut module = Module::new().await;
        let old = module.sign(Command::Lock).await;
        for _ in 0..24 * 60 {
            module.rest(MINUTE_MS).await;
            if !module.controller.link.is_up() {
                continue;
            }
            let number = random(u32::MAX);
            let packet = match random(11) {
                0 => Packet::ChallengeReq { req_id: number },
                1 => Packet::CommandExec {
                    req_id: number,
                    cmd: old,
                },
                2 => {
                    let mut cmd = old;
                    cmd.payload.monotonic_counter += u64::from(number);
                    cmd.signature[random(64) as usize] ^= 1;
                    Packet::CommandExec {
                        req_id: number,
                        cmd,
                    }
                }
                3 => Packet::OtaChunkResp(chunk(OtaChunkReq {
                    version: manifest().firmware_version,
                    offset: 0,
                    len: 512,
                })),
                4 => Packet::AlertAck { alert_seq: number },
                5 => Packet::LogAck(LogAck {
                    stream: LogStream::Records,
                    acked_through_seq: random(1_000),
                    gap_hint: random(2) == 0,
                }),
                6 => Packet::TripAck { trip_id: random(3) },
                7 => Packet::IdleAck { session_id: 1 },
                8 => Packet::TimeSync { unix_s: number },
                9 => Packet::DistanceSupported,
                _ => {
                    let garbage = (0..random(200)).map(|_| random(256) as u8).collect();
                    let to_car = &mut module.network.relay.borrow_mut().to_car;
                    to_car.push_back(garbage);
                    continue;
                }
            };
            module.send(&packet);
        }
        assert!(module.world.presses.borrow().is_empty());
        assert_eq!(module.world.self_tests.get(), 0);
        assert!(module.slots.image.borrow().is_empty());
        // And it still answers its owner.
        assert_eq!(
            module.command(Command::Lock).await,
            CommandOutcome::Confirmed
        );
    });
}
