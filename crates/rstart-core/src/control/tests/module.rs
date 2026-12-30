//! The whole [`Controller`], with a relay at the other end of its modem.

use rstart_proto::{
    x25519_public_from_secret, AuthenticatedCommand, Command, OtaBoard, Packet,
    SignedCommandPayload,
};

use super::relay_link::{Network, TestModem, DEVICE_ID, DEVICE_PRIV, RELAY_PRIV};
use super::updates::{
    chunk, command_key, image_key, manifest, spoiled_chunk, Air, Mac, Slots, TestRadio, TestSlots,
    MAC_PRIV, RUNNING_VERSION,
};
use super::*;
use crate::testing;
use crate::{CanProfileConfig, NtcConfig, OtaState, PersistedFuel};

/// What the relay answers.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Answers {
    /// Everything, and it stores what it acknowledges.
    All,
    /// Its disk is full: it acknowledges nothing, and answers the rest.
    NoAcks,
    Nothing,
}

/// The relay behind the [`Network`].
pub(super) struct AnsweringRelay {
    network: Rc<Network>,
    pub(super) answers: Answers,
    /// The image reaches the car with wrong bytes.
    pub(super) spoils_image: bool,
    /// What it has stored of the car's log.
    log: testing::Relay,
    /// How many of the packets of this boot it has seen.
    seen: usize,
}

impl AnsweringRelay {
    /// Answers at once whatever the module sends.
    async fn run(&mut self, world: &World) {
        loop {
            let next = self.network.relay.borrow().received.get(self.seen).copied();
            let Some(packet) = next else {
                yield_now().await;
                continue;
            };
            self.seen += 1;
            if let Some(answer) = self.answer_to(&packet, world) {
                self.network.relay.borrow_mut().send(&answer);
            }
        }
    }

    fn answer_to(&mut self, packet: &Packet, world: &World) -> Option<Packet> {
        match packet {
            _ if self.answers == Answers::Nothing => None,
            Packet::Keepalive { .. } => Some(Packet::TimeSync {
                unix_s: world.unix_s(),
            }),
            Packet::DistanceProbe => Some(Packet::DistanceSupported),
            Packet::OtaChunkReq(request) if self.spoils_image => Some(spoiled_chunk(*request)),
            Packet::OtaChunkReq(request) => Some(Packet::OtaChunkResp(chunk(*request))),
            _ if self.answers == Answers::NoAcks => None,
            Packet::TripPush(trip) => Some(Packet::TripAck {
                trip_id: trip.trip_id,
            }),
            Packet::IdlePush(run) if run.outcome != IdleOutcome::Running => Some(Packet::IdleAck {
                session_id: run.session_id,
            }),
            packet => self.log.handle(packet),
        }
    }
}

/// The main loop goes on after `next`, at once or after a rest.
pub(super) fn goes_on(next: &Next) -> bool {
    matches!(next, Next::Again | Next::Rest { .. })
}

pub(super) struct Module {
    pub(super) world: Handle,
    pub(super) network: Rc<Network>,
    pub(super) slots: Rc<Slots>,
    pub(super) air: Rc<Air>,
    pub(super) controller: Controller<TestBoard>,
    pub(super) relay: AnsweringRelay,
    /// The number of the last command.
    pub(super) counter: u64,
}

impl Module {
    /// A parked car whose fuel level is known from an earlier drive.
    pub(super) async fn new() -> Self {
        Self::with(|_| {}).await
    }

    pub(super) async fn with(change: impl FnOnce(&mut Settings)) -> Self {
        Self::with_state(|_| {}, change).await
    }

    /// The last boot has saved the state that `edit` makes.
    pub(super) async fn with_state(
        edit: impl FnOnce(&mut PersistentState),
        change: impl FnOnce(&mut Settings),
    ) -> Self {
        let world = new_world();
        let mut state = PersistentState {
            alert_epoch: 1,
            cached_fuel: Some(PersistedFuel {
                fuel_pct_x2: FUEL_PCT_X2,
                unix_s: BEGIN_UNIX_S - 3_600,
            }),
            ..PersistentState::default()
        };
        edit(&mut state);
        sec_store(&world).save(&state).await.unwrap();
        Self::boot(world, BootRecord::Confirmed, change).await
    }

