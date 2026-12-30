//! The relay as it runs: the loop that listens to the cars, the state behind its lock, and what is
//! sent once that is unlocked.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rstart_proto::{HandshakeInit, Packet, UDP_FRAME_HANDSHAKE_INIT, UDP_FRAME_TRANSPORT};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{broadcast, mpsc, RwLock};
use tokio::time::Instant;

use crate::cars::DeviceShadow;
use crate::clock::Now;
use crate::config::RelayConfig;
use crate::effect::{Answer, Effect, RelayEvent};
use crate::link::{Datagram, Handshake, MAX_UDP_DATAGRAM};
use crate::push_tokens::PushTokens;
use crate::state::RelayState;
use crate::store::Store;
use crate::tasks;
use crate::zones::ZoneMap;

/// Handle to a running UDP relay server for HTTP/WS adapters and integration tests.
#[derive(Clone)]
pub struct RelayHandle {
    local_addr: SocketAddr,
    socket: Arc<UdpSocket>,
    /// The public key of the relay, which every handshake needs.
    static_pub: [u8; 32],
    pub(crate) config: Arc<RelayConfig>,
    pub(crate) state: Arc<RwLock<RelayState>>,
    shutdown_tx: mpsc::Sender<()>,
    pub(crate) event_tx: broadcast::Sender<RelayEvent>,
    pub(crate) http: reqwest::Client,
}

impl RelayHandle {
    /// Returns the bound UDP socket address of the relay.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub(crate) fn now(&self) -> Now {
        self.config.clock.now()
    }

    /// Returns the configured vehicle online liveness window.
    pub(crate) fn online_window(&self) -> Duration {
        self.config.online_window
    }

    /// Subscribes to the events of all cars, and to those about prices and for the operator.
    pub fn subscribe_events(&self) -> broadcast::Receiver<RelayEvent> {
        self.event_tx.subscribe()
    }

    /// Returns the shared APNs token set.
    pub fn push_tokens(&self) -> PushTokens {
        self.config.push_tokens.clone().unwrap_or_default()
    }

    /// Registers an authorized vehicle by `device_id` and its Noise X25519 static public key.
    pub async fn register_device(&self, device_id: [u8; 8], device_static_pub: [u8; 32]) {
        let mut st = self.state.write().await;
        st.settings
            .register(device_id, self.config.default_oil_interval_km);
        st.cars
            .register(device_id, device_static_pub, self.config.max_dedup_window);
    }

    /// Registers an OTA firmware binary image to be served on `OtaChunkReq`. Only the
    /// newest few are kept.
    pub async fn register_ota_image(&self, version: u32, image: Vec<u8>) {
        self.state.write().await.images.add(version, image);
    }

    /// Returns the latest shadow state for `device_id`.
    pub async fn shadow_state(&self, device_id: [u8; 8]) -> Option<DeviceShadow> {
        let st = self.state.read().await;
        st.cars.get(&device_id).map(|c| c.live.shadow.clone())
    }

    /// Handles `packet` as if `device_id` had just sent it.
    pub async fn receive(&self, device_id: [u8; 8], packet: Packet) {
        // The answer to an older challenge request is no reason to ask again: the car answers the
        // newer one next.
        let answers_challenge = matches!(packet, Packet::ChallengeResp { .. });
        let effects = self
            .state
            .write()
            .await
            .packet(device_id, packet, self.now());
        self.perform(device_id, effects).await;
        // Last, so that whoever it wakes finds the new state.
        if !answers_challenge {
            self.note_activity(device_id).await;
        }
    }

    /// Wakes any challenge held for `device_id` after a handshake or a frame from the car.
    pub(crate) async fn note_activity(&self, device_id: [u8; 8]) {
        let st = self.state.read().await;
        if let Some(car) = st.cars.get(&device_id) {
            car.activity.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    /// Gracefully shuts down the relay server background task.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(()).await;
    }

    /// Returns when the task that listens to the cars has ended: after [`Self::shutdown`], or
    /// because it panicked.
    pub async fn stopped(&self) {
        // The task owns the receiver.
        self.shutdown_tx.closed().await;
    }

    /// Does what has become due since the last time.
    async fn perform_due(&self) {
        let due = self.state.write().await.due(self.now());
        for (device_id, effect) in due {
            self.perform(device_id, vec![effect]).await;
        }
    }

    /// Does what is left to do, in order. The state must not be locked.
    pub(crate) async fn perform(&self, device_id: [u8; 8], effects: Vec<Effect>) {
        let notifier = &self.config.alert_notifier;
        for effect in effects {
            match effect {
                Effect::NotifyAlert(alert, snapshot) => {
                    notifier.on_alert(device_id, alert, snapshot);
                }
                Effect::Push(push) => {
                    notifier.on_push(device_id, push);
                }
                Effect::ClimatePush { push, day } => {
                    // A failed hand-off leaves the day open for the next park.
                    if notifier.on_push(device_id, push) {
                        let mut st = self.state.write().await;
                        st.parks.set_reminded(device_id, day);
                    }
                }
                Effect::LiveActivity { tokens, push } => {
                    notifier.on_live_activity(device_id, tokens, push);
                }
                Effect::Reload(surface) => notifier.on_reload(device_id, surface),
                Effect::WakeApp => notifier.on_park_refresh(device_id),
                Effect::RefreshWeather => {
                    if self.config.external_fetch {
                        let relay = self.clone();
                        tokio::spawn(async move { relay.refresh_weather().await });
                    }
                }
                Effect::Event(event) => {
                    let _ = self.event_tx.send(event);
                }
                Effect::Answer(answer) => {
                    // One that does not arrive is no loss: the car sends its packet again.
                    self.send_packet_to_device(device_id, answer.packet()).await;
                }
            }
        }
    }

    /// Returns whether it went out.
    pub(crate) async fn send_packet_to_device(&self, device_id: [u8; 8], packet: &Packet) -> bool {
        let datagrams = {
            let mut st = self.state.write().await;
            let car = st.cars.get_mut(&device_id);
            car.map(|car| car.link.seal(&device_id, packet))
                .unwrap_or_default()
        };
        self.send_datagrams(datagrams).await
    }

    /// Returns whether at least one of them went out.
    pub(crate) async fn send_datagrams(&self, datagrams: Vec<Datagram>) -> bool {
        let mut sent = false;
        for (to, wire) in datagrams {
            sent |= self.socket.send_to(&wire, to).await.is_ok();
        }
        sent
    }
}

