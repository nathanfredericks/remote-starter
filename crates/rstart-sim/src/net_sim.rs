//! The way to the relay in the simulator: a real UDP socket behind a mobile network that forgets
//! a quiet car and can lose coverage.
//!
//! The network holds both ends' keys. It ends the module's session and has one of its own with the
//! relay, so it can read every packet: a scenario waits for exactly the answers that will come.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rstart_core::clock::uptime_ms;
use rstart_core::control::LinkKeys;
use rstart_core::{CellularModem, Clock, Csprng, GnssFix, HalError};
use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_init, encode_udp_handshake_resp,
    encode_udp_transport, initiator_finish, initiator_start, responder_accept,
    x25519_public_from_secret, HandshakeInit, HandshakeResp, IdleOutcome, NoiseSession, Packet,
    UDP_FRAME_HANDSHAKE_INIT, UDP_FRAME_HANDSHAKE_RESP,
};
use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::sim_board::{SharedPlant, SimRng};
use crate::trace;

/// The carrier lets a datagram through to the car for this long after one from the car (ms).
const PINHOLE_MS: u64 = 65_000;

/// Longer than any datagram of the protocol.
const DATAGRAM_MAX: usize = 1_024;

/// Far more real time than the relay takes on a busy machine.
const ANSWER_LIMIT: Duration = Duration::from_secs(20);

/// The key that the module takes for the relay's.
const NETWORK_PRIV: [u8; 32] = [0x77; 32];

/// The wall time when a scenario begins.
pub const WALL_UNIX: u32 = 1_800_000_000;

/// The wall time of the scenario, for the relay's clock.
#[derive(Clone)]
pub struct WallTime(Arc<AtomicI64>);

impl Default for WallTime {
    fn default() -> Self {
        Self(Arc::new(AtomicI64::new(WALL_UNIX.into())))
    }
}

impl WallTime {
    pub fn unix_s(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn follow(&self, clock: &SharedPlant) {
        let uptime_s = uptime_ms(clock.now_ms()) / 1_000;
        let unix_s = i64::from(WALL_UNIX) + uptime_s as i64;
        self.0.store(unix_s, Ordering::SeqCst);
    }
}

/// The two halves of the way from the module to the relay.
struct Sessions {
    module: NoiseSession,
    relay: NoiseSession,
}

/// How long the module takes to join a Wi-Fi network in reach (ms).
const JOIN_MS: u64 = 5_000;

/// The module's Wi-Fi radio and its network.
#[derive(Clone, Copy, Debug, Default)]
pub struct WifiSim {
    pub radio_on: bool,
    pub in_reach: bool,
    /// How often the radio was switched.
    pub switches: u32,
    join_began_ms: u64,
    /// The module was told that it has joined.
    told: bool,
}

impl WifiSim {
    fn restart_join(&mut self, now_ms: u64) {
        self.join_began_ms = now_ms;
        self.told = false;
    }

    fn is_joined(&self, now_ms: u64) -> bool {
        self.radio_on && self.in_reach && now_ms - self.join_began_ms >= JOIN_MS
    }
}

/// The mobile network, shared by the scenario and the module's modem.
pub struct NetSim {
    clock: SharedPlant,
    wall: WallTime,
    socket: UdpSocket,
    relay_addr: SocketAddr,
    /// Of the module with the real relay.
    keys: LinkKeys,
    rng: RefCell<SimRng>,
    sessions: RefCell<Option<Sessions>>,
    /// No datagram gets through, in either direction.
    pub blackout: Cell<bool>,
    /// The Wi-Fi link of a module without a SIM. `None` for one with a SIM and no Wi-Fi.
    pub wifi: RefCell<Option<WifiSim>>,
    last_tx_ms: Cell<Option<u64>>,
    /// Datagrams from the relay that the module has not looked for yet.
    inbox: RefCell<VecDeque<Vec<u8>>>,
    /// What the module has sent, and when.
    pub sent: RefCell<Vec<(u64, Packet)>>,
    /// Where a fix finds the car.
    pub gps_pos: Cell<GnssFix>,
    pub gps_fixes: Cell<u32>,
}

impl NetSim {
    pub(crate) async fn new(
        clock: SharedPlant,
        wall: WallTime,
        relay_addr: SocketAddr,
        keys: LinkKeys,
    ) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await;
        Self {
            clock,
            wall,
            socket: socket.expect("a UDP socket"),
            relay_addr,
            keys,
            rng: RefCell::new(SimRng::new(1)),
            sessions: RefCell::new(None),
            blackout: Cell::new(false),
            wifi: RefCell::new(None),
            last_tx_ms: Cell::new(None),
            inbox: RefCell::default(),
            sent: RefCell::default(),
            gps_pos: Cell::new(GnssFix {
                lat_e7: 446_476_000,
                lon_e7: -635_806_000,
                acc_m: 5,
                utc_unix_s: None,
            }),
            gps_fixes: Cell::new(0),
        }
    }

