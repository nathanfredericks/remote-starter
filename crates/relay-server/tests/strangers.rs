//! Anyone can send to the relay's UDP port. Only the car gets answers and counts as the car.

mod common;

use std::io::ErrorKind;
use std::time::Duration;

use common::{handshake, start, telemetry, Car, CAR, CAR_EPHEMERAL, CAR_KEY};
use relay_server::RelayConfig;
use rstart_proto::{Packet, TelemetrySnapshot, UDP_FRAME_HANDSHAKE_INIT};

const SECOND: Duration = Duration::from_secs(1);

/// The next packet to the car asks for a challenge.
async fn assert_asked(car: &mut Car, within: Duration) {
    let packet = car.next(within).await;
    assert!(
        matches!(packet, Some(Packet::ChallengeReq { .. })),
        "{packet:?}"
    );
}

#[tokio::test]
async fn a_strangers_datagrams_get_no_answer_and_do_not_count_as_the_car() {
    let cfg = RelayConfig::new([0x11; 32]);
    let relay_key = cfg.server_static_pub();
    let (relay, mut car) = start(cfg).await;
    tokio::time::pause();
    let [taken, unsent] = [1, 2].map(|n| car.sealed(&telemetry(n, TelemetrySnapshot::default())));
    car.send_datagram(&taken).await;
    let answer = Packet::BatchAck { batch_seq: 1 };
    assert_eq!(car.next(SECOND).await, Some(answer));

    // Once it has asked for a challenge twice, the relay asks again as soon as it hears the car.
    let handle = relay.clone();
    tokio::spawn(async move { handle.request_challenge(CAR).await });
    for _ in 0..2 {
        assert_asked(&mut car, 16 * SECOND).await;
    }
    let before = relay.shadow_state(CAR).await.unwrap();

    let (captured, _) = handshake(relay_key, CAR_KEY, CAR_EPHEMERAL);
    // Its own ephemeral key: with the car's, it would be dropped as a copy whoever sent it.
    let (unregistered, _) = handshake(relay_key, [0x66; 32], [0x67; 32]);
    let mut forged_handshake = unregistered.clone();
    forged_handshake[1..].fill(0x5a);
    let mut altered = unsent.clone();
    *altered.last_mut().unwrap() ^= 1;
    let mut of_another_car = unsent.clone();
    of_another_car[1] ^= 1;
    let stranger = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    stranger.connect(relay.local_addr()).unwrap();
    stranger.set_nonblocking(true).unwrap();
    for datagram in [
        &captured[..],
        &unregistered,
        &forged_handshake,
        &[UDP_FRAME_HANDSHAKE_INIT],
        &taken,
        &altered,
        &of_another_car,
        &unsent[..9],
        &unsent[..3],
        &[0x7f; 40],
        &[],
    ] {
        stranger.send(datagram).unwrap();
    }

    assert_eq!(car.next(SECOND).await, None);
    let nothing = stranger.recv(&mut [0; 2048]).unwrap_err();
    assert_eq!(nothing.kind(), ErrorKind::WouldBlock);
    let after = relay.shadow_state(CAR).await.unwrap();
    assert_eq!(after.last_seen, before.last_seen);
    assert_eq!(after.telemetry_batches_received, 1);
    assert_asked(&mut car, 16 * SECOND).await;

    car.send_datagram(&unsent).await;
    let answer = Packet::BatchAck { batch_seq: 2 };
    assert_eq!(car.next(SECOND).await, Some(answer));
    assert_asked(&mut car, SECOND).await;
    relay.shutdown().await;
}
