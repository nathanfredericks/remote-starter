//! The [`RelayLink`] with a fake modem, which has a relay at its other end.

use rstart_proto::{
    decode_udp_transport, encode_udp_handshake_resp, encode_udp_transport, responder_accept,
    x25519_public_from_secret, HandshakeInit, NoiseSession, Packet, UDP_FRAME_HANDSHAKE_INIT,
};

use super::*;
use crate::inputs::HANDSHAKE_PAUSE_MS;

pub(super) const DEVICE_ID: [u8; 8] = [1; 8];
pub(super) const DEVICE_PRIV: [u8; 32] = [6; 32];
pub(super) const RELAY_PRIV: [u8; 32] = [5; 32];
const HANG_MS: u64 = 60_000;
const RECEIVE_EVERY_MS: u64 = 250;
const FIRST_WAIT_MS: u64 = 30_000;
const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;
const IP_UDP_BYTES: usize = 28;
/// The interval of a keepalive that is due only because it must go at once.
const NEVER_MS: u64 = u64::MAX;

#[derive(Default)]
pub(super) struct Relay {
    session: Option<NoiseSession>,
    /// The key that each handshake of the car was made with.
    pub(super) car_keys: Vec<[u8; 32]>,
    pub(super) received: Vec<Packet>,
    pub(super) to_car: VecDeque<Vec<u8>>,
}

impl Relay {
    fn take(&mut self, now_ms: u64, datagram: &[u8]) {
        if datagram[0] == UDP_FRAME_HANDSHAKE_INIT {
            let init = HandshakeInit::decode(&datagram[1..]).unwrap();
            let (reply, car_pub, session) =
                responder_accept(RELAY_PRIV, [8; 32], &init, now_ms).unwrap();
            assert_eq!(car_pub, x25519_public_from_secret(&DEVICE_PRIV));
            let mut wire = [0; 128];
            let len = encode_udp_handshake_resp(&reply, &mut wire).unwrap();
            self.session = Some(session);
            self.car_keys.push(init.e_pub);
            self.to_car.push_back(wire[..len].to_vec());
        } else {
            let session = self.session.as_mut().unwrap();
            let packet = decode_udp_transport(&DEVICE_ID, session, datagram, &mut [0; 1_024]);
            self.received.push(packet.unwrap());
        }
    }

    pub(super) fn send(&mut self, packet: &Packet) {
        let (session, mut wire) = (self.session.as_mut().unwrap(), [0; 1_024]);
        let len = encode_udp_transport(&DEVICE_ID, session, packet, &mut [0; 1_024], &mut wire);
        self.to_car.push_back(wire[..len.unwrap()].to_vec());
    }
}

#[derive(Default)]
pub(super) struct Network {
    clock: TestClock,
    /// The next call of this method hangs, and then fails.
    pub(super) hangs: Cell<Option<&'static str>>,
    calls: RefCell<Vec<(u64, &'static str)>>,
    /// The connection is gone, and the modem said so while the processor slept.
    pub(super) is_lost: Cell<bool>,
    /// The processor has slept since the driver last knew that the connection is there.
    has_slept: Cell<bool>,
    /// Out of reach: nothing works, but the modem can be switched off.
    pub(super) out_of_reach: Cell<bool>,
    no_sim: Cell<bool>,
    power_on_ms: Cell<u64>,
    /// How long the modem takes to stop before a restart.
    pub(super) stop_ms: Cell<u64>,
    /// How long the modem looks for satellites.
    pub(super) fix_ms: Cell<u64>,
    /// The time that the satellites tell.
    pub(super) fix_unix_s: Cell<Option<u32>>,
    /// The link costs nothing, as Wi-Fi does.
    pub(super) free: Cell<bool>,
    max_keepalive_ms: Cell<Option<u64>>,
    pub(super) better_link: Cell<bool>,
    /// Wi-Fi has come up, and the link was not told yet.
    pub(super) link_up: Cell<bool>,
    pub(super) wifi_on: Cell<bool>,
    /// Nothing gets through with Wi-Fi off.
    pub(super) wifi_only: Cell<bool>,
    /// What the modem was told about each handshake.
    sessions: RefCell<Vec<bool>>,
    /// The size of every datagram that got through, in both directions.
    datagrams: RefCell<Vec<usize>>,
    pub(super) relay: RefCell<Relay>,
}

impl Network {
    pub(super) fn new(world: &World) -> Rc<Self> {
        Rc::new(Self {
            clock: world.clock.clone(),
            ..Self::default()
        })
    }

