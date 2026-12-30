//! A parked module that rests, against the real relay.

use super::*;

/// How long the car's body bus stays awake after a lock or door event, at least (ms).
const BODY_BUS_AWAKE_MS: u64 = 7_100;
const SEEN_WITHIN_MS: u64 = 7_000;

async fn resting_car() -> (RelayHandle, SimVehicle, SigningKey) {
    let (relay, _, mut veh, ios_sk, _) = setup_resting_harness(AMPLE_TTL, true).await;
    veh.tick(5 * 60_000).await;
    (relay, veh, ios_sk)
}

/// Goes on until a rest has begun, `into_ms` ago.
async fn go_into_rest(veh: &mut SimVehicle, into_ms: u64) {
    wait_for(veh, 60_000, "a listen", |veh| !veh.is_resting())
        .await
        .unwrap();
    wait_for(veh, 60_000, "a rest", SimVehicle::is_resting)
        .await
        .unwrap();
    veh.tick(into_ms).await;
}

#[tokio::test]
async fn a_lock_a_door_and_the_key_during_a_rest_are_seen_in_time() {
    let (relay, mut veh, _) = resting_car().await;
    for into_ms in (0..5_000).step_by(700) {
        for door in [false, true] {
            go_into_rest(&mut veh, into_ms).await;
            let locked = match veh.can().lock_state {
                LockState::Locked => LockState::Unlocked,
                _ => LockState::Locked,
            };
            let doors = u8::from(veh.plant().doors_ajar_mask == 0);
            if door {
                veh.plant_mut().doors_ajar_mask = doors;
            } else {
                veh.plant_mut().lock_state = locked;
            }
            veh.plant_mut().wake_bus_for(BODY_BUS_AWAKE_MS);
            wait_for(&mut veh, SEEN_WITHIN_MS, "the event", |veh| {
                let snapshot = veh.snapshot();
                match door {
                    true => snapshot.doors_ajar_mask == doors,
                    false => snapshot.lock_state == locked,
                }
            })
            .await
            .unwrap();
            veh.tick(60_000).await;
        }
    }

    go_into_rest(&mut veh, 0).await;
    key_on_engine_running(&mut veh);
    wait_for(&mut veh, SEEN_WITHIN_MS, "the engine", |v| v.can().rpm > 0)
        .await
        .unwrap();
    wait_for(&mut veh, 5_000, "DrivingKey", |v| {
        v.sup().state().is_driving_key()
    })
    .await
    .unwrap();
    assert!(!veh.is_resting());
    relay.shutdown().await;
}

/// While the carrier still lets the relay's packets through, and with none lost.
#[tokio::test]
async fn a_command_is_answered_within_15_seconds_however_long_the_park() {
    let (relay, mut veh, ios_sk) = resting_car().await;
    let mut counter = 0;
    let parked_ms = veh.now_ms();
    for after_h in [1, 23, 25, 160] {
        // The last minutes for real, and the time before in one piece.
        let until_ms = parked_ms + after_h * HOUR_MS - 10 * 60_000;
        veh.skip_ms(until_ms - veh.now_ms());
        veh.tick(10 * 60_000).await;
        let start = Command::Start { run_s: 600 };
        for command in [Command::Lock, Command::Unlock, Command::PanicPress, start] {
            wait_for(&mut veh, 200_000, "an open way to the car", |veh| {
                veh.net.is_pinhole_open() && veh.is_resting()
            })
            .await
            .unwrap();
            let began_ms = veh.now_ms();
            let outcome = send_outcome(&relay, &mut veh, &ios_sk, &mut counter, command).await;
            assert_eq!(outcome, Ok(CommandOutcome::Confirmed), "{command:?}");
            let took_ms = veh.now_ms() - began_ms;
            assert!(took_ms <= 15_000, "{command:?} took {took_ms} ms");
        }
        wait_for(&mut veh, 40_000, "the run", is_remote_running)
            .await
            .unwrap();
        stop_and_settle(&relay, &mut veh, &ios_sk, &mut counter)
            .await
            .unwrap();
        veh.tick(120_000).await;
    }
    assert_eq!(veh.plant().start_rises_ms.len(), 4);
    relay.shutdown().await;
}
