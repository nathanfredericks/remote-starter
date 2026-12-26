//! What several test programs share. Each uses only a part of it.
#![allow(dead_code)]

pub mod program;

use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use relay_server::{spawn_relay, RelayConfig, RelayHandle};
use rstart_proto::wire::{
    decode_udp_transport, encode_udp_handshake_init, encode_udp_transport, UDP_FRAME_HANDSHAKE_RESP,
};
use rstart_proto::{
    initiator_finish, initiator_start, x25519_public_from_secret, AlertEvent, HandshakeResp,
    InitiatorState, NoiseSession, Packet, TelemetryBatch, TelemetrySnapshot,
};
use tokio::net::UdpSocket;
use tokio::time::timeout;

/// The car that [`start`] connects.
pub const CAR: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
pub const CAR_KEY: [u8; 32] = [0x22; 32];
/// How many handshakes [`Car::connect`] has sent. Each has its own ephemeral key.
static CONNECTS: AtomicU8 = AtomicU8::new(0);

/// Starts a relay and connects its one car, [`CAR`].
pub async fn start(cfg: RelayConfig) -> (RelayHandle, Car) {
    let relay_key = cfg.server_static_pub();
    let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
        .await
        .unwrap();
    relay
        .register_device(CAR, x25519_public_from_secret(&CAR_KEY))
        .await;
    let car = Car::connect(relay.local_addr(), relay_key, CAR, CAR_KEY).await;
    (relay, car)
}

/// An empty data directory of its own for each test.
pub fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("relay-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An alert that the car raised `age_s` seconds ago.
pub fn alert(alert_seq: u32, age_s: u32, alert: AlertEvent, snapshot: TelemetrySnapshot) -> Packet {
    Packet::AlertPush {
        alert_seq,
        boot_id: 0,
        age_s,
        alert,
        snapshot,
    }
}

/// A snapshot that the car takes and sends at once.
pub fn telemetry(batch_seq: u32, snapshot: TelemetrySnapshot) -> Packet {
    let mut batch = TelemetryBatch::new(batch_seq);
    batch.push(snapshot);
    Packet::TelemetryPush(batch)
}

/// Moves a paused clock on, second by second, so that the relay does everything when it is due.
pub async fn pass(time: Duration) {
    for _ in 0..time.as_secs() {
        tick(Duration::from_secs(1)).await;
    }
}

async fn tick(step: Duration) {
    tokio::time::advance(step).await;
    tokio::task::yield_now().await;
}

/// Returns when every datagram sent so far has arrived. The loopback interface delivers in order,
/// so they are all there once a last one, to itself, is. A busy Mac can drop that one, so it is
/// sent again until it arrives.
pub fn settle() {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(socket.local_addr().unwrap()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let arrived = (0..50).any(|_| {
        socket.send(&[0]).unwrap();
        socket.recv(&mut [0]).is_ok()
    });
    assert!(arrived, "the loopback interface delivers nothing");
}

/// The first datagram of a car with the private `key`, and what the car needs for the relay's
/// reply. The relay takes a second one with the same `ephemeral` key for a copy, even after a restart.
pub fn handshake(
    relay_key: [u8; 32],
    key: [u8; 32],
    ephemeral: [u8; 32],
) -> (Vec<u8>, InitiatorState) {
    let (init, state) = initiator_start(key, ephemeral, relay_key).unwrap();
    let mut wire = [0; 256];
    let len = encode_udp_handshake_init(&init, &mut wire).unwrap();
    (wire[..len].to_vec(), state)
}

/// A car with a session, on a real UDP socket.
pub struct Car {
    /// The first datagram it sent.
    pub handshake: Vec<u8>,
    socket: UdpSocket,
    id: [u8; 8],
    noise: NoiseSession,
}

impl Car {
    /// Opens a session as the registered car `id` with the private `key`. `relay_key` is the
    /// relay's public one.
    pub async fn connect(
        relay_addr: SocketAddr,
        relay_key: [u8; 32],
        id: [u8; 8],
        key: [u8; 32],
    ) -> Self {
        let limit = Duration::from_secs(10);
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(relay_addr).await.unwrap();
        let ephemeral = [0x44 + CONNECTS.fetch_add(1, Ordering::Relaxed); 32];
        let (init, state) = handshake(relay_key, key, ephemeral);
        socket.send(&init).await.unwrap();
        let mut wire = [0; 2048];
        let len = timeout(limit, socket.recv(&mut wire))
            .await
            .expect("no answer to the handshake")
            .unwrap();
        assert_eq!(wire[0], UDP_FRAME_HANDSHAKE_RESP);
        let resp = HandshakeResp::decode(&wire[1..len]).unwrap();
        let noise = initiator_finish(state, &resp, 0).unwrap();
        let mut car = Self {
            handshake: init,
            socket,
            id,
            noise,
        };
        let greeting = car.recv(limit).await;
        assert!(
            matches!(greeting, Some(Packet::TimeSync { .. })),
            "{greeting:?}"
        );
        car
    }

    pub async fn send(&mut self, packet: &Packet) {
        let datagram = self.sealed(packet);
        self.send_datagram(&datagram).await;
    }

    pub async fn send_datagram(&self, datagram: &[u8]) {
        self.socket.send(datagram).await.unwrap();
    }

    /// The datagram that brings `packet` to the relay.
    pub fn sealed(&mut self, packet: &Packet) -> Vec<u8> {
        let (mut plain, mut wire) = ([0; 1024], [0; 2048]);
        let len =
            encode_udp_transport(&self.id, &mut self.noise, packet, &mut plain, &mut wire).unwrap();
        wire[..len].to_vec()
    }

    /// The next packet from the relay, or `None` when none comes within `wait`.
    pub async fn recv(&mut self, wait: Duration) -> Option<Packet> {
        let mut wire = [0; 2048];
        let len = timeout(wait, self.socket.recv(&mut wire))
            .await
            .ok()?
            .unwrap();
        Some(self.read(&wire[..len]))
    }

    /// As [`Self::recv`], for a test that has paused the clock: moves it on until a packet comes.
    pub async fn next(&mut self, within: Duration) -> Option<Packet> {
        let step = Duration::from_millis(10);
        let mut wire = [0; 2048];
        for _ in 0..within.as_millis().div_ceil(step.as_millis()) {
            settle();
            if let Ok(len) = self.socket.try_recv(&mut wire) {
                return Some(self.read(&wire[..len]));
            }
            tick(step).await;
        }
        None
    }

    fn read(&mut self, wire: &[u8]) -> Packet {
        decode_udp_transport(&self.id, &mut self.noise, wire, &mut [0; 1024]).unwrap()
    }

    /// Another handle to the car's socket, to look for a datagram without taking it.
    pub fn socket(&self) -> std::net::UdpSocket {
        self.socket.as_fd().try_clone_to_owned().unwrap().into()
    }
}