    pub(super) async fn boot(
        world: Handle,
        record: BootRecord,
        change: impl FnOnce(&mut Settings),
    ) -> Self {
        let (network, air) = (Network::new(&world), Air::new(&world));
        let slots = Rc::<Slots>::default();
        let mut settings = Settings {
            version: RUNNING_VERSION,
            board: OtaBoard::LilyGo,
            ota_key: image_key().verifying_key(),
            client_key: command_key().verifying_key(),
            ble_client_pub: x25519_public_from_secret(&MAC_PRIV),
            ignition: IgnitionConfig::default_config(),
            can: CanProfileConfig::default_config(),
            ntc: NtcConfig::default_config(),
            state_range: SEC_STORE,
            log_ranges: LOG,
            gnss_timeout_ms: 30_000,
            keepalive_active_ms: 60_000,
            slept_s: None,
            reduced: false,
            has_cabin_sensor: true,
            parked_rest: false,
        };
        change(&mut settings);
        world.fed_at_ms.set(world.now_ms());
        let controller = Controller::boot(BootParts {
            drivers: drivers(&world),
            modem: TestModem(network.clone()),
            keys: LinkKeys {
                device_id: DEVICE_ID,
                device_priv: DEVICE_PRIV,
                relay_pub: x25519_public_from_secret(&RELAY_PRIV),
            },
            radio: TestRadio(air.clone()),
            slots: TestSlots {
                world: world.clone(),
                slots: slots.clone(),
                record,
            },
            flash: TestFlash(world.clone()),
            rng: MockRng(0),
            settings,
        })
        .await;
        Self {
            counter: controller.saves.state().cmd_counter,
            relay: AnsweringRelay {
                network: network.clone(),
                answers: Answers::All,
                spoils_image: false,
                log: testing::Relay::default(),
                seen: 0,
            },
            world,
            network,
            slots,
            air,
            controller,
        }
    }

    /// No data is left this month.
    pub(super) fn use_up_data(&mut self) {
        let (now_ms, budget) = (self.world.now_ms(), &mut self.controller.link.budget);
        while !budget.over_cap(now_ms) {
            budget.record_datagram(now_ms, 1_000_000);
        }
    }

    /// Everything but the flash is gone.
    pub(super) async fn reboot(self) -> Self {
        self.reboot_with(|_| {}).await
    }

    pub(super) async fn reboot_with(self, change: impl FnOnce(&mut Settings)) -> Self {
        let world = Handle::default();
        world.boot_unix_s.set(self.world.unix_s());
        world.vbat_mv.set(self.world.vbat_mv.get());
        world.flash.replace(self.world.flash.take());
        let mut module = Self::boot(world, BootRecord::Confirmed, change).await;
        module.relay.log = self.relay.log;
        module
    }

    /// One pass, and the wait or the rest before the next.
    pub(super) async fn pass(&mut self) -> Next {
        let network = self.network.clone();
        let pass = async {
            let next = self.controller.pass().await;
            match next {
                Next::Again => self.controller.car.idle().await,
                Next::Rest { max_ms } => {
                    let world = &self.world;
                    world.rest(max_ms, || network.has_datagram()).await;
                }
                Next::Restart(_) | Next::Sleep { .. } => {}
            }
            next
        };
        match select(pass, self.relay.run(&self.world)).await {
            Either::First(next) => next,
            Either::Second(()) => unreachable!(),
        }
    }

    pub(super) async fn run(&mut self, ms: u64) {
        let end_ms = self.world.now_ms() + ms;
        while self.world.now_ms() < end_ms {
            assert!(goes_on(&self.pass().await));
        }
    }

    /// Passes a second apart, for a car in which nothing happens. Quicker than [`Self::run`].
    pub(super) async fn rest(&mut self, ms: u64) {
        let end_ms = self.world.now_ms() + ms;
        while self.world.now_ms() < end_ms {
            assert_eq!(self.pass().await, Next::Again);
            self.world.clock.advance(1_000);
        }
    }

    /// Goes on until the module restarts or sleeps, but no longer than `max_ms`.
    pub(super) async fn run_to_end(&mut self, max_ms: u64) -> Next {
        let end_ms = self.world.now_ms() + max_ms;
        loop {
            let next = self.pass().await;
            if !goes_on(&next) {
                return next;
            }
            assert!(self.world.now_ms() < end_ms, "the module goes on");
        }
    }

    /// Goes on until `done`, which must not take longer than 5 minutes.
    pub(super) async fn run_until(&mut self, done: impl Fn(&Self) -> bool) {
        let end_ms = self.world.now_ms() + 300_000;
        while !done(self) {
            assert!(self.world.now_ms() < end_ms, "waited in vain");
            assert!(goes_on(&self.pass().await));
        }
    }

    /// The main loop finds something to tell the owner.
    pub(super) async fn raise(&mut self, alert: AlertEvent) {
        self.controller.raise(alert).await;
    }

    /// The relay sends `packet`.
    pub(super) fn send(&self, packet: &Packet) {
        self.network.relay.borrow_mut().send(packet);
    }

    /// How many packets the relay has received that are `wanted`.
    pub(super) fn count(&self, wanted: impl Fn(&Packet) -> bool) -> usize {
        let relay = self.network.relay.borrow();
        relay.received.iter().filter(|p| wanted(p)).count()
    }

    /// Every alert that the relay has received since this boot, repeated ones too.
    pub(super) fn alerts(&self) -> Vec<AlertEvent> {
        let relay = self.network.relay.borrow();
        let alerts = relay.received.iter().filter_map(|packet| match packet {
            Packet::AlertPush { alert, .. } => Some(*alert),
            _ => None,
        });
        alerts.collect()
    }