    /// The keys to install in the module.
    pub(crate) fn module_keys(&self) -> LinkKeys {
        LinkKeys {
            relay_pub: x25519_public_from_secret(&NETWORK_PRIV),
            ..self.keys
        }
    }

    /// `true` while the carrier would let a datagram through to the car.
    pub fn is_pinhole_open(&self) -> bool {
        let last_tx_ms = self.last_tx_ms.get();
        last_tx_ms.is_some_and(|sent_ms| self.clock.now_ms() - sent_ms <= PINHOLE_MS)
    }

    /// Whether the module can send now.
    fn is_in_reach(&self) -> bool {
        let wifi = self.wifi.borrow();
        let joined = |wifi: &WifiSim| wifi.is_joined(self.clock.now_ms());
        !self.blackout.get() && wifi.as_ref().is_none_or(joined)
    }

    /// The car comes into the reach of its Wi-Fi network, or leaves it.
    pub fn set_wifi_in_reach(&self, in_reach: bool) {
        if let Some(wifi) = self.wifi.borrow_mut().as_mut() {
            wifi.in_reach = in_reach;
            wifi.restart_join(self.clock.now_ms());
        }
    }

    /// `true` while a datagram waits for the module.
    pub(crate) fn has_datagram(&self) -> bool {
        !self.inbox.borrow().is_empty()
    }

    /// `true` while the modem tells the module of a datagram.
    pub(crate) fn announces_datagram(&self) -> bool {
        self.has_datagram() && self.is_in_reach() && self.is_pinhole_open()
    }

    /// Waits for the next datagram of the relay, which takes no simulated time.
    pub(crate) async fn await_datagram(&self) {
        let received = async {
            loop {
                self.socket.readable().await.expect("a UDP socket");
                if let Some(datagram) = self.receive() {
                    return datagram;
                }
            }
        };
        let datagram = self.wait(received).await;
        self.inbox.borrow_mut().push_back(datagram);
    }

    async fn wait<T>(&self, received: impl Future<Output = T>) -> T {
        let received = self.clock.stand_still(timeout(ANSWER_LIMIT, received));
        received.await.expect("a datagram from the relay")
    }

    /// The next datagram, also one that nobody waited for.
    fn take_datagram(&self) -> Option<Vec<u8>> {
        let waiting = self.inbox.borrow_mut().pop_front();
        waiting.or_else(|| self.receive())
    }

    /// The next datagram that has come from the relay, for the module's session. One of an
    /// earlier session is left out.
    fn receive(&self) -> Option<Vec<u8>> {
        let (mut wire, mut plain) = ([0; DATAGRAM_MAX], [0; DATAGRAM_MAX]);
        let (mut sessions, id) = (self.sessions.borrow_mut(), &self.keys.device_id);
        let sessions = sessions.as_mut()?;
        loop {
            let (len, _) = self.socket.try_recv_from(&mut wire).ok()?;
            let packet = decode_udp_transport(id, &mut sessions.relay, &wire[..len], &mut plain);
            if let Ok(packet) = packet {
                return Some(transport(id, &mut sessions.module, &packet));
            }
        }
    }

    async fn send_to_relay(&self, datagram: &[u8]) {
        self.wall.follow(&self.clock);
        let sent = self.socket.send_to(datagram, self.relay_addr);
        self.clock
            .stand_still(sent)
            .await
            .expect("sent to the relay");
    }

