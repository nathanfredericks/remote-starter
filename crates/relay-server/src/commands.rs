//! Commands to a car: the challenge that each one needs, and the signed command itself, which goes
//! out again until its result comes.

use std::collections::HashMap;

use rstart_proto::{AuthenticatedCommand, CommandOutcome, Packet, TelemetrySnapshot};
use tokio::sync::oneshot;
use tokio::time::{sleep, sleep_until, timeout_at, Instant};

use crate::cars::Cars;
use crate::link::Datagram;
use crate::RelayHandle;

/// A signed command goes out this many times, spread over its TTL, until its result comes.
const COMMAND_SENDS: u32 = 4;

type Nonce = [u8; 16];
type CommandAnswer = (CommandOutcome, TelemetrySnapshot);

/// Result returned to a client for a command execution request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayCommandResult {
    /// Vehicle executed or refused the command and returned a fresh telemetry snapshot.
    Completed {
        /// Command execution outcome reported by the vehicle controller.
        outcome: CommandOutcome,
        /// Fresh vehicle telemetry snapshot captured after command handling.
        snapshot: TelemetrySnapshot,
    },
    /// No challenge came back within the hold, a newer request replaced this one, or the
    /// signed command got no result within the TTL. The command is never queued.
    TimeoutUnknown,
}

struct PendingChallenge {
    req_id: u32,
    tx: oneshot::Sender<Nonce>,
}

/// Who waits for an answer from one car.
#[derive(Default)]
pub(crate) struct Waiting {
    /// The car keeps one nonce, so a newer request takes this one's place, which ends its wait.
    challenge: Option<PendingChallenge>,
    /// Where the result of each command sent to this car goes, by request id.
    commands: HashMap<u32, oneshot::Sender<CommandAnswer>>,
    /// The request id of the last command sent to this car.
    newest_command: Option<u32>,
}

impl Waiting {
    /// Hands the nonce to the challenge request, if that still waits for this one.
    pub(crate) fn challenge_answered(&mut self, req_id: u32, nonce: Nonce) {
        if let Some(waiting) = self.challenge.take_if(|c| c.req_id == req_id) {
            let _ = waiting.tx.send(nonce);
        }
    }

    /// Hands the result of a command to whoever sent it, if they still wait.
    pub(crate) fn command_answered(
        &mut self,
        req_id: u32,
        outcome: CommandOutcome,
        snapshot: TelemetrySnapshot,
    ) {
        if let Some(waiting) = self.commands.remove(&req_id) {
            let _ = waiting.send((outcome, snapshot));
        }
    }
}

impl Cars {
    /// Makes a new challenge request the one that counts for this car.
    fn new_challenge(&mut self, device_id: [u8; 8]) -> Option<(u32, oneshot::Receiver<Nonce>)> {
        let req_id = self.next_req_id();
        let car = self.get_mut(&device_id)?;
        let (tx, rx) = oneshot::channel();
        car.waiting.challenge = Some(PendingChallenge { req_id, tx });
        Some((req_id, rx))
    }

    /// Replaces the challenge request `old` with a new one. `None` when `old` no longer waits:
    /// it has its answer, or a newer request took its place.
    fn renew_challenge(
        &mut self,
        device_id: [u8; 8],
        old: u32,
    ) -> Option<(u32, oneshot::Receiver<Nonce>)> {
        let waiting = self.get(&device_id)?.waiting.challenge.as_ref()?;
        if waiting.req_id != old {
            return None;
        }
        self.new_challenge(device_id)
    }

    /// Makes `exec` the newest command of this car and encrypts it. `None` for a request id that
    /// already waits: the second must not displace the first.
    fn start_command(
        &mut self,
        device_id: [u8; 8],
        req_id: u32,
        exec: &Packet,
    ) -> Option<(oneshot::Receiver<CommandAnswer>, Vec<Datagram>)> {
        let car = self.get_mut(&device_id)?;
        let waiting = &mut car.waiting;
        // Drops the commands nobody waits for any more: the time ran out or the app hung up.
        waiting.commands.retain(|_, tx| !tx.is_closed());
        if waiting.commands.contains_key(&req_id) {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        waiting.commands.insert(req_id, tx);
        waiting.newest_command = Some(req_id);
        Some((rx, car.link.seal(&device_id, exec)))
    }

    /// Encrypts the same command once more, unless a newer one has begun. The car remembers the
    /// outcome of its last command only: it would refuse this one, although it ran it.
    fn repeat_command(&mut self, device_id: [u8; 8], req_id: u32, exec: &Packet) -> Vec<Datagram> {
        match self.get_mut(&device_id) {
            Some(car) if car.waiting.newest_command == Some(req_id) => {
                car.link.seal(&device_id, exec)
            }
            _ => Vec::new(),
        }
    }
}

impl RelayHandle {
    /// Executes a 1-RTT challenge-response command against `device_id`.
    ///
    /// The `signer` closure receives the vehicle's single-use 16-byte challenge nonce and
    /// returns the client-signed [`AuthenticatedCommand`]. The relay never holds the client key.
    /// The challenge waits up to `challenge_hold` for a car that is off LTE; the signed command
    /// then gets the plain `command_ttl` and is never queued. Otherwise returns
    /// [`RelayCommandResult::TimeoutUnknown`].
    pub async fn execute_command<F>(&self, device_id: [u8; 8], signer: F) -> RelayCommandResult
    where
        F: FnOnce([u8; 16]) -> AuthenticatedCommand,
    {
        let Some((req_id, nonce)) = self.request_challenge(device_id).await else {
            return RelayCommandResult::TimeoutUnknown;
        };
        let signed_cmd = signer(nonce);
        self.execute_signed_command(device_id, req_id, signed_cmd)
            .await
    }

