//! The encrypted sessions with a car.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;

use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_resp, encode_udp_transport, responder_open,
    HandshakeInit, HandshakeResp, NoiseSession, Packet, ProvenInit, TRANSPORT_OVERHEAD,
};
use serde::{Deserialize, Serialize};

use crate::config::{decode_hex_array, encode_hex};
use crate::store::{Kind, Store};

/// Maximum UDP datagram buffer size.
pub(crate) const MAX_UDP_DATAGRAM: usize = 2048;

/// Sessions kept for one car: the one it last spoke on and the newest handshakes since.
const MAX_CAR_SESSIONS: usize = 4;

/// What to send, and where to.
pub(crate) type Datagram = (SocketAddr, Vec<u8>);

#[derive(Serialize, Deserialize)]
struct HandshakeRecord {
    e_pub: String,
}

/// The ephemeral key of every handshake that a car was let in with. The car makes a new one each
/// time, so a second handshake with the same key is a recording, however old. Only a car's private
/// key makes a handshake that gets in here, so a stranger cannot fill it.
pub(crate) struct UsedHandshakes {
    store: Store,
    keys: HashSet<[u8; 32]>,
}

impl UsedHandshakes {
    pub(crate) fn load(store: Store) -> std::io::Result<Self> {
        let records = store.load_as::<HandshakeRecord>(Kind::Handshakes)?;
        let keys = records
            .iter()
            .filter_map(|record| decode_hex_array(&record.e_pub).ok())
            .collect();
        Ok(Self { store, keys })
    }

    pub(crate) fn contains(&self, e_pub: &[u8; 32]) -> bool {
        self.keys.contains(e_pub)
    }

    /// Returns whether it is new. When it cannot be saved, it is still known until the relay
    /// restarts: a full disk must not lock the car out.
    pub(crate) fn insert(&mut self, e_pub: [u8; 32]) -> bool {
        let is_new = self.keys.insert(e_pub);
        if is_new {
            let e_pub = encode_hex(&e_pub);
            let record = HandshakeRecord { e_pub };
            let _ = self.store.append_logged(Kind::Handshakes, &record);
        }
        is_new
    }
}

/// The relay's answer to a genuine `HandshakeInit`, and the session it opens.
pub(crate) struct Handshake {
    resp: HandshakeResp,
    noise: NoiseSession,
}

impl Handshake {
    /// Whether a `HandshakeInit` is genuine. Whether its key belongs to a car is still open. The
    /// curve operations are slow and anyone can ask for them, so the state must not be locked
    /// meanwhile.
    pub(crate) fn check(
        relay_priv: &[u8; 32],
        relay_pub: &[u8; 32],
        init: &HandshakeInit,
    ) -> Result<ProvenInit, &'static str> {
        responder_open(relay_priv, relay_pub, init)
            .map_err(|_| "it is forged or made for another relay key")
    }

    /// Answers a genuine one. As slow as [`Self::check`], so only for a registered car.
    pub(crate) fn answer(init: &ProvenInit) -> Result<Self, &'static str> {
        let re_priv = next_ephemeral_priv().map_err(|_| "the system gave no random bytes")?;
        // The car decides when a session is too old, so its age does not matter here.
        let (resp, noise) = init
            .answer(re_priv, 0)
            .map_err(|_| "it is forged or made for another relay key")?;
        Ok(Self { resp, noise })
    }
}

/// Reads 32 cryptographically random bytes from `/dev/urandom` for a Noise-IK ephemeral X25519 key.
fn next_ephemeral_priv() -> Result<[u8; 32], std::io::Error> {
    let mut key = [0u8; 32];
    let mut f = File::open("/dev/urandom")?;
    f.read_exact(&mut key)?;
    Ok(key)
}

/// A session the car may be on, and the address to reach it at.
struct Session {
    noise: NoiseSession,
    addr: SocketAddr,
}