    /// Passes a packet of the module on, and waits for the answer.
    async fn forward(&self, datagram: &[u8]) {
        let (packet, onward) = {
            let mut plain = [0; DATAGRAM_MAX];
            let (mut sessions, id) = (self.sessions.borrow_mut(), &self.keys.device_id);
            let sessions = sessions.as_mut().expect("a handshake before any packet");
            let packet = decode_udp_transport(id, &mut sessions.module, datagram, &mut plain);
            let packet = packet.expect("a packet of the module");
            (packet, transport(id, &mut sessions.relay, &packet))
        };
        let now_ms = self.clock.now_ms();
        trace::sent(now_ms, &packet);
        self.sent.borrow_mut().push((now_ms, packet));
        self.send_to_relay(&onward).await;
        if is_answered(&packet) {
            self.await_datagram().await;
        }
    }

    /// Accepts the module's handshake once the relay has accepted one with the module's key.
    async fn shake_hands(&self, init: &[u8]) {
        let now_ms = self.clock.now_ms();
        let init = HandshakeInit::decode(&init[1..]).expect("a handshake of the module");
        let accepted = responder_accept(NETWORK_PRIV, self.ephemeral(), &init, now_ms);
        let (reply, module_pub, module) = accepted.expect("a handshake with the installed key");
        let own_pub = x25519_public_from_secret(&self.keys.device_priv);
        assert_eq!(module_pub, own_pub, "the module's own key");

        let (own, relay_pub) = (self.keys.device_priv, self.keys.relay_pub);
        let (init, state) = initiator_start(own, self.ephemeral(), relay_pub).unwrap();
        let mut wire = [0; DATAGRAM_MAX];
        let len = encode_udp_handshake_init(&init, &mut wire).unwrap();
        self.send_to_relay(&wire[..len]).await;
        let relay_reply = self.wait(self.handshake_reply()).await;
        let relay = initiator_finish(state, &relay_reply, now_ms).expect("the relay's reply");

        self.sessions.replace(Some(Sessions { module, relay }));
        let len = encode_udp_handshake_resp(&reply, &mut wire).unwrap();
        self.inbox.replace(VecDeque::from([wire[..len].to_vec()]));
        // The relay also tells the time.
        self.await_datagram().await;
    }

    async fn handshake_reply(&self) -> HandshakeResp {
        let mut wire = [0; DATAGRAM_MAX];
        loop {
            let (len, _) = self.socket.recv_from(&mut wire).await.unwrap();
            if wire[0] == UDP_FRAME_HANDSHAKE_RESP {
                return HandshakeResp::decode(&wire[1..len]).unwrap();
            }
        }
    }

    fn ephemeral(&self) -> [u8; 32] {
        let mut ephemeral = [0; 32];
        self.rng.borrow_mut().fill_bytes(&mut ephemeral);
        ephemeral
    }
}

fn transport(id: &[u8; 8], session: &mut NoiseSession, packet: &Packet) -> Vec<u8> {
    let (mut plain, mut wire) = ([0; DATAGRAM_MAX], [0; DATAGRAM_MAX]);
    let len = encode_udp_transport(id, session, packet, &mut plain, &mut wire);
    wire[..len.expect("a packet that fits")].to_vec()
}

/// Whether the relay answers `packet`.
fn is_answered(packet: &Packet) -> bool {
    match packet {
        Packet::CommandResult { .. } => false,
        Packet::IdlePush(run) => run.outcome != IdleOutcome::Running,
        _ => true,
    }
}

/// The module's modem in the simulated network.
pub struct SimModem(pub Rc<NetSim>);

impl CellularModem for SimModem {
    async fn power_on(&mut self) -> Result<(), HalError> {
        if !self.0.is_in_reach() {
            return Err(HalError::ModemError);
        }
        Ok(())
    }

    async fn power_off(&mut self) -> Result<(), HalError> {
        Ok(())
    }

    async fn cut_supply(&mut self) -> Result<(), HalError> {
        Ok(())
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        let net = &self.0;
        if !net.is_in_reach() {
            return Err(HalError::ModemError);
        }
        net.last_tx_ms.set(Some(net.clock.now_ms()));
        // Boxed: their buffers would make every future of the main loop larger, and slow to move.
        if data[0] == UDP_FRAME_HANDSHAKE_INIT {
            Box::pin(net.shake_hands(data)).await;
        } else {
            Box::pin(net.forward(data)).await;
        }
        Ok(())
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        let net = &self.0;
        if net.wifi.borrow().is_some() && !net.is_in_reach() {
            return Err(HalError::ModemError);
        }
        let datagram = net.take_datagram().unwrap_or_default();
        if net.blackout.get() || !net.is_pinhole_open() {
            return Ok(0);
        }
        buf[..datagram.len()].copy_from_slice(&datagram);
        Ok(datagram.len())
    }