    /// The modem's notice of a datagram reaches the module.
    pub(super) fn has_datagram(&self) -> bool {
        !self.out_of_reach.get() && !self.is_lost.get() && !self.relay.borrow().to_car.is_empty()
    }

    pub(super) fn calls_of(&self, method: &str) -> Vec<u64> {
        let calls = self.calls.borrow();
        let same = calls.iter().filter(|(_, called)| *called == method);
        same.map(|(at_ms, _)| *at_ms).collect()
    }
}

pub(super) struct TestModem(pub(super) Rc<Network>);

impl TestModem {
    async fn call(&self, method: &'static str) -> Result<(), HalError> {
        let network = &self.0;
        let now_ms = network.clock.now_ms();
        network.calls.borrow_mut().push((now_ms, method));
        if network.hangs.get() != Some(method) {
            return Ok(());
        }
        network.hangs.set(None);
        network.clock.sleep_ms(HANG_MS).await;
        Err(HalError::Timeout)
    }

    async fn call_in_reach(&self, method: &'static str) -> Result<(), HalError> {
        self.call(method).await?;
        let off = self.0.wifi_only.get() && !self.0.wifi_on.get();
        if off || self.0.out_of_reach.get() {
            return Err(HalError::ModemError);
        }
        Ok(())
    }
}

impl CellularModem for TestModem {
    async fn power_on(&mut self) -> Result<(), HalError> {
        let on = self.call_in_reach("power_on").await;
        self.0.is_lost.set(false);
        self.0.clock.sleep_ms(self.0.power_on_ms.get()).await;
        on
    }

    async fn power_off(&mut self) -> Result<(), HalError> {
        self.call("power_off").await
    }

    async fn cut_supply(&mut self) -> Result<(), HalError> {
        self.call("cut_supply").await
    }

    async fn before_restart(&mut self) {
        let _ = self.call("before_restart").await;
        self.0.clock.sleep_ms(self.0.stop_ms.get()).await;
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        self.call_in_reach("udp_send").await?;
        self.0.datagrams.borrow_mut().push(data.len());
        self.0.relay.borrow_mut().take(self.0.clock.now_ms(), data);
        Ok(())
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        self.call_in_reach("udp_recv").await?;
        if self.0.is_lost.get() {
            // Only a driver that knows of the sleep asks the modem for more than data.
            return match self.0.has_slept.get() {
                true => Err(HalError::ModemError),
                false => Ok(0),
            };
        }
        let Some(datagram) = self.0.relay.borrow_mut().to_car.pop_front() else {
            self.0.has_slept.set(false);
            return Ok(0);
        };
        self.0.datagrams.borrow_mut().push(datagram.len());
        buf[..datagram.len()].copy_from_slice(&datagram);
        Ok(datagram.len())
    }

    async fn acquire_gnss_fix(&mut self, _timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        self.call("acquire_gnss_fix").await?;
        self.0.clock.sleep_ms(self.0.fix_ms.get()).await;
        Ok(Some(GnssFix {
            lat_e7: 449_000_000,
            lon_e7: -635_000_000,
            acc_m: 5,
            utc_unix_s: self.0.fix_unix_s.get(),
        }))
    }

    fn note_wake(&mut self) {
        self.0.has_slept.set(true);
    }

    fn no_sim(&self) -> bool {
        self.0.no_sim.get()
    }

    fn metered(&self) -> bool {
        !self.0.free.get()
    }