impl Session {
    fn seal(&mut self, device_id: &[u8; 8], packet: &Packet) -> Option<Datagram> {
        let mut scratch = [0u8; MAX_UDP_DATAGRAM];
        let mut wire = vec![0u8; MAX_UDP_DATAGRAM + TRANSPORT_OVERHEAD + 9];
        let len = encode_udp_transport(device_id, &mut self.noise, packet, &mut scratch, &mut wire)
            .ok()?;
        wire.truncate(len);
        Some((self.addr, wire))
    }
}

/// The sessions that one car may be on, oldest first.
///
/// The car may not get the answer to its handshake, so a handshake alone replaces nothing: the
/// car's next frame shows which session it is on and ends the others.
/// Until then every packet goes out on all of them; only the car can read one.
#[derive(Default)]
pub(crate) struct Link(Vec<Session>);

impl Link {
    /// Adds the session of a handshake. Returns what to send back: the reply, and then `greeting`,
    /// so that the car has its session keys first. The caller has checked with [`UsedHandshakes`] that
    /// it is no copy.
    pub(crate) fn accept(
        &mut self,
        device_id: &[u8; 8],
        handshake: Handshake,
        from: SocketAddr,
        greeting: &Packet,
    ) -> Vec<Datagram> {
        if self.0.len() == MAX_CAR_SESSIONS {
            // Not the first, which the car may have spoken on.
            self.0.remove(1);
        }
        let mut session = Session {
            noise: handshake.noise,
            addr: from,
        };
        let mut wire = vec![0u8; 1 + HandshakeResp::WIRE_LEN];
        let reply = encode_udp_handshake_resp(&handshake.resp, &mut wire)
            .ok()
            .map(|_| (from, wire));
        // Only on this session: the car pays for its data.
        let greeting = session.seal(device_id, greeting);
        self.0.push(session);
        [reply, greeting].into_iter().flatten().collect()
    }

    /// Reads a frame. The first session that can read it is the one the car is on, and `from` is
    /// the car's address now.
    pub(crate) fn open(
        &mut self,
        device_id: &[u8; 8],
        frame: &[u8],
        from: SocketAddr,
    ) -> Option<Packet> {
        let mut scratch = [0u8; MAX_UDP_DATAGRAM];
        for i in 0..self.0.len() {
            let noise = &mut self.0[i].noise;
            let Ok(packet) = decode_udp_transport(device_id, noise, frame, &mut scratch) else {
                continue;
            };
            self.0.swap(0, i);
            self.0.truncate(1);
            self.0[0].addr = from;
            return Some(packet);
        }
        None
    }