    /// Gets a challenge nonce from `device_id`. Returns `Some((req_id, nonce))`, or `None` if
    /// `challenge_hold` ran out or a newer request for the same car replaced this one.
    ///
    /// Sends `ChallengeReq` and waits for the nonce. With no session, waits for the car's next
    /// handshake. If no reply comes, asks again after a third of `command_ttl`, then every
    /// `command_ttl`; after such a repeat also at once when the car is heard again. The car keeps
    /// one nonce, so only the newest request counts, and only one challenge per car is held.
    pub async fn request_challenge(&self, device_id: [u8; 8]) -> Option<(u32, [u8; 16])> {
        let (mut activity, (mut req_id, mut nonce)) = {
            let mut st = self.state.write().await;
            let request = st.cars.new_challenge(device_id)?;
            let activity = st.cars.get(&device_id)?.activity.subscribe();
            (activity, request)
        };
        let hold_deadline = Instant::now() + self.config.challenge_hold;
        let mut repeated = false;
        // A lost datagram is made up for soon. After that a slow answer gets its full time.
        let mut answer_time = self.config.command_ttl / 3;
        loop {
            // Mark before sending, so a datagram that lands after it is not missed.
            activity.borrow_and_update();
            let sent = self
                .send_packet_to_device(device_id, &Packet::ChallengeReq { req_id })
                .await;
            // A new request makes the answer to this one worthless. So a sign of life brings one
            // early only when this one probably did not reach the car.
            let probably_lost = repeated || !sent;
            tokio::select! {
                biased;
                answer = &mut nonce => return Some((req_id, answer.ok()?)),
                _ = sleep_until(hold_deadline) => return None,
                heard = activity.changed(), if probably_lost => {
                    heard.ok()?;
                    repeated = false;
                }
                _ = sleep(answer_time) => repeated = true,
            }
            answer_time = self.config.command_ttl;
            let renewed = {
                let mut st = self.state.write().await;
                st.cars.renew_challenge(device_id, req_id)
            };
            let Some(renewed) = renewed else {
                return Some((req_id, nonce.await.ok()?));
            };
            (req_id, nonce) = renewed;
        }
    }

