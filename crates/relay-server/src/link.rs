//! The encrypted sessions with a car.

use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;

use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_resp, encode_udp_transport, responder_accept,
    HandshakeInit, HandshakeResp, NoiseSession, Packet, TRANSPORT_OVERHEAD,
};

/// Maximum UDP datagram buffer size.
pub(crate) const MAX_UDP_DATAGRAM: usize = 2048;

/// Sessions kept for one car: the one it last spoke on and the newest handshakes since.
const MAX_CAR_SESSIONS: usize = 4;

/// What to send, and where to.
pub(crate) type Datagram = (SocketAddr, Vec<u8>);

/// A `HandshakeInit` that is in order. Whether its key belongs to a car is still open.
pub(crate) struct Handshake {
    /// The public key of whoever sent it.
    pub(crate) static_pub: [u8; 32],
    init_e_pub: [u8; 32],
    resp: HandshakeResp,
    noise: NoiseSession,
}

impl Handshake {
    /// Checks a `HandshakeInit`. The random bytes and the curve operations are slow and anyone can
    /// ask for them, so the state must not be locked meanwhile.
    pub(crate) fn check(relay_priv: [u8; 32], init: &[u8]) -> Result<Self, &'static str> {
        let init = HandshakeInit::decode(init).map_err(|_| "it has the wrong length")?;
        let re_priv = next_ephemeral_priv().map_err(|_| "the system gave no random bytes")?;
        // The car decides when a session is too old, so its age does not matter here.
        let (resp, static_pub, noise) = responder_accept(relay_priv, re_priv, &init, 0)
            .map_err(|_| "it is forged or made for another relay key")?;
        Ok(Self {
            static_pub,
            init_e_pub: init.e_pub,
            resp,
            noise,
        })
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
    /// The ephemeral key of its `HandshakeInit`.
    init_e_pub: [u8; 32],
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
/// A captured `HandshakeInit` passes every handshake check when it is sent again, so a handshake
/// alone replaces nothing: the car's next frame shows which session it is on and ends the others.
/// Until then every packet goes out on all of them; only the car can read one.
#[derive(Default)]
pub(crate) struct Link(Vec<Session>);

impl Link {
    /// Adds the session of a handshake. Returns what to send back: the reply, and then `greeting`,
    /// so that the car has its session keys first. Nothing for a copy of one already answered.
    pub(crate) fn accept(
        &mut self,
        device_id: &[u8; 8],
        handshake: Handshake,
        from: SocketAddr,
        greeting: &Packet,
    ) -> Vec<Datagram> {
        let init_e_pub = handshake.init_e_pub;
        if self.0.iter().any(|s| s.init_e_pub == init_e_pub) {
            return Vec::new();
        }
        if self.0.len() == MAX_CAR_SESSIONS {
            // Not the first, which the car may have spoken on.
            self.0.remove(1);
        }
        let mut session = Session {
            init_e_pub,
            noise: handshake.noise,
            addr: from,
        };
        let mut wire = vec![0u8; 1 + HandshakeResp::WIRE_LEN];
        let reply = encode_udp_handshake_resp(&handshake.resp, &mut wire)
            .ok()
            .map(|_| (from, wire));
        // Only on this session: a replayed handshake must not cost the car data.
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

    /// The car's `HandshakeInit` with this ephemeral key, as the relay has checked it, and what the
    /// car needs for the reply.
    fn handshake(ephemeral: u8) -> (Handshake, InitiatorState) {
        let relay_pub = x25519_public_from_secret(&RELAY_PRIV);
        let (init, state) = initiator_start([0x22; 32], [ephemeral; 32], relay_pub).unwrap();
        let mut wire = [0; HandshakeInit::WIRE_LEN];
        init.encode(&mut wire).unwrap();
        (Handshake::check(RELAY_PRIV, &wire).unwrap(), state)
    }

    /// The car's `HandshakeInit` with this ephemeral key arrives from `from`. Returns the car's side
    /// of the session, unless the relay sends nothing back.
    fn connect(link: &mut Link, ephemeral: u8, from: SocketAddr) -> Option<NoiseSession> {
        let (handshake, state) = handshake(ephemeral);
        let sent = link.accept(&CAR, handshake, from, &GREETING);
        if sent.is_empty() {
            return None;
        }
        let [(to, reply), greeting] = &sent[..] else {
            panic!("{} datagrams", sent.len());
        };
        assert_eq!(*to, from);
        let resp = HandshakeResp::decode(&reply[1..]).unwrap();
        let mut noise = initiator_finish(state, &resp, 0).unwrap();
        assert_eq!(read(&mut noise, greeting), Some(GREETING));
        Some(noise)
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
        assert_eq!(first.init_e_pub, again.init_e_pub);
        assert_ne!(first.resp.e_pub, again.resp.e_pub);
    }

    #[test]
    fn a_copy_of_a_handshake_is_not_answered_and_changes_nothing() {
        let mut link = Link::default();
        assert!(link.seal(&CAR, &GREETING).is_empty());
        let handshakes = 1..=MAX_CAR_SESSIONS as u8;
        for ephemeral in handshakes.clone() {
            assert!(connect(&mut link, ephemeral, addr(1)).is_some());
        }
        for ephemeral in handshakes {
            assert!(connect(&mut link, ephemeral, addr(2)).is_none());
        }
        let sent = link.seal(&CAR, &GREETING);
        let to: Vec<_> = sent.iter().map(|d| d.0).collect();
        assert_eq!(to, [addr(1); MAX_CAR_SESSIONS]);
    }

    /// Anyone who recorded the car's handshakes can send them all again.
    #[test]
    fn replayed_handshakes_push_out_neither_the_session_in_use_nor_a_new_one() {
        for reconnects in [false, true] {
            let mut link = Link::default();
            let mut car = connect(&mut link, 100, addr(1)).unwrap();
            assert!(is_heard(&mut link, &mut car, addr(1)));
            for ephemeral in 1..=10 {
                connect(&mut link, ephemeral, addr(9)).unwrap();
            }
            if reconnects {
                car = connect(&mut link, 101, addr(1)).unwrap();
                for ephemeral in 11..=12 {
                    connect(&mut link, ephemeral, addr(9)).unwrap();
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
