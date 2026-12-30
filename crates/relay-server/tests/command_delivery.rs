//! A signed command reaches the car, and its result the app, although datagrams get lost.

mod common;

use std::time::Duration;

use common::{start, CAR};
use ed25519_dalek::SigningKey;
use relay_server::{RelayCommandResult, RelayConfig};
use rstart_proto::{
    AuthenticatedCommand, Command, CommandOutcome, Packet, SignedCommandPayload, TelemetrySnapshot,
};
use tokio::time::Instant;

const WAIT: Duration = Duration::from_secs(1);

/// The settings of a relay that waits `ttl` for a command's result.
fn config(ttl: Duration) -> RelayConfig {
    RelayConfig::new([11; 32]).with_command_ttl(ttl)
}

fn signed(challenge_nonce: [u8; 16], command: Command) -> AuthenticatedCommand {
    SignedCommandPayload {
        device_id: CAR,
        challenge_nonce,
        monotonic_counter: 1,
        command,
    }
    .sign(&SigningKey::from_bytes(&[7; 32]))
}

/// A second one at once would make the answer to the first worthless.
#[tokio::test]
async fn a_challenge_is_repeated_once_although_the_car_said_something_before() {
    let (relay, mut car) = start(RelayConfig::new([11; 32])).await;
    tokio::time::pause();
    let handle = relay.clone();
    tokio::spawn(async move { handle.request_challenge(CAR).await });
    let asked = car.next(WAIT).await;
    assert!(
        matches!(asked, Some(Packet::ChallengeReq { .. })),
        "{asked:?}"
    );
    let (vbat_mv, state) = (12_600, 0);
    car.send(&Packet::Keepalive { vbat_mv, state }).await;
    let answer = car.next(WAIT).await;
    assert!(
        matches!(answer, Some(Packet::TimeSync { .. })),
        "{answer:?}"
    );

    let repeated = car.next(6 * WAIT).await;
    assert!(
        matches!(repeated, Some(Packet::ChallengeReq { .. })),
        "{repeated:?}"
    );
    assert_eq!(car.next(WAIT).await, None);
    relay.shutdown().await;
}

/// The first repeat comes soon, because a datagram may be lost. The later ones leave a slow answer
/// its time.
#[tokio::test]
async fn an_unanswered_challenge_is_repeated_after_5_seconds_and_then_every_15() {
    let (relay, mut car) = start(RelayConfig::new([11; 32])).await;
    tokio::time::pause();
    let begun = Instant::now();
    let handle = relay.clone();
    tokio::spawn(async move { handle.request_challenge(CAR).await });
    let mut sent = Vec::new();
    while sent.len() < 4 {
        let packet = car.next(16 * WAIT).await;
        assert!(
            matches!(packet, Some(Packet::ChallengeReq { .. })),
            "{packet:?}"
        );
        sent.push(begun.elapsed());
    }
    for (at, due) in sent.iter().zip([0, 5, 20, 35].map(Duration::from_secs)) {
        let allowed = due..due + Duration::from_millis(100);
        assert!(allowed.contains(at), "{sent:?}");
    }
    relay.shutdown().await;
}

/// The answer to the first request comes after the second went out. A third one would make the
/// answer to the second worthless too.
#[tokio::test]
async fn a_late_answer_does_not_cut_the_wait_for_the_next_one_short() {
    let (relay, mut car) = start(RelayConfig::new([11; 32])).await;
    tokio::time::pause();
    let handle = relay.clone();
    let waiting = tokio::spawn(async move { handle.request_challenge(CAR).await });
    let mut asked = Vec::new();
    while asked.len() < 2 {
        let packet = car.next(6 * WAIT).await;
        let Some(Packet::ChallengeReq { req_id }) = packet else {
            panic!("{packet:?}");
        };
        asked.push(req_id);
    }
    let nonce = [1; 16];
    let req_id = asked[0];
    car.send(&Packet::ChallengeResp { req_id, nonce }).await;
    assert_eq!(car.next(5 * WAIT).await, None);

    let nonce = [2; 16];
    let req_id = asked[1];
    car.send(&Packet::ChallengeResp { req_id, nonce }).await;
    assert_eq!(car.next(WAIT).await, None);
    assert_eq!(waiting.await.unwrap(), Some((req_id, nonce)));
    relay.shutdown().await;
}