    /// Sends a pre-signed [`AuthenticatedCommand`] (signed by the client) within the configured TTL
    /// and awaits `CommandResult`. The relay never holds the client private key. This step is
    /// never held: a car that is offline gets [`RelayCommandResult::TimeoutUnknown`] at once.
    ///
    /// Either datagram may get lost, so the command is repeated until its result comes. The car
    /// runs it once and answers a repeat with the outcome of the first time. A newer command ends
    /// the repeats.
    pub async fn execute_signed_command(
        &self,
        device_id: [u8; 8],
        req_id: u32,
        cmd: AuthenticatedCommand,
    ) -> RelayCommandResult {
        let exec = Packet::CommandExec { req_id, cmd };
        let started = {
            let mut st = self.state.write().await;
            st.cars.start_command(device_id, req_id, &exec)
        };
        let Some((mut result, first)) = started else {
            return RelayCommandResult::TimeoutUnknown;
        };
        let ttl = self.config.command_ttl;
        let deadline = Instant::now() + ttl;
        if !self.send_datagrams(first).await {
            return RelayCommandResult::TimeoutUnknown;
        }

        loop {
            let next_send = Instant::now() + ttl / COMMAND_SENDS;
            match timeout_at(next_send.min(deadline), &mut result).await {
                Ok(Ok((outcome, snapshot))) => {
                    return RelayCommandResult::Completed { outcome, snapshot };
                }
                Err(_) if Instant::now() < deadline => {
                    let again = {
                        let mut st = self.state.write().await;
                        st.cars.repeat_command(device_id, req_id, &exec)
                    };
                    self.send_datagrams(again).await;
                }
                _ => return RelayCommandResult::TimeoutUnknown,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Handshake;
    use crate::{spawn_relay, RelayConfig};
    use rstart_proto::{initiator_start, x25519_public_from_secret};
    use std::time::Duration;

    const CAR: [u8; 8] = [7; 8];
    const RELAY_PRIV: [u8; 32] = [0x11; 32];
    /// For these tests one packet is as good as another.
    const EXEC: Packet = Packet::DistanceProbe;

    /// One car, with a session.
    fn connected() -> Cars {
        let relay_pub = x25519_public_from_secret(&RELAY_PRIV);
        let (init, _) = initiator_start([0x22; 32], [0x33; 32], relay_pub).unwrap();
        let proven = Handshake::check(&RELAY_PRIV, &relay_pub, &init).unwrap();
        let handshake = Handshake::answer(&proven).unwrap();
        let mut cars = Cars::default();
        cars.register(CAR, proven.is_pub(), 1);
        let link = &mut cars.get_mut(&CAR).unwrap().link;
        link.accept(&CAR, handshake, ([127, 0, 0, 1], 9).into(), &EXEC);
        cars
    }

    #[test]
    fn a_command_is_encrypted_again_only_until_a_newer_one_begins() {
        let mut cars = connected();
        let (_older, first) = cars.start_command(CAR, 1, &EXEC).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(cars.repeat_command(CAR, 1, &EXEC).len(), 1);

        let (_newer, first) = cars.start_command(CAR, 2, &EXEC).unwrap();
        assert_eq!(first.len(), 1);
        // The same request once more does not make it the newest again.
        assert!(cars.start_command(CAR, 1, &EXEC).is_none());
        assert!(cars.repeat_command(CAR, 1, &EXEC).is_empty());
        assert_eq!(cars.repeat_command(CAR, 2, &EXEC).len(), 1);
    }

    /// A challenge is asked for again with the state unlocked in between, so its answer or a newer
    /// request can come first.
    #[test]
    fn only_a_challenge_that_still_waits_is_renewed() {
        let mut cars = connected();
        let (older, _) = cars.new_challenge(CAR).unwrap();
        let (newer, _) = cars.new_challenge(CAR).unwrap();
        assert!(cars.renew_challenge(CAR, older).is_none());
        let (renewed, mut nonce) = cars.renew_challenge(CAR, newer).unwrap();

        let waiting = &mut cars.get_mut(&CAR).unwrap().waiting;
        waiting.challenge_answered(newer, [1; 16]);
        waiting.challenge_answered(renewed, [2; 16]);
        assert_eq!(nonce.try_recv(), Ok([2; 16]));
        assert!(cars.renew_challenge(CAR, renewed).is_none());
    }

    /// The app would show the late result of one command, such as a start, as that of the next.
    #[test]
    fn a_result_that_nobody_waits_for_does_not_count_for_another_command() {
        let (outcome, snapshot) = (CommandOutcome::Confirmed, TelemetrySnapshot::default());
        let mut cars = connected();
        // Its time ran out.
        drop(cars.start_command(CAR, 1, &EXEC).unwrap());
        let (mut result, _) = cars.start_command(CAR, 2, &EXEC).unwrap();
        let waiting = &mut cars.get_mut(&CAR).unwrap().waiting;
        waiting.command_answered(1, outcome, snapshot);
        assert!(result.try_recv().is_err());
        waiting.command_answered(2, outcome, snapshot);
        assert_eq!(result.try_recv(), Ok((outcome, snapshot)));
    }

    /// A relay whose only car has no session.
    async fn start() -> RelayHandle {
        let cfg = RelayConfig::new(RELAY_PRIV);
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay.register_device(CAR, [9; 32]).await;
        relay
    }

    /// Returns when every task waits. Needs a paused clock, which moves on only then.
    async fn all_wait() {
        sleep(Duration::from_millis(1)).await;
    }

    /// The state goes to those who wait for it in the order in which they came.
    #[tokio::test(start_paused = true)]
    async fn an_answer_counts_that_is_taken_in_just_before_the_challenge_is_renewed() {
        let relay = start().await;
        let r = relay.clone();
        let challenge = tokio::spawn(async move { r.request_challenge(CAR).await });
        all_wait().await;

        let reader = relay.state.read().await;
        let r = relay.clone();
        let (req_id, nonce) = (1, [7; 16]);
        let answer = Packet::ChallengeResp { req_id, nonce };
        tokio::spawn(async move { r.receive(CAR, answer).await });
        all_wait().await;
        // The challenge is due again.
        sleep(relay.config.command_ttl).await;
        drop(reader);
        assert_eq!(challenge.await.unwrap(), Some((req_id, nonce)));
        relay.shutdown().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_of_life_counts_that_comes_while_the_challenge_waits_to_go_out() {
        let relay = start().await;
        let reader = relay.state.read().await;
        let r = relay.clone();
        tokio::spawn(async move { r.request_challenge(CAR).await });
        all_wait().await;
        // Its turn comes after the request is made and before it is sent.
        let r = relay.clone();
        tokio::spawn(async move { r.note_activity(CAR).await });
        all_wait().await;
        drop(reader);
        all_wait().await;

        let st = relay.state.read().await;
        let challenge = &st.cars.get(&CAR).unwrap().waiting.challenge;
        assert_eq!(challenge.as_ref().unwrap().req_id, 2, "asked again at once");
        drop(st);
        relay.shutdown().await;
    }
}
