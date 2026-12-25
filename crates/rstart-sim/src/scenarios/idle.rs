//! Remote idle measurement uses the same supervisor transitions and CAN samples as hardware.

use super::*;
use rstart_core::IdleQueue;
use rstart_proto::{IdleOutcome, IdleRecord};

use crate::sim_board::SEC_STORE;

/// The finished runs in flash, oldest first.
async fn saved_runs(v: &SimVehicle) -> Vec<IdleRecord> {
    let mut queue = IdleQueue::load(&mut v.flash(), SEC_STORE).await;
    std::iter::from_fn(|| {
        let oldest = queue.due(0)?;
        queue.ack(oldest.session_id);
        Some(oldest)
    })
    .collect()
}

/// The remote runs that the module has told the relay of, and when: either every sample of one in
/// progress, or the `finished` ones.
fn sent_runs(v: &SimVehicle, finished: bool) -> Vec<(u64, IdleRecord)> {
    let sent = v.net.sent.borrow();
    let runs = sent.iter().filter_map(|(at_ms, packet)| match packet {
        Packet::IdlePush(run) => Some((*at_ms, *run)),
        _ => None,
    });
    runs.filter(|(_, run)| (run.outcome != IdleOutcome::Running) == finished)
        .collect()
}

#[tokio::test]
async fn takeover_freezes_at_release_and_retries_lost_ack() {
    let (relay, _, mut v, sk, _) = setup_harness(AMPLE_TTL).await;
    let wrong = SigningKey::from_bytes(&[0xBD; 32]);
    assert_eq!(
        send_outcome(
            &relay,
            &mut v,
            &wrong,
            &mut 0,
            Command::Start { run_s: 900 }
        )
        .await
        .unwrap(),
        CommandOutcome::Refused(RefusalReason::InvalidSignature)
    );
    assert!(v.controller.car.state.idle_tracker.active().is_none());
    let mut counter = 40;
    start_and_run(&relay, &mut v, &sk, &mut counter, 900)
        .await
        .unwrap();
    v.tick(30_000).await;
    let live = v.controller.car.state.idle_tracker.active().unwrap();
    assert_eq!(live.session_id, 41);
    assert_eq!(live.outcome, IdleOutcome::Running);
    assert!(live.start_unix >= WALL_UNIX);
    assert!(live.coverage_pct >= 70 && live.fuel_used_ml.unwrap() > 0);
    assert!(!sent_runs(&v, false).is_empty());
    v.net.blackout.set(true);
    v.plant_mut().key_run = true;
    v.plant_mut().brake_pressed = true;
    v.tick(50).await;
    assert!(is_handing_off(&v));
    v.tick(6_000).await;
    assert!(v.sup().state().is_driving_key());
    assert!(v.controller.car.state.idle_tracker.active().is_none());
    let runs = saved_runs(&v).await;
    assert_eq!(runs.len(), 1);
    let record = runs[0];
    assert_eq!(record.outcome, IdleOutcome::Takeover);
    assert_eq!(record.session_id, live.session_id);
    assert!(record.duration_ms.abs_diff(live.duration_ms) <= 50);
    assert!(sent_runs(&v, true).is_empty());

    v.net.blackout.set(false);
    wait_for(&mut v, 120_000, "the finished run", |v| {
        !sent_runs(v, true).is_empty()
    })
    .await
    .unwrap();
    // The relay's first acknowledgement is lost.
    v.net.blackout.set(true);
    v.take_answers().await;
    v.net.blackout.set(false);
    assert_eq!(saved_runs(&v).await, [record]);
    v.tick(35_000).await;
    let pushes = sent_runs(&v, true);
    assert_eq!(pushes.len(), 2);
    assert!(pushes.iter().all(|(_, run)| *run == record));
    assert!((30_000..30_100).contains(&(pushes[1].0 - pushes[0].0)));
    assert!(
        saved_runs(&v).await.is_empty(),
        "the duplicate is acknowledged"
    );
    relay.shutdown().await;
}

#[tokio::test]
async fn timeout_and_stall_finalize_once() {
    for reason in [
        IdleOutcome::Expired,
        IdleOutcome::Stalled,
        IdleOutcome::Aborted,
    ] {
        let (relay, _, mut v, sk, _) = setup_harness(AMPLE_TTL).await;
        start_and_run(&relay, &mut v, &sk, &mut 0, 60)
            .await
            .unwrap();
        v.net.blackout.set(true);
        v.tick(5_000).await;
        v.plant_mut().force_stall = reason == IdleOutcome::Stalled;
        v.plant_mut().brake_pressed = reason == IdleOutcome::Aborted;
        v.tick(65_000).await;
        let runs = saved_runs(&v).await;
        assert_eq!(runs.len(), 1);
        let r = runs[0];
        assert_eq!(r.outcome, reason);
        assert!(r.start_unix > WALL_UNIX);
        if reason == IdleOutcome::Expired {
            assert!(r.duration_ms.abs_diff(60_000) < 3000);
        }
        relay.shutdown().await;
    }
}

#[tokio::test]
async fn key_or_failed_start_creates_no_idle_session() {
    for key in [true, false] {
        let (relay, _, mut v, sk, _) = setup_harness(AMPLE_TTL).await;
        if key {
            key_drive(&mut v).await.unwrap();
        } else {
            v.plant_mut().fail_crank_attempts = 5;
            assert_eq!(
                send_outcome(&relay, &mut v, &sk, &mut 0, Command::Start { run_s: 900 })
                    .await
                    .unwrap(),
                CommandOutcome::Confirmed
            );
        }
        v.net.blackout.set(true);
        v.tick(40_000).await;
        if key {
            key_off_and_park(&mut v).await.unwrap();
        } else {
            assert_eq!(v.plant().crank_attempts_seen, 1);
        }
        assert!(saved_runs(&v).await.is_empty());
        assert!(v.controller.car.state.idle_tracker.active().is_none());
        assert!(sent_runs(&v, false).is_empty());
        relay.shutdown().await;
    }
}

#[tokio::test]
async fn extension_keeps_signed_start_id_until_manual_stop() {
    let (relay, _, mut v, sk, _) = setup_harness(AMPLE_TTL).await;
    let mut counter = 0;
    start_and_run(&relay, &mut v, &sk, &mut counter, 60)
        .await
        .unwrap();
    for command in [Command::ExtendRun { add_s: 300 }, Command::Stop] {
        assert_eq!(
            send_outcome(&relay, &mut v, &sk, &mut counter, command)
                .await
                .unwrap(),
            CommandOutcome::Confirmed
        );
        if matches!(command, Command::ExtendRun { .. }) {
            v.tick(65_000).await;
            assert_eq!(
                v.controller
                    .car
                    .state
                    .idle_tracker
                    .active()
                    .unwrap()
                    .session_id,
                1
            );
        }
    }
    v.net.blackout.set(true);
    v.tick(5_000).await;
    let runs = saved_runs(&v).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].session_id, 1);
    assert_eq!(runs[0].outcome, IdleOutcome::Stopped);
    relay.shutdown().await;
}