#[tokio::test]
async fn a_command_is_sent_again_until_the_car_answers() {
    let (relay, mut car) = start(config(Duration::from_millis(400))).await;
    let handle = relay.clone();
    let command = tokio::spawn(async move {
        let sign = |nonce| signed(nonce, Command::PanicPress);
        handle.execute_command(CAR, sign).await
    });
    let Some(Packet::ChallengeReq { req_id }) = car.recv(WAIT).await else {
        panic!("expected ChallengeReq");
    };
    let nonce = [5; 16];
    car.send(&Packet::ChallengeResp { req_id, nonce }).await;

    // The first command, or the car's answer to it, is lost.
    let first = car.recv(WAIT).await;
    assert!(
        matches!(first, Some(Packet::CommandExec { .. })),
        "{first:?}"
    );
    assert_eq!(car.recv(WAIT).await, first, "the same command again");
    let (outcome, snapshot) = (CommandOutcome::Confirmed, TelemetrySnapshot::default());
    car.send(&Packet::CommandResult {
        req_id,
        outcome,
        snapshot,
    })
    .await;
    assert_eq!(
        command.await.unwrap(),
        RelayCommandResult::Completed { outcome, snapshot }
    );
    assert_eq!(car.recv(WAIT).await, None, "no more repeats");
    relay.shutdown().await;
}

/// The car remembers only the answer to its last command. It would refuse a repeat of the one
/// before, although it ran it.
#[tokio::test]
async fn a_command_is_not_sent_again_after_a_newer_one() {
    let (relay, mut car) = start(config(Duration::from_secs(1))).await;
    let send = |req_id, command| {
        let (handle, cmd) = (relay.clone(), signed([5; 16], command));
        let pending =
            tokio::spawn(async move { handle.execute_signed_command(CAR, req_id, cmd).await });
        (pending, Some(Packet::CommandExec { req_id, cmd }))
    };
    let (outcome, snapshot) = (CommandOutcome::Confirmed, TelemetrySnapshot::default());
    let result = |req_id| Packet::CommandResult {
        req_id,
        outcome,
        snapshot,
    };

    let (older, exec) = send(1, Command::PanicPress);
    assert_eq!(car.recv(WAIT).await, exec);
    let (newer, exec) = send(2, Command::Lock);
    assert_eq!(car.recv(WAIT).await, exec);
    car.send(&result(2)).await;
    let done = RelayCommandResult::Completed { outcome, snapshot };
    assert_eq!(newer.await.unwrap(), done);

    assert_eq!(car.recv(Duration::from_millis(600)).await, None);
    // Its own result still counts when it comes.
    car.send(&result(1)).await;
    assert_eq!(older.await.unwrap(), done);
    relay.shutdown().await;
}

#[tokio::test]
async fn a_command_for_a_car_that_is_not_connected_ends_at_once() {
    let (relay, _) = start(RelayConfig::new([11; 32])).await;
    let offline = [9; 8];
    relay.register_device(offline, [9; 32]).await;
    tokio::time::pause();
    let begun = Instant::now();
    let cmd = signed([5; 16], Command::Lock);
    let result = relay.execute_signed_command(offline, 1, cmd).await;
    assert_eq!(result, RelayCommandResult::TimeoutUnknown);
    assert_eq!(begun.elapsed(), Duration::ZERO);
    relay.shutdown().await;
}

#[tokio::test]
async fn a_command_goes_out_four_times_in_the_fifteen_seconds_it_has() {
    let (relay, mut car) = start(RelayConfig::new([11; 32])).await;
    tokio::time::pause();
    let begun = Instant::now();
    let (handle, cmd) = (relay.clone(), signed([5; 16], Command::Lock));
    let command = tokio::spawn(async move {
        let result = handle.execute_signed_command(CAR, 1, cmd).await;
        (result, begun.elapsed())
    });
    let mut sent = Vec::new();
    while let Some(packet) = car.next(Duration::from_secs(5)).await {
        assert_eq!(packet, Packet::CommandExec { req_id: 1, cmd });
        sent.push(begun.elapsed());
    }
    let (result, ended) = command.await.unwrap();
    assert_eq!(result, RelayCommandResult::TimeoutUnknown);

    let due = [0, 3_750, 7_500, 11_250, 15_000].map(Duration::from_millis);
    let times = [&sent[..], &[ended]].concat();
    assert_eq!(times.len(), due.len(), "{times:?}");
    for (at, due) in times.iter().zip(due) {
        let allowed = due..due + Duration::from_millis(100);
        assert!(allowed.contains(at), "{times:?}");
    }
    relay.shutdown().await;
}