    async fn acquire_gnss_fix(&mut self, _timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        self.0.gps_fixes.set(self.0.gps_fixes.get() + 1);
        Ok(Some(self.0.gps_pos.get()))
    }

    fn no_sim(&self) -> bool {
        self.0.wifi.borrow().is_some()
    }

    fn metered(&self) -> bool {
        self.0.wifi.borrow().is_none()
    }

    async fn set_wifi(&mut self, on: bool) {
        if let Some(wifi) = self.0.wifi.borrow_mut().as_mut() {
            wifi.radio_on = on;
            wifi.switches += 1;
            wifi.restart_join(self.0.clock.now_ms());
        }
    }

    fn take_link_up(&mut self) -> bool {
        let mut wifi = self.0.wifi.borrow_mut();
        let joined = |wifi: &&mut WifiSim| wifi.is_joined(self.0.clock.now_ms());
        let Some(wifi) = wifi.as_mut().filter(joined) else {
            return false;
        };
        !std::mem::replace(&mut wifi.told, true)
    }
}

#[cfg(test)]
mod tests {
    use rstart_core::clock::BOOT_BASE_MS;

    use super::*;
    use crate::plant::SimulatedVehiclePlant;
    use crate::scenarios::{spawn_test_relay, AMPLE_TTL};

    /// The module's end of the link.
    struct Module {
        modem: SimModem,
        id: [u8; 8],
        session: NoiseSession,
    }

    impl Module {
        async fn connect(net: Rc<NetSim>) -> Self {
            let keys = net.module_keys();
            let mut modem = SimModem(net);
            let started = initiator_start(keys.device_priv, [5; 32], keys.relay_pub);
            let (init, state) = started.unwrap();
            let mut wire = [0; DATAGRAM_MAX];
            let len = encode_udp_handshake_init(&init, &mut wire).unwrap();
            modem.udp_send(&wire[..len]).await.unwrap();
            let len = modem.udp_recv(&mut wire).await.unwrap();
            let reply = HandshakeResp::decode(&wire[1..len]).unwrap();
            let session = initiator_finish(state, &reply, 0).unwrap();
            Self {
                modem,
                id: keys.device_id,
                session,
            }
        }

        async fn send(&mut self, packet: &Packet) {
            let datagram = transport(&self.id, &mut self.session, packet);
            self.modem.udp_send(&datagram).await.unwrap();
        }

        async fn receive(&mut self) -> Option<Packet> {
            let (mut wire, mut plain) = ([0; DATAGRAM_MAX], [0; DATAGRAM_MAX]);
            let len = self.modem.udp_recv(&mut wire).await.unwrap();
            let (id, session) = (&self.id, &mut self.session);
            (len > 0).then(|| decode_udp_transport(id, session, &wire[..len], &mut plain).unwrap())
        }
    }

    #[tokio::test]
    async fn an_answer_is_lost_in_a_blackout_and_after_a_long_silence() {
        let (relay, _, wall) = spawn_test_relay(AMPLE_TTL).await;
        let mut plant = SimulatedVehiclePlant::new();
        plant.time_ms = BOOT_BASE_MS;
        let clock = SharedPlant::new(plant);
        let keys = crate::vehicle::relay_keys();
        let net = NetSim::new(clock.clone(), wall, relay.local_addr(), keys).await;
        let net = Rc::new(net);
        let mut module = Module::connect(net.clone()).await;
        let time = |unix_s| Some(Packet::TimeSync { unix_s });
        assert_eq!(module.receive().await, time(WALL_UNIX));
        let keepalive = Packet::Keepalive {
            vbat_mv: 12_600,
            state: 0,
        };
        for (silence_ms, blackout, answer) in [
            (PINHOLE_MS, false, time(WALL_UNIX)),
            (PINHOLE_MS + 1, false, None),
            (0, true, None),
            (0, false, time(WALL_UNIX + 130)),
        ] {
            net.blackout.set(false);
            module.send(&keepalive).await;
            clock.step(silence_ms);
            net.blackout.set(blackout);
            assert_eq!(module.receive().await, answer);
            assert_eq!(module.receive().await, None, "it is gone");
        }
        relay.shutdown().await;
    }
}