    /// The datagrams that carry `packet`: one for each session, so none for a car without one.
    pub(crate) fn seal(&mut self, device_id: &[u8; 8], packet: &Packet) -> Vec<Datagram> {
        let sessions = self.0.iter_mut();
        sessions.filter_map(|s| s.seal(device_id, packet)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstart_proto::{
        initiator_finish, initiator_start, x25519_public_from_secret, InitiatorState,
    };

    const CAR: [u8; 8] = [7; 8];
    const RELAY_PRIV: [u8; 32] = [0x11; 32];
    const GREETING: Packet = Packet::TimeSync { unix_s: 1 };

    fn addr(port: u16) -> SocketAddr {
        ([127, 0, 0, 1], port).into()
    }

    /// The relay's answer to the car's `HandshakeInit` with this ephemeral key, and what the car
    /// needs to read it.
    fn handshake(ephemeral: u8) -> (Handshake, InitiatorState) {
        let relay_pub = x25519_public_from_secret(&RELAY_PRIV);
        let (init, state) = initiator_start([0x22; 32], [ephemeral; 32], relay_pub).unwrap();
        let proven = Handshake::check(&RELAY_PRIV, &relay_pub, &init).unwrap();
        (Handshake::answer(&proven).unwrap(), state)
    }

    /// The car's `HandshakeInit` with this ephemeral key arrives from `from`. Returns the car's side
    /// of the session.
    fn connect(link: &mut Link, ephemeral: u8, from: SocketAddr) -> NoiseSession {
        let (handshake, state) = handshake(ephemeral);
        let sent = link.accept(&CAR, handshake, from, &GREETING);
        let [(to, reply), greeting] = &sent[..] else {
            panic!("{} datagrams", sent.len());
        };
        assert_eq!(*to, from);
        let resp = HandshakeResp::decode(&reply[1..]).unwrap();
        let mut noise = initiator_finish(state, &resp, 0).unwrap();
        assert_eq!(read(&mut noise, greeting), Some(GREETING));
        noise
    }

    fn read(noise: &mut NoiseSession, (_, wire): &Datagram) -> Option<Packet> {
        decode_udp_transport(&CAR, noise, wire, &mut [0; 1024]).ok()
    }

    /// The car sends a frame on this session. Returns whether the relay can read it.
    fn is_heard(link: &mut Link, noise: &mut NoiseSession, from: SocketAddr) -> bool {
        let (mut plain, mut wire) = ([0; 64], [0; 128]);
        let sent = Packet::DistanceProbe;
        let len = encode_udp_transport(&CAR, noise, &sent, &mut plain, &mut wire).unwrap();
        link.open(&CAR, &wire[..len], from) == Some(sent)
    }

    /// With the same keys again, a recorded frame would pass for a new one of the car.
    #[test]
    fn a_handshake_sent_again_never_gets_the_same_keys() {
        let [(first, _), (again, _)] = [handshake(1), handshake(1)];
        assert_ne!(first.resp.e_pub, again.resp.e_pub);
    }

    #[test]
    fn a_used_handshake_is_known_for_good() {
        let dir = crate::test_support::temp_dir("handshakes");
        let store = Store::open(&dir).unwrap();
        let mut used = UsedHandshakes::load(store.clone()).unwrap();
        for ephemeral in 0..100 {
            assert!(used.insert([ephemeral; 32]));
            assert!(!used.insert([ephemeral; 32]));
        }
        let mut restarted = UsedHandshakes::load(store.clone()).unwrap();
        assert!((0..100).all(|e| restarted.contains(&[e; 32]) && !restarted.insert([e; 32])));
        assert!(!restarted.contains(&[100; 32]));
        assert_eq!(store.load(Kind::Handshakes).unwrap().len(), 100);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_handshake_that_cannot_be_saved_still_counts_once() {
        let dir = crate::test_support::temp_dir("handshakes-full");
        let store = Store::open(&dir).unwrap();
        let mut used = UsedHandshakes::load(store).unwrap();
        std::fs::create_dir(dir.join("handshakes.jsonl")).unwrap();
        assert!(used.insert([1; 32]));
        assert!(!used.insert([1; 32]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Handshakes that never arrived when the car sent them are not known as used.
    #[test]
    fn late_handshakes_push_out_neither_the_session_in_use_nor_a_new_one() {
        for reconnects in [false, true] {
            let mut link = Link::default();
            let mut car = connect(&mut link, 100, addr(1));
            assert!(is_heard(&mut link, &mut car, addr(1)));
            for ephemeral in 1..=10 {
                connect(&mut link, ephemeral, addr(9));
            }
            if reconnects {
                car = connect(&mut link, 101, addr(1));
                for ephemeral in 11..=12 {
                    connect(&mut link, ephemeral, addr(9));
                }
            }

            let sent = link.seal(&CAR, &GREETING);
            assert_eq!(sent.len(), MAX_CAR_SESSIONS);
            let readable = sent.iter().filter(|d| read(&mut car, d).is_some());
            assert_eq!(readable.map(|d| d.0).collect::<Vec<_>>(), [addr(1)]);

            // The frame ends the others and shows where the car is now.
            assert!(is_heard(&mut link, &mut car, addr(2)));
            let [sent] = &link.seal(&CAR, &GREETING)[..] else {
                panic!("the car is on one session");
            };
            assert_eq!(read(&mut car, sent), Some(GREETING));
            assert_eq!(sent.0, addr(2));
        }
    }
}