/// Spawns the UDP relay server on `bind_addr` and returns a [`RelayHandle`].
pub async fn spawn_relay(
    bind_addr: SocketAddr,
    mut config: RelayConfig,
) -> Result<RelayHandle, std::io::Error> {
    let socket = Arc::new(UdpSocket::bind(bind_addr).await?);
    let local_addr = socket.local_addr()?;
    let store = match &config.data_dir {
        Some(dir) => Store::open(dir)?,
        None => Store::memory(),
    };
    let push_tokens = match &config.push_tokens {
        Some(tokens) => tokens.clone(),
        None => PushTokens::load(store.clone())?,
    };
    config.push_tokens = Some(push_tokens.clone());
    let zones = ZoneMap::load_or_embedded(config.zones_path.as_deref());
    let relay_state = RelayState::load(
        store,
        zones,
        push_tokens,
        config.clock.now(),
        config.tank_ml,
        config.gauge_full_ml,
        config.local_time,
    )?;
    let (shutdown_tx, mut shutdown_rx) = mpsc::channel::<()>(1);
    let (event_tx, _) = broadcast::channel::<RelayEvent>(256);

    let handle = RelayHandle {
        local_addr,
        socket: Arc::clone(&socket),
        static_pub: config.server_static_pub(),
        config: Arc::new(config),
        state: Arc::new(RwLock::new(relay_state)),
        shutdown_tx,
        event_tx,
        http: reqwest::Client::builder()
            .user_agent("remote-starter-relay/0.1")
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default(),
    };

    let handshakes = spawn_handshakes(handle.clone());
    let task_handle = handle.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; MAX_UDP_DATAGRAM];
        let mut second = tasks::ticks(Duration::from_secs(1));
        loop {
            tokio::select! {
                _ = shutdown_rx.recv() => {
                    break;
                }
                _ = second.tick() => task_handle.perform_due().await,
                recv = socket.recv_from(&mut buf) => {
                    let Ok((len, src_addr)) = recv else {
                        continue;
                    };
                    let data = &buf[..len];
                    match data.first() {
                        Some(&UDP_FRAME_HANDSHAKE_INIT) => {
                            // A full queue drops it, and the car tries again. Without the task
                            // no car could connect, so the relay must end.
                            let sent = handshakes.try_send((src_addr, data[1..].to_vec()));
                            if matches!(sent, Err(TrySendError::Closed(_))) {
                                break;
                            }
                        }
                        Some(&UDP_FRAME_TRANSPORT) => {
                            handle_frame(&task_handle, data, src_addr).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    Ok(handle)
}

/// Shortest time between two lines of a [`RefusalLog`].
const REFUSAL_LOG_GAP: Duration = Duration::from_secs(60);

/// Refused handshakes for the log. Anyone can send one, so only some get a line.
#[derive(Default)]
struct RefusalLog {
    last_line: Option<Instant>,
    left_out: u32,
}

impl RefusalLog {
    fn line(&mut self, now: Instant, from: SocketAddr, reason: &str) -> Option<String> {
        if self
            .last_line
            .is_some_and(|last| now - last < REFUSAL_LOG_GAP)
        {
            self.left_out += 1;
            return None;
        }
        self.last_line = Some(now);
        let left_out = std::mem::take(&mut self.left_out);
        Some(format!(
            "relay: handshake from {from} refused: {reason} ({left_out} others since the last line)"
        ))
    }
}

/// Handshakes that wait for their check. Few, so that a flood of forged ones is dropped cheaply and
/// the car's own waits only a moment.
const HANDSHAKE_QUEUE: usize = 64;

/// Checks handshakes one at a time, apart from the loop that listens to the cars. Anyone can send
/// one and the check is slow, so a flood takes at most one processor and holds up no frame of a car
/// that has a session. The task ends with the sender.
fn spawn_handshakes(handle: RelayHandle) -> mpsc::Sender<Datagram> {
    let (tx, mut rx) = mpsc::channel::<Datagram>(HANDSHAKE_QUEUE);
    tokio::spawn(async move {
        let mut refusals = RefusalLog::default();
        while let Some((from, init)) = rx.recv().await {
            if let Err(reason) = accept_handshake(&handle, &init, from).await {
                if let Some(line) = refusals.line(Instant::now(), from, reason) {
                    eprintln!("{line}");
                }
            }
        }
    });
    tx
}

/// Lets a car in. Returns why a handshake was refused. The cheapest checks come first.
async fn accept_handshake(
    handle: &RelayHandle,
    init: &[u8],
    src_addr: SocketAddr,
) -> Result<(), &'static str> {
    let init = HandshakeInit::decode(init).map_err(|_| "it has the wrong length")?;
    // A copy of one already answered gets nothing, and says nothing about the car.
    if handle
        .state
        .read()
        .await
        .used_handshakes
        .contains(&init.e_pub)
    {
        return Ok(());
    }
    let relay_priv = &handle.config.server_static_priv;
    let proven = Handshake::check(relay_priv, &handle.static_pub, &init)?;
    let car = handle.state.read().await.cars.with_key(&proven.is_pub());
    let device_id = car.ok_or("no car is registered with its public key")?;
    let handshake = Handshake::answer(&proven)?;
    let replies = {
        let mut st = handle.state.write().await;
        if !st.used_handshakes.insert(init.e_pub) {
            return Ok(());
        }
        let Some(car) = st.cars.get_mut(&device_id) else {
            return Ok(());
        };
        let time_sync = Answer::time_sync(handle.now());
        car.link
            .accept(&device_id, handshake, src_addr, time_sync.packet())
    };
    handle.send_datagrams(replies).await;
    handle.note_activity(device_id).await;
    Ok(())
}

async fn handle_frame(handle: &RelayHandle, data: &[u8], src_addr: SocketAddr) {
    let Some(&device_id) = data.get(1..).and_then(|rest| rest.first_chunk()) else {
        return;
    };
    let packet = {
        let mut st = handle.state.write().await;
        let car = st.cars.get_mut(&device_id);
        car.and_then(|car| car.open(data, src_addr, handle.now()))
    };
    if let Some(packet) = packet {
        handle.receive(device_id, packet).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordingAlertNotifier, RelayCommandResult};
    use rstart_proto::{
        decode_udp_transport, encode_udp_handshake_init, encode_udp_transport, initiator_finish,
        initiator_start, x25519_public_from_secret, AlertEvent, AuthenticatedCommand, Command,
        CommandOutcome, HandshakeInit, HandshakeResp, NoiseSession, OtaChunkReq, RefusalReason,
        SignedCommandPayload, TelemetryBatch, TelemetrySnapshot, UDP_FRAME_HANDSHAKE_RESP,
    };
    use tokio::time::timeout;

    const SERVER_PRIV: [u8; 32] = [0x11; 32];
    const DEVICE_PRIV: [u8; 32] = [0x22; 32];
    const DEVICE_ID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

    async fn start_relay(cfg: RelayConfig) -> (RelayHandle, [u8; 32]) {
        let server_pub = cfg.server_static_pub();
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay
            .register_device(DEVICE_ID, x25519_public_from_secret(&DEVICE_PRIV))
            .await;
        (relay, server_pub)
    }

    /// Test car talking to the relay over real UDP.
    struct TestCar {
        sock: UdpSocket,
        noise: NoiseSession,
        relay_addr: SocketAddr,
    }

    impl TestCar {
        /// Runs the Noise-IK handshake and returns the car with the `TimeSync` that follows it.
        async fn connect(relay: &RelayHandle, server_pub: [u8; 32]) -> (Self, Packet) {
            Self::connect_with(relay, server_pub, [0x33; 32]).await
        }

        /// [`Self::connect`] with this ephemeral key.
        async fn connect_with(
            relay: &RelayHandle,
            server_pub: [u8; 32],
            ephemeral: [u8; 32],
        ) -> (Self, Packet) {
            let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let (init, init_state) = initiator_start(DEVICE_PRIV, ephemeral, server_pub).unwrap();
            let mut init_buf = [0u8; 1 + HandshakeInit::WIRE_LEN];
            encode_udp_handshake_init(&init, &mut init_buf).unwrap();
            sock.send_to(&init_buf, relay.local_addr()).await.unwrap();
            let mut rx_buf = [0u8; 2048];
            let (n, _) = sock.recv_from(&mut rx_buf).await.unwrap();
            assert_eq!(rx_buf[0], UDP_FRAME_HANDSHAKE_RESP);
            let resp = HandshakeResp::decode(&rx_buf[1..n]).unwrap();
            let noise = initiator_finish(init_state, &resp, 0).unwrap();
            let mut car = Self {
                sock,
                noise,
                relay_addr: relay.local_addr(),
            };
            let sync = car
                .recv(Duration::from_secs(2))
                .await
                .expect("TimeSync after handshake");
            (car, sync)
        }

        async fn send(&mut self, pkt: &Packet) {
            let mut scratch = [0u8; 512];
            let mut tx = [0u8; 1024];
            let n = encode_udp_transport(&DEVICE_ID, &mut self.noise, pkt, &mut scratch, &mut tx)
                .unwrap();
            self.sock.send_to(&tx[..n], self.relay_addr).await.unwrap();
        }

        async fn recv(&mut self, wait: Duration) -> Option<Packet> {
            let mut rx_buf = [0u8; 2048];
            let (n, _) = timeout(wait, self.sock.recv_from(&mut rx_buf))
                .await
                .ok()?
                .unwrap();
            let mut scratch = [0u8; 2048];
            Some(
                decode_udp_transport(&DEVICE_ID, &mut self.noise, &rx_buf[..n], &mut scratch)
                    .unwrap(),
            )
        }

        /// Sends a keepalive and returns the relay's answer.
        async fn keepalive(&mut self) -> Packet {
            self.send(&Packet::Keepalive {
                vbat_mv: 12_600,
                state: 0,
            })
            .await;
            self.recv(Duration::from_secs(2))
                .await
                .expect("answer to the keepalive")
        }
    }

    #[tokio::test]
    async fn an_unknown_alert_number_is_stored_unread_and_acked() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let packet = Packet::UnreadAlert {
            alert_seq: 71,
            boot_id: 0,
            age_s: 0,
            number: 6,
        };
        for _ in 0..2 {
            car.send(&packet).await;
            assert_eq!(
                car.recv(Duration::from_secs(2)).await,
                Some(Packet::AlertAck { alert_seq: 71 })
            );
        }
        assert_eq!(relay.log_alerts(DEVICE_ID).await.len(), 1);
        // The same sequence number with another alert number is a new alert.
        car.send(&Packet::UnreadAlert {
            alert_seq: 71,
            boot_id: 0,
            age_s: 0,
            number: 9,
        })
        .await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::AlertAck { alert_seq: 71 })
        );
        assert_eq!(relay.log_alerts(DEVICE_ID).await.len(), 2);
    }

    #[tokio::test]
    async fn refuel_ack_requires_durable_purchase() {
        let dir = std::env::temp_dir().join(format!("refuel-udp-{}", std::process::id()));
        let (relay, server_pub) =
            start_relay(RelayConfig::new(SERVER_PRIV).with_data_dir(&dir)).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let file = dir.join("refuels.jsonl");
        std::fs::create_dir(&file).unwrap();
        let packet = Packet::AlertPush {
            alert_seq: 70,
            boot_id: 0,
            age_s: 0,
            alert: AlertEvent::RefuelDetected {
                pct_before_x2: 40,
                pct_after_x2: 80,
                location: None,
            },
            snapshot: TelemetrySnapshot::default(),
        };
        car.send(&packet).await;
        // A following batch acts as a barrier without a timing-based negative test.
        let mut batch = TelemetryBatch::new(71);
        batch.push(TelemetrySnapshot::default());
        car.send(&Packet::TelemetryPush(batch)).await;
        let wait = Duration::from_secs(2);
        assert_eq!(
            car.recv(wait).await,
            Some(Packet::BatchAck { batch_seq: 71 })
        );
        assert!(relay.refuel_views(DEVICE_ID).await.0.is_empty());
        std::fs::remove_dir(&file).unwrap();
        for _ in 0..2 {
            car.send(&packet).await;
            assert_eq!(
                car.recv(wait).await,
                Some(Packet::AlertAck { alert_seq: 70 })
            );
        }
        assert_eq!(std::fs::read_to_string(file).unwrap().lines().count(), 1);
        relay.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn only_the_two_newest_update_images_are_kept() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        for version in [1, 3, 2] {
            relay.register_ota_image(version, vec![0; 600]).await;
        }
        // The same version again takes its own place.
        relay.register_ota_image(2, vec![9; 600]).await;

        let mut served = Vec::new();
        for version in [1, 2, 3] {
            car.send(&Packet::OtaChunkReq(OtaChunkReq {
                version,
                offset: 0,
                len: 512,
            }))
            .await;
            if let Some(Packet::OtaChunkResp(chunk)) = car.recv(Duration::from_millis(250)).await {
                served.push((chunk.version, chunk.data[0]));
            }
        }
        assert_eq!(served, [(2, 9), (3, 0)]);
        relay.shutdown().await;
    }

    /// Sends the `HandshakeInit` of the car's handshake with this ephemeral key again, from
    /// another address, and returns the socket it came from.
    async fn replay_init(
        relay: &RelayHandle,
        server_pub: [u8; 32],
        ephemeral: [u8; 32],
    ) -> UdpSocket {
        let (init, _) = initiator_start(DEVICE_PRIV, ephemeral, server_pub).unwrap();
        let mut wire = [0u8; 1 + HandshakeInit::WIRE_LEN];
        encode_udp_handshake_init(&init, &mut wire).unwrap();
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        sock.send_to(&wire, relay.local_addr()).await.unwrap();
        sock
    }

    /// Whether the relay answers a frame of the car.
    async fn is_served(car: &mut TestCar, batch_seq: u32) -> bool {
        car.send(&Packet::TelemetryPush(TelemetryBatch::new(batch_seq)))
            .await;
        while let Some(pkt) = car.recv(Duration::from_secs(2)).await {
            if pkt == (Packet::BatchAck { batch_seq }) {
                return true;
            }
        }
        false
    }

    /// Three recordings are enough to push out the session of a car that has just connected again,
    /// and four when the relay has restarted.
    #[tokio::test]
    async fn recorded_handshakes_never_push_out_the_car_even_after_a_restart() {
        let dir = crate::test_support::temp_dir("replay");
        let recorded = [0x41, 0x42, 0x43, 0x44].map(|e| [e; 32]);
        for (restarts, reconnect) in [[0x51; 32], [0x52; 32]].into_iter().enumerate() {
            let cfg = RelayConfig::new(SERVER_PRIV).with_data_dir(&dir);
            let (relay, server_pub) = start_relay(cfg).await;
            if restarts == 0 {
                for ephemeral in recorded {
                    let (mut car, _) = TestCar::connect_with(&relay, server_pub, ephemeral).await;
                    assert!(is_served(&mut car, ephemeral[0].into()).await);
                }
            }
            let (mut car, _) = TestCar::connect_with(&relay, server_pub, reconnect).await;
            for ephemeral in recorded {
                let (init, _) = initiator_start(DEVICE_PRIV, ephemeral, server_pub).unwrap();
                let mut wire = [0u8; HandshakeInit::WIRE_LEN];
                init.encode(&mut wire).unwrap();
                let from = "127.0.0.1:9".parse().unwrap();
                assert_eq!(accept_handshake(&relay, &wire, from).await, Ok(()));
            }
            assert!(is_served(&mut car, 1).await, "after {restarts} restarts");
            relay.shutdown().await;
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The curve operations would refuse the altered copy.
    #[tokio::test]
    async fn a_used_handshake_is_dropped_before_the_slow_checks() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        TestCar::connect_with(&relay, server_pub, [0x33; 32]).await;
        let from = "127.0.0.1:9".parse().unwrap();
        for (ephemeral, answer) in [
            ([0x33; 32], Ok(())),
            (
                [0x34; 32],
                Err("it is forged or made for another relay key"),
            ),
        ] {
            let (init, _) = initiator_start(DEVICE_PRIV, ephemeral, server_pub).unwrap();
            let mut wire = [0u8; HandshakeInit::WIRE_LEN];
            init.encode(&mut wire).unwrap();
            wire[40] ^= 1;
            assert_eq!(accept_handshake(&relay, &wire, from).await, answer);
        }
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_flood_of_handshakes_is_dropped_once_the_queue_is_full() {
        let (relay, _) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        // The task that checks them does not run before this test waits for something.
        let queue = spawn_handshakes(relay.clone());
        let forged = || {
            (
                "127.0.0.1:9".parse().unwrap(),
                vec![7; HandshakeInit::WIRE_LEN],
            )
        };
        for _ in 0..HANDSHAKE_QUEUE {
            queue.try_send(forged()).unwrap();
        }
        assert!(matches!(
            queue.try_send(forged()),
            Err(TrySendError::Full(_))
        ));
        let room = timeout(Duration::from_secs(5), queue.reserve()).await;
        assert!(room.unwrap().is_ok(), "it takes more once some are checked");
        relay.shutdown().await;
    }

    /// A `HandshakeInit` that the relay has not seen passes every check, whoever sends it.
    #[tokio::test]
    async fn a_repeated_handshake_init_does_not_strand_the_car() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let (first, second) = ([0x33; 32], [0x34; 32]);

        let (mut car, _) = TestCar::connect_with(&relay, server_pub, first).await;
        replay_init(&relay, server_pub, first).await;
        assert!(is_served(&mut car, 1).await, "first session");

        // The usual reconnect: the relay still holds the session before.
        let (mut car, _) = TestCar::connect_with(&relay, server_pub, second).await;
        replay_init(&relay, server_pub, second).await;
        // One captured long ago.
        replay_init(&relay, server_pub, [0x32; 32]).await;
        assert!(is_served(&mut car, 2).await, "second session");
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_replayed_handshake_init_takes_nothing_from_the_car() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let last_heard = async || relay.shadow_state(DEVICE_ID).await.unwrap().last_seen;
        let mut wire = [0u8; 2048];

        // Nobody has proved to be the car yet.
        let sender = replay_init(&relay, server_pub, [0x32; 32]).await;
        sender.recv_from(&mut wire).await.unwrap();
        assert_eq!(last_heard().await, None);

        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        assert!(is_served(&mut car, 1).await);
        let heard = last_heard().await;
        assert!(heard.is_some());

        // Another one that never arrived when the car sent it, so the relay answers it.
        let sender = replay_init(&relay, server_pub, [0x31; 32]).await;
        let answer = timeout(Duration::from_secs(5), sender.recv_from(&mut wire)).await;
        answer.expect("no answer").unwrap();
        assert_eq!(last_heard().await, heard);

        // The car pays for its data, so it gets nothing for the replay. A command still finds it.
        assert_eq!(car.recv(Duration::from_millis(200)).await, None);
        let r = relay.clone();
        let pending = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        let Some(Packet::ChallengeReq { req_id }) = car.recv(Duration::from_secs(2)).await else {
            panic!("expected ChallengeReq");
        };
        let nonce = [7; 16];
        car.send(&Packet::ChallengeResp { req_id, nonce }).await;
        assert_eq!(pending.await.unwrap(), Some((req_id, nonce)));
        relay.shutdown().await;
    }

    /// The mobile network gives the car a new address from time to time.
    #[tokio::test]
    async fn an_answer_goes_to_the_address_the_car_has_now() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        car.sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        assert!(is_served(&mut car, 1).await);
        relay.shutdown().await;
    }

    /// The sessions of a car can have different addresses. A command must not end at once because
    /// one of them is bad.
    #[tokio::test]
    async fn a_packet_is_out_when_it_went_to_one_of_its_addresses() {
        let (relay, _) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let good = relay.local_addr();
        // The relay's socket is an IPv4 one.
        let bad = "[::1]:9".parse().unwrap();
        for (addrs, is_out) in [
            (&[bad][..], false),
            (&[good, bad], true),
            (&[bad, good], true),
        ] {
            let datagrams = addrs.iter().map(|&to| (to, Vec::new())).collect();
            assert_eq!(relay.send_datagrams(datagrams).await, is_out, "{addrs:?}");
        }
        relay.shutdown().await;
    }

    /// Checking a handshake is slow, and anyone can send a forged one.
    #[tokio::test]
    async fn a_forged_handshake_init_holds_nobody_up() {
        let (relay, _) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let forged = [7u8; HandshakeInit::WIRE_LEN];

        // It is refused although nobody can change the state now.
        let reader = relay.state.read().await;
        let from = "127.0.0.1:9".parse().unwrap();
        let refused = timeout(
            Duration::from_secs(2),
            accept_handshake(&relay, &forged, from),
        );
        assert!(refused.await.expect("it waits for the state").is_err());
        drop(reader);
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_refused_handshake_says_why() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let from = "127.0.0.1:9".parse().unwrap();
        let init = |car_key, ephemeral, relay_pub| {
            let (init, _) = initiator_start(car_key, [ephemeral; 32], relay_pub).unwrap();
            let mut wire = [0u8; HandshakeInit::WIRE_LEN];
            init.encode(&mut wire).unwrap();
            wire
        };
        let refusal = async |wire: &[u8]| accept_handshake(&relay, wire, from).await.err();

        assert_eq!(refusal(&init(DEVICE_PRIV, 1, server_pub)).await, None);
        assert_eq!(
            refusal(&init([0x55; 32], 2, server_pub)).await,
            Some("no car is registered with its public key")
        );
        assert_eq!(
            refusal(&init(DEVICE_PRIV, 3, [0x66; 32])).await,
            Some("it is forged or made for another relay key")
        );
        assert_eq!(refusal(&[7; 20]).await, Some("it has the wrong length"));
        relay.shutdown().await;
    }

    #[test]
    fn refused_handshakes_get_one_line_a_minute() {
        let (mut log, start) = (RefusalLog::default(), Instant::now());
        let from = "192.0.2.1:9".parse().unwrap();
        let mut line = |after_s| log.line(start + Duration::from_secs(after_s), from, "why");
        assert_eq!(
            line(0).unwrap(),
            "relay: handshake from 192.0.2.1:9 refused: why (0 others since the last line)"
        );
        assert_eq!(line(1), None);
        assert_eq!(line(59), None);
        assert!(line(60)
            .unwrap()
            .ends_with("(2 others since the last line)"));
    }

    #[tokio::test]
    async fn relay_handshake_dedup_ota_and_ttl_timeout() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_command_ttl(Duration::from_millis(120))
            .with_challenge_hold(Duration::from_millis(300))
            .with_alert_notifier(notifier.clone());
        let (relay, server_pub) = start_relay(cfg).await;
        relay.register_ota_image(2, vec![0x5Au8; 600]).await;

        let (mut car, _) = TestCar::connect(&relay, server_pub).await;

        // Send duplicate TelemetryPush -> relay ACKs both, deduplicates second.
        let mut batch = TelemetryBatch::new(42);
        batch.push(TelemetrySnapshot {
            vbat_mv: 12_550,
            ..Default::default()
        });
        for _ in 0..2 {
            car.send(&Packet::TelemetryPush(batch)).await;
            let pkt = car.recv(Duration::from_secs(2)).await;
            assert_eq!(pkt, Some(Packet::BatchAck { batch_seq: 42 }));
        }

        let shadow = relay.shadow_state(DEVICE_ID).await.unwrap();
        assert_eq!(shadow.telemetry_batches_received, 1);
        assert_eq!(shadow.duplicate_batches_ignored, 1);

        // Request command while device does NOT reply -> TimeoutUnknown (never queued).
        let res = relay
            .execute_command(DEVICE_ID, |_nonce| unreachable!("no challenge resp"))
            .await;
        assert_eq!(res, RelayCommandResult::TimeoutUnknown);

        relay.shutdown().await;
    }

    #[tokio::test]
    async fn time_sync_after_handshake_and_on_every_keepalive() {
        let unix_s = 1_700_000_000;
        let cfg = RelayConfig::new(SERVER_PRIV).with_clock(move || unix_s.into());
        let (relay, server_pub) = start_relay(cfg).await;
        let (mut car, sync) = TestCar::connect(&relay, server_pub).await;
        assert_eq!(sync, Packet::TimeSync { unix_s });

        // The answer also tells the car that this session is still alive.
        for _ in 0..2 {
            assert_eq!(car.keepalive().await, Packet::TimeSync { unix_s });
        }

        relay.shutdown().await;
    }

    #[tokio::test]
    async fn held_challenge_reaches_car_that_comes_online() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;

        // No session yet: the request waits instead of failing at once.
        let r = relay.clone();
        let pending = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!pending.is_finished());

        let (mut car, sync) = TestCar::connect(&relay, server_pub).await;
        assert!(matches!(sync, Packet::TimeSync { .. }));
        let Some(Packet::ChallengeReq { req_id }) = car.recv(Duration::from_secs(2)).await else {
            panic!("expected ChallengeReq right after the handshake");
        };
        car.send(&Packet::ChallengeResp {
            req_id,
            nonce: [7; 16],
        })
        .await;
        assert_eq!(pending.await.unwrap(), Some((req_id, [7; 16])));

        relay.shutdown().await;
    }

    #[tokio::test]
    async fn held_challenge_times_out_after_hold() {
        let hold = Duration::from_millis(400);
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_command_ttl(Duration::from_millis(100))
            .with_challenge_hold(hold);
        let (relay, _) = start_relay(cfg).await;

        let started = Instant::now();
        let res = relay
            .execute_command(DEVICE_ID, |_nonce| unreachable!("car never connects"))
            .await;
        assert_eq!(res, RelayCommandResult::TimeoutUnknown);
        assert!(started.elapsed() >= hold);
        assert!(started.elapsed() < hold + Duration::from_secs(2));

        // An unknown car fails at once.
        assert_eq!(relay.request_challenge([9; 8]).await, None);

        relay.shutdown().await;
    }

    #[tokio::test]
    async fn an_unanswered_challenge_is_sent_again() {
        let ttl = Duration::from_millis(800);
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_command_ttl(ttl)
            .with_challenge_hold(Duration::from_secs(5));
        let (relay, server_pub) = start_relay(cfg).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let r = relay.clone();
        let pending = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        let mut requests = Vec::new();

        // No word from the car: it gets a second request.
        for _ in 0..2 {
            let Some(Packet::ChallengeReq { req_id }) = car.recv(ttl * 3).await else {
                panic!("expected ChallengeReq");
            };
            requests.push(req_id);
        }
        // Heard again before the time is up, it gets the third one at once.
        tokio::time::sleep(ttl * 5 / 8).await;
        car.keepalive().await;
        let Some(Packet::ChallengeReq { req_id }) = car.recv(ttl / 5).await else {
            panic!("expected ChallengeReq at once");
        };
        // That one has its full time, whatever else the car says.
        car.keepalive().await;
        assert_eq!(car.recv(ttl / 5).await, None);

        // The car keeps only its newest nonce, so a late answer must not count.
        let nonce = [3; 16];
        for (req_id, nonce) in [
            (requests[0], [1; 16]),
            (requests[1], [2; 16]),
            (req_id, nonce),
        ] {
            car.send(&Packet::ChallengeResp { req_id, nonce }).await;
        }
        assert_eq!(pending.await.unwrap(), Some((req_id, nonce)));
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn a_slow_answer_counts_when_the_car_says_something_else_first() {
        let ttl = Duration::from_millis(2_400);
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_command_ttl(ttl)
            .with_challenge_hold(ttl * 2);
        let (relay, server_pub) = start_relay(cfg).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let r = relay.clone();
        let pending = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        let Some(Packet::ChallengeReq { req_id }) = car.recv(ttl).await else {
            panic!("expected ChallengeReq");
        };

        car.keepalive().await;
        tokio::time::sleep(ttl / 4).await;
        let nonce = [7; 16];
        car.send(&Packet::ChallengeResp { req_id, nonce }).await;
        assert_eq!(pending.await.unwrap(), Some((req_id, nonce)));
        relay.shutdown().await;
    }

    /// Woken earlier, a held challenge would be sent again although its answer is here.
    #[tokio::test]
    async fn a_packet_wakes_who_waits_for_the_car_only_once_it_is_taken_in() {
        let (relay, _) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let keepalive = Packet::Keepalive {
            vbat_mv: 12_600,
            state: 0,
        };
        // Nothing can be taken in as long as somebody reads.
        let reader = relay.state.read().await;
        let activity = reader.cars.get(&DEVICE_ID).unwrap().activity.subscribe();
        let r = relay.clone();
        let received = tokio::spawn(async move { r.receive(DEVICE_ID, keepalive).await });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!activity.has_changed().unwrap());
        drop(reader);
        received.await.unwrap();
        assert!(activity.has_changed().unwrap());
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn newer_challenge_supersedes_older() {
        let cfg = RelayConfig::new(SERVER_PRIV)
            .with_command_ttl(Duration::from_millis(1_500))
            .with_challenge_hold(Duration::from_secs(5));
        let (relay, server_pub) = start_relay(cfg).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;

        let r = relay.clone();
        let first = tokio::spawn(async move {
            r.execute_command(DEVICE_ID, |_nonce| unreachable!("superseded"))
                .await
        });
        let Some(Packet::ChallengeReq { req_id: first_id }) =
            car.recv(Duration::from_secs(2)).await
        else {
            panic!("expected first ChallengeReq");
        };

        let r = relay.clone();
        let second = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        let first_res = timeout(Duration::from_secs(1), first)
            .await
            .expect("older request ends at once")
            .unwrap();
        assert_eq!(first_res, RelayCommandResult::TimeoutUnknown);

        let Some(Packet::ChallengeReq { req_id: second_id }) =
            car.recv(Duration::from_secs(2)).await
        else {
            panic!("expected second ChallengeReq");
        };
        assert_ne!(first_id, second_id);
        // A late reply to the old request is ignored.
        car.send(&Packet::ChallengeResp {
            req_id: first_id,
            nonce: [1; 16],
        })
        .await;
        car.send(&Packet::ChallengeResp {
            req_id: second_id,
            nonce: [2; 16],
        })
        .await;
        assert_eq!(second.await.unwrap(), Some((second_id, [2; 16])));

        relay.shutdown().await;
    }

    fn any_command() -> AuthenticatedCommand {
        AuthenticatedCommand {
            payload: SignedCommandPayload {
                device_id: DEVICE_ID,
                challenge_nonce: [0; 16],
                monotonic_counter: 1,
                command: Command::RequestStatus,
            },
            signature: [0; 64],
        }
    }

    /// The server drops a request when the app closes its connection.
    #[tokio::test]
    async fn the_app_can_repeat_a_command_it_gave_up_waiting_for() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let (req_id, cmd) = (9, any_command());
        let exec = Some(Packet::CommandExec { req_id, cmd });
        let wait = Duration::from_secs(2);

        let given_up = relay.execute_signed_command(DEVICE_ID, req_id, cmd);
        assert!(timeout(Duration::from_millis(100), given_up).await.is_err());
        assert_eq!(car.recv(wait).await, exec);

        let r = relay.clone();
        let again =
            tokio::spawn(async move { r.execute_signed_command(DEVICE_ID, req_id, cmd).await });
        assert_eq!(car.recv(wait).await, exec);
        let (outcome, snapshot) = (CommandOutcome::Confirmed, TelemetrySnapshot::default());
        car.send(&Packet::CommandResult {
            req_id,
            outcome,
            snapshot,
        })
        .await;
        assert_eq!(
            again.await.unwrap(),
            RelayCommandResult::Completed { outcome, snapshot }
        );
        relay.shutdown().await;
    }

    #[tokio::test]
    async fn one_car_cannot_answer_for_another() {
        let (relay, server_pub) = start_relay(RelayConfig::new(SERVER_PRIV)).await;
        let other = [9; 8];
        relay.register_device(other, [0x44; 32]).await;
        let (mut car, _) = TestCar::connect(&relay, server_pub).await;
        let wait = Duration::from_secs(2);

        let r = relay.clone();
        let challenge = tokio::spawn(async move { r.request_challenge(DEVICE_ID).await });
        let Some(Packet::ChallengeReq { req_id }) = car.recv(wait).await else {
            panic!("expected ChallengeReq");
        };
        let answer = |nonce| Packet::ChallengeResp { req_id, nonce };
        relay.receive(other, answer([1; 16])).await;
        car.send(&answer([2; 16])).await;
        assert_eq!(challenge.await.unwrap(), Some((req_id, [2; 16])));

        let (r, cmd) = (relay.clone(), any_command());
        let command =
            tokio::spawn(async move { r.execute_signed_command(DEVICE_ID, req_id, cmd).await });
        assert_eq!(
            car.recv(wait).await,
            Some(Packet::CommandExec { req_id, cmd })
        );
        let snapshot = TelemetrySnapshot::default();
        let answer = |outcome| Packet::CommandResult {
            req_id,
            outcome,
            snapshot,
        };
        let refused = CommandOutcome::Refused(RefusalReason::NotParked);
        relay
            .receive(other, answer(CommandOutcome::Confirmed))
            .await;
        car.send(&answer(refused)).await;
        assert_eq!(
            command.await.unwrap(),
            RelayCommandResult::Completed {
                outcome: refused,
                snapshot
            }
        );
        relay.shutdown().await;
    }
}