    async fn set_wifi(&mut self, on: bool) {
        let _ = self.call("set_wifi").await;
        self.0.wifi_on.set(on);
    }

    fn take_link_up(&mut self) -> bool {
        self.0.link_up.take()
    }

    fn note_session(&mut self, established: bool) {
        self.0.sessions.borrow_mut().push(established);
    }

    fn should_switch(&self) -> bool {
        self.0.better_link.get()
    }

    async fn release_cellular_data(&mut self) {
        let _ = self.call("release_cellular_data").await;
    }

    fn max_keepalive_ms(&self) -> Option<u64> {
        self.0.max_keepalive_ms.get()
    }
}

struct Module {
    world: Handle,
    car: Car<TestBoard>,
    network: Rc<Network>,
    link: RelayLink<TestBoard>,
    rng: MockRng,
}

impl Module {
    fn new((world, car): (Handle, Car<TestBoard>)) -> Self {
        let network = Network::new(&world);
        let keys = LinkKeys {
            device_id: DEVICE_ID,
            device_priv: DEVICE_PRIV,
            relay_pub: x25519_public_from_secret(&RELAY_PRIV),
        };
        let budget = DataBudgetGovernor::new(world.now_ms());
        Self {
            link: RelayLink::new(TestModem(network.clone()), keys, budget),
            world,
            car,
            network,
            rng: MockRng(0),
        }
    }

    async fn offline() -> Self {
        Self::new(parked_car().await)
    }

    async fn online() -> Self {
        let mut module = Self::offline().await;
        assert!(module.connect().await);
        module
    }

    /// Offline, with the engine running after a remote start.
    async fn in_a_remote_run() -> Self {
        let mut module = Self::offline().await;
        let accepted = start(&mut module.car, &module.world, 1).await;
        assert_eq!(accepted, CommandOutcome::Confirmed);
        run_until_remote_running(&mut module.car, &module.world).await;
        module
    }

    async fn end_run(&mut self) {
        self.car.stop().await;
        while self.car.outputs_busy() {
            run_for(&mut self.car, &self.world, TICK_MS).await;
        }
    }

    async fn connect(&mut self) -> bool {
        self.link.connect(&mut self.car, &mut self.rng).await
    }

    /// Asks for a session every second for `ms`. No tick runs between.
    async fn keep_connecting(&mut self, ms: u64) {
        for _ in 0..ms / 1_000 {
            self.connect().await;
            self.world.clock.advance(1_000);
        }
    }

    async fn receive(&mut self) -> Option<Packet> {
        self.link.receive(&mut self.car).await
    }

    async fn send(&mut self, packet: &Packet) -> Result<(), HalError> {
        self.link.send(&mut self.car, packet).await
    }

    async fn send_keepalive(&mut self) -> Result<(), HalError> {
        self.link.send_keepalive(&mut self.car, 12_600, 0).await
    }

    fn keepalive_due(&mut self, interval_ms: u64) -> bool {
        self.link.keepalive_due(&self.car, interval_ms)
    }

    /// Whether the link ends its session as a dead one.
    fn ends_session(&mut self, awaiting_ack: bool) -> bool {
        let was_up = self.link.is_up();
        self.link.end_dead_session(&self.car, awaiting_ack);
        was_up && !self.link.is_up()
    }

    /// Two keepalives that the relay had time to answer.
    async fn send_unanswered_keepalives(&mut self) {
        for _ in 0..2 {
            assert_eq!(self.send_keepalive().await, Ok(()));
            self.world.clock.advance(MINUTE_MS);
        }
    }