    /// Every record that the relay has received since this boot, repeated ones too.
    pub(super) fn records(&self) -> Vec<LogBody> {
        let relay = self.network.relay.borrow();
        let chunks = relay.received.iter().filter_map(|packet| match packet {
            Packet::LogPush(chunk) => Some(chunk),
            _ => None,
        });
        chunks
            .flat_map(|chunk| chunk.records().map(|record| record.body))
            .collect()
    }

    /// Goes on until the relay receives the next packet that is `wanted`.
    pub(super) async fn next_packet(&mut self, wanted: impl Fn(&Packet) -> bool) -> Packet {
        let network = self.network.clone();
        let from = network.relay.borrow().received.len();
        let find = || {
            let relay = network.relay.borrow();
            relay.received[from..].iter().find(|p| wanted(p)).copied()
        };
        self.run_until(|_| find().is_some()).await;
        find().unwrap()
    }

    /// The app sends a command through the relay. Returns the answer.
    pub(super) async fn command(&mut self, command: Command) -> CommandOutcome {
        let signed = self.sign(command).await;
        // Meanwhile the module finds out whether the car's bus is quiet.
        self.run(500).await;
        self.execute(signed).await
    }

    /// The app signs the challenge of the module.
    pub(super) async fn sign(&mut self, command: Command) -> AuthenticatedCommand {
        if !self.controller.link.is_up() {
            self.run(TICK_MS).await;
        }
        self.send(&Packet::ChallengeReq { req_id: 1 });
        let answer = self.next_packet(|p| matches!(p, Packet::ChallengeResp { .. }));
        let Packet::ChallengeResp { nonce, .. } = answer.await else {
            unreachable!()
        };
        self.counter += 1;
        SignedCommandPayload {
            device_id: DEVICE_ID,
            challenge_nonce: nonce,
            monotonic_counter: self.counter,
            command,
        }
        .sign(&command_key())
    }

    pub(super) async fn execute(&mut self, cmd: AuthenticatedCommand) -> CommandOutcome {
        self.send(&Packet::CommandExec { req_id: 1, cmd });
        let answer = self.next_packet(|p| matches!(p, Packet::CommandResult { .. }));
        let Packet::CommandResult { outcome, .. } = answer.await else {
            unreachable!()
        };
        outcome
    }

    /// Starts the engine for `run_s` and goes on until it runs.
    pub(super) async fn start(&mut self, run_s: u16) {
        let outcome = self.command(Command::Start { run_s }).await;
        assert_eq!(outcome, CommandOutcome::Confirmed);
        self.run_until(Self::is_running).await;
    }

    pub(super) fn ignition(&self) -> IgnitionState {
        self.controller.car.state.supervisor.state()
    }

    pub(super) fn is_running(&self) -> bool {
        matches!(self.ignition(), IgnitionState::RemoteRunning { .. })
    }

    /// The whole image comes over the relay. An alert that the relay does not acknowledge holds
    /// back the restart.
    pub(super) async fn stage_update(&mut self) {
        self.relay.answers = Answers::NoAcks;
        self.raise(AlertEvent::RemoteStartExpired).await;
        self.run(updates::SETTLE_MS).await;
        let begin = Command::OtaBegin(manifest());
        assert_eq!(self.command(begin).await, CommandOutcome::Confirmed);
        let is_staged = |state| matches!(state, OtaState::Staged { .. });
        self.run_until(|module| is_staged(module.controller.updates.ota.state()))
            .await;
    }

    /// An update over Bluetooth begins. The module's first request waits for the Mac.
    pub(super) async fn begin_bluetooth_update(&mut self) -> Mac {
        self.run(updates::SETTLE_MS).await;
        let outcome = self.command(Command::EnableBleOta).await;
        assert_eq!(outcome, CommandOutcome::Confirmed);
        self.run(100).await;
        let session = Mac::connect(&self.air);
        self.run(100).await;
        let mut mac = Mac::connected(&self.air, session);
        let cmd = self.sign(Command::OtaBegin(manifest())).await;
        mac.send(&Packet::CommandExec { req_id: 1, cmd });
        self.run(100).await;
        assert!(matches!(mac.receive(), Packet::CommandResult { .. }));
        mac
    }

    /// The owner drives on the key for `ms`, and parks.
    pub(super) async fn drive(&mut self, speed_kmh: u8, ms: u64) {
        let world = self.world.clone();
        world.begin_drive(speed_kmh);
        for _ in 0..ms / World::KEY_ON_EVERY_MS {
            world.send_key_on();
            self.run(World::KEY_ON_EVERY_MS).await;
        }
        assert!(self.ignition().is_driving_key());
        world.end_drive();
        self.run_until(|module| module.ignition() == IgnitionState::Parked)
            .await;
    }
}