    /// The relay sends `packet`, and the car may look for it.
    fn answer(&self, packet: &Packet) {
        self.network.relay.borrow_mut().send(packet);
        self.world.clock.advance(RECEIVE_EVERY_MS);
    }
}

/// What the main loop asks of the link.
#[derive(Clone, Copy, Debug)]
enum Step {
    Connect,
    Send,
    Receive,
    TakeFix,
    BenchTest,
    SwitchBack,
    SwitchWifi,
    ShutDown,
}

impl Step {
    async fn run(self, module: &mut Module) {
        let car = &mut module.car;
        match self {
            Self::Connect => drop(module.link.connect(car, &mut module.rng).await),
            Self::Send => drop(module.link.send(car, &Packet::DistanceProbe).await),
            Self::Receive => drop(module.link.receive(car).await),
            Self::TakeFix => drop(module.link.take_fix(car, 30_000).await),
            Self::SwitchBack => module.link.switch_back(car).await,
            Self::SwitchWifi => module.link.set_wifi(car, true).await,
            Self::BenchTest => {
                let test = async |modem: &mut TestModem| modem.udp_recv(&mut [0; 8]).await;
                let _ = module.link.bench_modem(car, test).await;
            }
            Self::ShutDown => module.link.shut_down(car).await,
        }
    }
}

#[test]
fn no_call_of_the_modem_stops_the_tick() {
    let calls = [
        (Step::Connect, "power_on"),
        (Step::Connect, "udp_send"),
        (Step::Connect, "udp_recv"),
        (Step::Connect, "power_off"),
        (Step::Send, "udp_send"),
        (Step::Receive, "udp_recv"),
        (Step::TakeFix, "acquire_gnss_fix"),
        (Step::BenchTest, "udp_recv"),
        (Step::SwitchBack, "release_cellular_data"),
        (Step::SwitchWifi, "set_wifi"),
        (Step::ShutDown, "power_off"),
        (Step::ShutDown, "cut_supply"),
    ];
    block_on(async {
        for (step, method) in calls {
            let mut module = if matches!(step, Step::Connect) {
                Module::offline().await
            } else {
                Module::online().await
            };
            module.network.better_link.set(true);
            // Without a SIM the modem is switched off after the first attempt.
            module.network.no_sim.set(method == "power_off");
            module.network.out_of_reach.set(method == "power_off");
            module.network.hangs.set(Some(method));
            module.world.longest_unfed_ms.set(0);
            let began_ms = module.world.now_ms();
            step.run(&mut module).await;
            // Ends the last gap.
            module.car.tick().await;
            assert!(module.world.now_ms() - began_ms >= HANG_MS, "{method}");
            let gap_ms = module.world.longest_unfed_ms.get();
            assert!(gap_ms <= LONGEST_GAP_MS, "{step:?} {method}: {gap_ms} ms");
        }
    });
}

/// Each curve operation of a handshake holds the CPU, so the pedal is read only between them.
#[test]
fn a_brake_tap_between_two_curve_operations_ends_the_run() {
    const OPERATION_MS: u64 = 100;
    block_on(async {
        let mut module = Module::in_a_remote_run().await;
        let clock = module.world.clock.clone();
        let curve_operations = async {
            loop {
                clock.sleep_ms(HANDSHAKE_PAUSE_MS).await;
                clock.advance(OPERATION_MS);
            }
        };
        let pressed_ms = module.world.press_brake(0, 45);
        select(module.connect(), curve_operations).await;
        assert!(module.link.is_up());
        let killed_ms = module.world.killed_at_ms.get().expect("a KILL");
        assert!(killed_ms <= pressed_ms + KILL_WITHIN_MS);
    });
}

#[test]
fn packets_cross_both_ways_and_every_byte_is_counted() {
    block_on(async {
        let mut module = Module::online().await;
        assert_eq!(module.send(&Packet::DistanceProbe).await, Ok(()));
        let received = module.network.relay.borrow().received.clone();
        assert_eq!(received, [Packet::DistanceProbe]);
        module.answer(&Packet::DistanceSupported);
        assert_eq!(module.receive().await, Some(Packet::DistanceSupported));

        let datagrams = module.network.datagrams.borrow().clone();
        assert_eq!(datagrams.len(), 4);
        let bytes: usize = datagrams.iter().map(|len| len + IP_UDP_BYTES).sum();
        assert_eq!(module.link.budget.bytes_used(), bytes as u64);
    });
}

#[test]
fn a_link_that_costs_nothing_uses_none_of_the_data_budget() {
    block_on(async {
        let mut module = Module::offline().await;
        module.network.free.set(true);
        assert!(module.connect().await);
        assert_eq!(module.send(&Packet::DistanceProbe).await, Ok(()));
        module.answer(&Packet::DistanceSupported);
        assert!(module.receive().await.is_some());
        assert_eq!(module.link.budget.bytes_used(), 0);
    });
}

#[test]
fn without_a_session_nothing_is_sent_or_received() {
    block_on(async {
        let mut module = Module::offline().await;
        assert!(module.send(&Packet::DistanceProbe).await.is_err());
        assert_eq!(module.receive().await, None);
        assert!(!module.ends_session(false));
        assert!(module.network.calls.borrow().is_empty());
    });
}

#[test]
fn one_datagram_is_taken_every_250_ms() {
    block_on(async {
        let mut module = Module::online().await;
        for unix_s in 1..=3 {
            module.answer(&Packet::TimeSync { unix_s });
        }
        let mut received = Vec::new();
        let began_ms = module.world.now_ms();
        while module.world.now_ms() < began_ms + 1_000 {
            if let Some(packet) = module.receive().await {
                received.push((module.world.now_ms() - began_ms, packet));
            }
            module.world.clock.advance(TICK_MS);
        }
        let sync = |unix_s| Packet::TimeSync { unix_s };
        assert_eq!(received, [(0, sync(1)), (250, sync(2)), (500, sync(3))]);
    });
}

#[test]
fn the_reconnect_waits_count_from_the_end_of_an_attempt_except_the_first() {
    const ATTEMPT_MS: u64 = 20_000;
    block_on(async {
        let mut module = Module::offline().await;
        module.network.out_of_reach.set(true);
        module.network.power_on_ms.set(ATTEMPT_MS);
        module.keep_connecting(60 * MINUTE_MS).await;
        let attempts = module.network.calls_of("power_on");
        let waits_ms = [
            FIRST_WAIT_MS,
            ATTEMPT_MS + 2 * MINUTE_MS,
            ATTEMPT_MS + 10 * MINUTE_MS,
            ATTEMPT_MS + 2 * MINUTE_MS,
            ATTEMPT_MS + 30 * MINUTE_MS,
        ];
        assert!(attempts.len() > waits_ms.len());
        for (pair, wait_ms) in attempts.windows(2).zip(waits_ms) {
            let waited_ms = pair[1] - pair[0];
            assert!((wait_ms..=wait_ms + 1_000).contains(&waited_ms));
        }
    });
}

#[test]
fn a_session_starts_the_waits_afresh() {
    block_on(async {
        let mut module = Module::offline().await;
        module.network.out_of_reach.set(true);
        module.keep_connecting(MINUTE_MS).await;
        assert_eq!(module.network.calls_of("power_on").len(), 2);
        module.network.out_of_reach.set(false);
        module.keep_connecting(2 * MINUTE_MS).await;
        assert!(module.link.is_up());

        module.network.out_of_reach.set(true);
        assert!(module.send_keepalive().await.is_err());
        module.keep_connecting(FIRST_WAIT_MS + 1_000).await;
        assert_eq!(module.network.calls_of("power_on").len(), 4);
    });
}

#[test]
fn the_modem_rests_during_the_long_waits() {
    block_on(async {
        let mut module = Module::offline().await;
        module.network.out_of_reach.set(true);
        module.keep_connecting(40 * MINUTE_MS).await;
        let calls: Vec<_> = module.network.calls.borrow().iter().map(|c| c.1).collect();
        let (on, off) = ("power_on", "power_off");
        assert_eq!(calls, [on, on, on, off, on, on, off]);
    });
}

#[test]
fn without_a_sim_the_modem_rests_at_once_but_not_during_a_run() {
    block_on(async {
        let mut module = Module::in_a_remote_run().await;
        module.network.out_of_reach.set(true);
        module.network.no_sim.set(true);
        assert!(!module.connect().await);
        assert!(module.network.calls_of("power_off").is_empty());
        module.end_run().await;
        assert!(!module.connect().await);
        assert_eq!(module.network.calls_of("power_off").len(), 1);
        assert_eq!(module.network.calls_of("power_on").len(), 1);
    });
}

#[test]
fn a_session_during_a_run_lets_the_modem_stay_on() {
    block_on(async {
        let mut module = Module::in_a_remote_run().await;
        module.network.no_sim.set(true);
        module.network.out_of_reach.set(true);
        assert!(!module.connect().await);
        module.network.out_of_reach.set(false);
        module.world.clock.advance(FIRST_WAIT_MS);
        assert!(module.connect().await);
        module.end_run().await;
        assert!(!module.connect().await);
        assert!(module.network.calls_of("power_off").is_empty());
    });
}

#[test]
fn the_modem_is_told_how_each_handshake_ended() {
    block_on(async {
        let mut module = Module::offline().await;
        module.network.hangs.set(Some("udp_send"));
        assert!(!module.connect().await);
        module.world.clock.advance(FIRST_WAIT_MS);
        assert!(module.connect().await);
        assert_eq!(*module.network.sessions.borrow(), [false, true]);
    });
}

#[test]
fn no_session_is_set_up_while_the_car_is_started() {
    block_on(async {
        let mut module = Module::new(started_car().await);
        assert!(!module.connect().await);
        assert!(module.network.calls.borrow().is_empty());
        run_until_remote_running(&mut module.car, &module.world).await;
        assert!(module.connect().await);
    });
}

#[test]
fn old_keys_are_replaced_once_no_output_is_on_and_no_command_is_on_its_way() {
    block_on(async {
        let mut module = Module::online().await;
        module.world.clock.advance(DAY_MS - MINUTE_MS);
        assert!(!module.connect().await);
        module.world.clock.advance(MINUTE_MS);

        module.link.hold.on_challenge(module.world.now_ms());
        assert!(!module.connect().await);
        module.world.clock.advance(MINUTE_MS);
        module.car.press(FobCommand::Lock).await;
        assert!(!module.connect().await);
        assert!(module.link.is_up());
        run_for(&mut module.car, &module.world, 2_000).await;
        assert!(module.connect().await);
        assert!(!module.connect().await);

        let relay = module.network.relay.borrow();
        let [first, second] = relay.car_keys[..] else {
            panic!("{} handshakes", relay.car_keys.len());
        };
        assert_ne!(first, second);
    });
}

#[test]
fn a_keepalive_is_due_at_once_in_a_new_session_and_then_at_its_interval() {
    const INTERVAL_MS: u64 = 180_000;
    block_on(async {
        let mut module = Module::online().await;
        assert!(module.keepalive_due(NEVER_MS));
        let due_ms = module.world.now_ms() + INTERVAL_MS;
        assert_eq!(module.send_keepalive().await, Ok(()));
        module.answer(&Packet::TimeSync { unix_s: 1 });
        assert!(module.receive().await.is_some());
        let clock = module.world.clock.clone();
        clock.advance(due_ms - 1 - clock.now_ms());
        assert!(!module.keepalive_due(INTERVAL_MS));
        module.world.clock.advance(1);
        assert!(module.keepalive_due(INTERVAL_MS));
        assert!(!module.keepalive_due(NEVER_MS));
        module.network.max_keepalive_ms.set(Some(INTERVAL_MS));
        assert!(module.keepalive_due(NEVER_MS));
    });
}

#[test]
fn an_unanswered_keepalive_is_repeated_soon_but_not_above_the_data_cap() {
    const REPLY_MS: u64 = 15_000;
    block_on(async {
        for over_cap in [false, true] {
            let mut module = Module::online().await;
            if over_cap {
                module.link.budget.record_datagram(0, usize::MAX);
            }
            assert_eq!(module.send_keepalive().await, Ok(()));
            module.world.clock.advance(REPLY_MS - 1);
            assert!(!module.keepalive_due(NEVER_MS));
            module.world.clock.advance(1);
            assert_eq!(module.keepalive_due(NEVER_MS), !over_cap);
        }
    });
}

#[test]
fn a_keepalive_that_cannot_be_sent_ends_the_session() {
    block_on(async {
        let mut module = Module::online().await;
        module.network.out_of_reach.set(true);
        assert!(module.send(&Packet::DistanceProbe).await.is_err());
        assert!(module.link.is_up(), "any other packet may fail");
        assert!(module.send_keepalive().await.is_err());
        assert!(!module.link.is_up());

        module.network.out_of_reach.set(false);
        assert!(!module.connect().await);
        module.world.clock.advance(FIRST_WAIT_MS);
        assert!(module.connect().await);
    });
}

#[test]
fn a_session_without_answers_ends_unless_none_may_follow() {
    block_on(async {
        let mut module = Module::online().await;
        module.send_unanswered_keepalives().await;
        module.car.press(FobCommand::Lock).await;
        assert!(!module.ends_session(false));
        run_for(&mut module.car, &module.world, 2_000).await;
        assert!(module.ends_session(false));
        assert!(!module.connect().await);
        module.world.clock.advance(FIRST_WAIT_MS);
        assert!(module.connect().await);
        assert!(!module.ends_session(false), "the new one starts afresh");
        assert!(module.keepalive_due(NEVER_MS), "and with a keepalive");
    });
}

#[test]
fn an_answer_keeps_the_session_alive() {
    block_on(async {
        let mut module = Module::online().await;
        module.send_unanswered_keepalives().await;
        module.answer(&Packet::TimeSync { unix_s: 1 });
        assert!(module.receive().await.is_some());
        assert!(!module.ends_session(false));
    });
}

#[test]
fn silence_alone_ends_the_session_only_while_an_acknowledgement_is_due() {
    const SILENCE_MS: u64 = 3 * MINUTE_MS;
    block_on(async {
        for awaiting_ack in [true, false] {
            let mut module = Module::online().await;
            assert_eq!(module.send_keepalive().await, Ok(()));
            module.answer(&Packet::TimeSync { unix_s: 1 });
            assert!(module.receive().await.is_some());
            for (silent_ms, ends) in [(0, false), (SILENCE_MS - 1, false), (1, awaiting_ack)] {
                module.world.clock.advance(silent_ms);
                assert_eq!(module.ends_session(awaiting_ack), ends);
            }
        }
    });
}

#[test]
fn a_modem_that_cannot_receive_ends_the_session() {
    block_on(async {
        let mut module = Module::online().await;
        module.network.out_of_reach.set(true);
        for _ in 0..7 {
            assert_eq!(module.receive().await, None);
            assert!(!module.ends_session(false));
            module.world.clock.advance(RECEIVE_EVERY_MS);
        }
        assert_eq!(module.receive().await, None);
        assert!(module.ends_session(false));
    });
}

#[test]
fn a_fix_is_no_silence_and_the_next_keepalive_goes_at_once() {
    block_on(async {
        let mut module = Module::online().await;
        module.send_unanswered_keepalives().await;
        let fix = module.link.take_fix(&mut module.car, 30_000).await;
        assert!(fix.is_some());
        assert!(module.link.is_up());
        assert!(module.keepalive_due(NEVER_MS));
        assert!(!module.ends_session(false));

        // Nor is a test on the bench, which may have closed the socket.
        module.send_unanswered_keepalives().await;
        module.link.bench_modem(&mut module.car, async |_| ()).await;
        assert!(module.keepalive_due(NEVER_MS));
        assert!(!module.ends_session(false));
    });
}

#[test]
fn a_better_link_is_taken_at_once_but_not_with_an_output_on() {
    block_on(async {
        let mut module = Module::online().await;
        module.link.switch_back(&mut module.car).await;
        assert!(module.link.is_up());
        module.network.better_link.set(true);
        module.car.press(FobCommand::Lock).await;
        module.link.switch_back(&mut module.car).await;
        assert!(module.link.is_up());
        run_for(&mut module.car, &module.world, 2_000).await;
        module.link.switch_back(&mut module.car).await;
        assert_eq!(module.network.calls_of("release_cellular_data").len(), 1);
        assert!(!module.link.is_up());
        assert!(module.connect().await);
    });
}

#[test]
fn wifi_is_not_switched_with_an_output_on_or_a_command_on_its_way() {
    block_on(async {
        for on in [true, false] {
            let mut module = Module::online().await;
            module.link.set_wifi(&mut module.car, !on).await;
            module.network.calls.take();

            module.car.press(FobCommand::Lock).await;
            module.link.set_wifi(&mut module.car, on).await;
            run_for(&mut module.car, &module.world, 2_000).await;
            module.link.hold.on_challenge(module.world.now_ms());
            module.link.set_wifi(&mut module.car, on).await;
            assert!(module.network.calls_of("set_wifi").is_empty());

            module.world.clock.advance(MINUTE_MS);
            for _ in 0..2 {
                module.link.set_wifi(&mut module.car, on).await;
            }
            assert_eq!(module.network.calls_of("set_wifi").len(), 1);
            assert_eq!(module.network.wifi_on.get(), on);
        }
    });
}

#[test]
fn wifi_is_not_switched_during_a_remote_run() {
    block_on(async {
        let mut module = Module::in_a_remote_run().await;
        module.link.set_wifi(&mut module.car, true).await;
        assert!(!module.network.wifi_on.get());
        module.end_run().await;
        module.link.set_wifi(&mut module.car, true).await;
        assert!(module.network.wifi_on.get());
    });
}

#[test]
fn switching_wifi_off_ends_only_a_session_over_it() {
    block_on(async {
        for over_wifi in [true, false] {
            let mut module = Module::online().await;
            // Switching it on changes nothing about a session over the modem.
            module.network.free.set(false);
            module.link.set_wifi(&mut module.car, true).await;
            assert!(module.link.is_up());
            module.network.free.set(over_wifi);
            module.link.set_wifi(&mut module.car, false).await;
            assert_eq!(module.link.is_up(), !over_wifi);
        }
    });
}

#[test]
fn a_link_that_comes_up_ends_the_wait_also_in_a_remote_run() {
    block_on(async {
        for in_a_run in [true, false] {
            let mut module = if in_a_run {
                Module::in_a_remote_run().await
            } else {
                Module::offline().await
            };
            module.network.out_of_reach.set(true);
            if in_a_run {
                assert!(!module.connect().await);
            } else {
                // Into the wait of 30 minutes.
                module.keep_connecting(20 * MINUTE_MS).await;
            }
            module.network.out_of_reach.set(false);
            assert!(!module.connect().await);
            module.network.link_up.set(true);
            assert!(module.connect().await);
        }
    });
}

#[test]
fn a_link_that_comes_up_during_a_press_is_used_after_it() {
    block_on(async {
        let mut module = Module::offline().await;
        module.network.out_of_reach.set(true);
        assert!(!module.connect().await);
        module.network.out_of_reach.set(false);
        module.car.press(FobCommand::Lock).await;
        module.network.link_up.set(true);
        assert!(!module.connect().await);
        run_for(&mut module.car, &module.world, 2_000).await;
        assert!(module.connect().await);
    });
}

#[test]
fn shutting_down_switches_the_modem_off_and_cuts_its_supply() {
    block_on(async {
        let mut module = Module::online().await;
        module.network.calls.take();
        module.link.shut_down(&mut module.car).await;
        let calls: Vec<_> = module.network.calls.borrow().iter().map(|c| c.1).collect();
        assert_eq!(calls, ["power_off", "cut_supply"]);
        assert!(!module.link.is_up());
    });
}
