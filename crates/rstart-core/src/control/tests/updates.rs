//! The [`Updates`] with a fake radio, which has the owner's Mac at its other end, and fake slots.

use ed25519_dalek::SigningKey;
use rstart_proto::{
    initiator_finish, initiator_start, x25519_public_from_secret, BleFragmenter, BleReassembler,
    Command, FaultCode, HandshakeInit, HandshakeResp, InitiatorState, NoiseSession, OtaBoard,
    OtaChunkReq, OtaChunkResp, OtaManifest, Packet, SignedCommandPayload, TelemetrySnapshot,
    DEFAULT_BLE_ATT_PAYLOAD, OTA_CHUNK_MAX_LEN,
};
use sha2::{Digest, Sha256};

use super::relay_link::{DEVICE_ID, DEVICE_PRIV};
use super::*;
use crate::{BleOtaSession, CommandAuthenticator, OtaManager, OtaState, BLE_OTA_MAX_FRAME};

pub(super) const MAC_PRIV: [u8; 32] = [7; 32];
pub(super) const RUNNING_VERSION: u32 = 1;
const NEW_VERSION: u32 = 2;
/// Two chunks.
pub(super) const IMAGE: [u8; 700] = [0xA5; 700];
/// Until the module knows that the car stands still.
pub(super) const SETTLE_MS: u64 = 10_000;
const ANSWER_WAIT_MS: u64 = 10_000;
const NOTICE_MAX_MS: u64 = 2_000;
/// Too low for an update, and the car rests all the same.
const LOW_MV: u16 = 12_100;

pub(super) fn command_key() -> SigningKey {
    SigningKey::from_bytes(&[8; 32])
}

pub(super) fn image_key() -> SigningKey {
    SigningKey::from_bytes(&[9; 32])
}

pub(super) fn manifest() -> OtaManifest {
    let digest = Sha256::digest(IMAGE).into();
    OtaManifest::sign(
        OtaBoard::LilyGo,
        NEW_VERSION,
        IMAGE.len() as u32,
        digest,
        &image_key(),
    )
}

/// The answer to `request`.
pub(super) fn chunk(request: OtaChunkReq) -> OtaChunkResp {
    let from = request.offset as usize;
    let mut data = [0; OTA_CHUNK_MAX_LEN];
    data[..usize::from(request.len)].copy_from_slice(&IMAGE[from..][..usize::from(request.len)]);
    OtaChunkResp {
        version: request.version,
        offset: request.offset,
        len: request.len,
        data,
    }
}

/// The answer to `request` with a wrong byte in it.
pub(super) fn spoiled_chunk(request: OtaChunkReq) -> Packet {
    let mut chunk = chunk(request);
    chunk.data[0] ^= 1;
    Packet::OtaChunkResp(chunk)
}

#[derive(Default)]
pub(super) struct Slots {
    pub(super) image: RefCell<Vec<u8>>,
    staged: Cell<bool>,
    /// How long each access takes.
    access_ms: Cell<u64>,
}

pub(super) struct TestSlots {
    pub(super) world: Handle,
    pub(super) slots: Rc<Slots>,
    pub(super) record: BootRecord,
}

impl TestSlots {
    async fn write(&self) {
        self.world.check_outputs();
        self.world.clock.sleep_ms(self.slots.access_ms.get()).await;
        self.world.check_outputs();
    }
}

impl OtaStorage for TestSlots {
    async fn begin(&mut self, _image_size: u32) -> Result<(), HalError> {
        self.write().await;
        self.slots.image.take();
        Ok(())
    }

    async fn write_chunk(&mut self, offset: u32, data: &[u8]) -> Result<(), HalError> {
        self.write().await;
        let mut image = self.slots.image.borrow_mut();
        assert_eq!(offset as usize, image.len());
        image.extend(data);
        Ok(())
    }

    async fn read_back(&mut self, offset: u32, out: &mut [u8]) -> Result<(), HalError> {
        self.world.clock.sleep_ms(self.slots.access_ms.get()).await;
        out.copy_from_slice(&self.slots.image.borrow()[offset as usize..][..out.len()]);
        Ok(())
    }

    async fn finalize_and_stage(&mut self) -> Result<(), HalError> {
        self.write().await;
        self.slots.staged.set(true);
        Ok(())
    }

    async fn mark_boot_valid(&mut self) -> Result<(), HalError> {
        self.write().await;
        self.slots.staged.set(false);
        Ok(())
    }

    async fn note_boot(&mut self) -> Result<BootRecord, HalError> {
        Ok(self.record)
    }

    async fn rollback(&mut self) -> Result<(), HalError> {
        self.write().await;
        Ok(())
    }
}

/// What is between the radio and the Mac.
#[derive(Default)]
pub(super) struct Air {
    clock: TestClock,
    pub(super) radio_on: Cell<bool>,
    /// How long the radio takes to go off.
    off_ms: Cell<u64>,
    to_module: RefCell<VecDeque<Vec<u8>>>,
    /// They wait here until the Mac takes them.
    to_mac: RefCell<VecDeque<Vec<u8>>>,
}

pub(super) struct TestRadio(pub(super) Rc<Air>);

impl BleRadio for TestRadio {
    async fn enable_advertising(&mut self) -> Result<(), HalError> {
        self.0.radio_on.set(true);
        Ok(())
    }

    async fn disable(&mut self) -> Result<(), HalError> {
        self.0.clock.sleep_ms(self.0.off_ms.get()).await;
        self.0.radio_on.set(false);
        Ok(())
    }

    fn is_enabled(&self) -> bool {
        self.0.radio_on.get()
    }

    async fn recv_fragment(&mut self, buf: &mut [u8]) -> Result<Option<usize>, HalError> {
        let fragment = self.0.to_module.borrow_mut().pop_front();
        Ok(fragment.map(|fragment| {
            buf[..fragment.len()].copy_from_slice(&fragment);
            fragment.len()
        }))
    }

    async fn send_fragment(&mut self, data: &[u8]) -> Result<(), HalError> {
        self.0.to_mac.borrow_mut().push_back(data.to_vec());
        Ok(())
    }

    fn tx_pending(&self) -> bool {
        !self.0.to_mac.borrow().is_empty()
    }

    fn disconnect(&mut self) {}
}

/// The owner's Mac, connected to the module.
pub(super) struct Mac {
    air: Rc<Air>,
    noise: NoiseSession,
    sent: u8,
}

impl Mac {
    /// Asks the module for a session. [`Self::connected`] takes the answer.
    pub(super) fn connect(air: &Air) -> InitiatorState {
        let device_pub = x25519_public_from_secret(&DEVICE_PRIV);
        let (init, state) = initiator_start(MAC_PRIV, [10; 32], device_pub).unwrap();
        let mut frame = [0; HandshakeInit::WIRE_LEN];
        init.encode(&mut frame).unwrap();
        air.send_frame(&frame, 0);
        state
    }

    pub(super) fn connected(air: &Rc<Air>, state: InitiatorState) -> Self {
        let answer = HandshakeResp::decode(&air.receive_frame()).unwrap();
        Self {
            air: air.clone(),
            noise: initiator_finish(state, &answer, air.clock.now_ms()).unwrap(),
            sent: 0,
        }
    }

    pub(super) fn send(&mut self, packet: &Packet) {
        let (mut plain, mut frame) = ([0; BLE_OTA_MAX_FRAME], [0; BLE_OTA_MAX_FRAME]);
        let len = packet.encode(&mut plain).unwrap();
        let len = self.noise.encrypt(&[], &plain[..len], &mut frame).unwrap();
        self.sent += 1;
        self.air.send_frame(&frame[..len], self.sent);
    }

    pub(super) fn receive(&mut self) -> Packet {
        let (frame, mut plain) = (self.air.receive_frame(), [0; BLE_OTA_MAX_FRAME]);
        let len = self.noise.decrypt(&[], &frame, &mut plain).unwrap();
        Packet::decode(&plain[..len]).unwrap()
    }
}

impl Air {
    pub(super) fn new(world: &World) -> Rc<Self> {
        Rc::new(Self {
            clock: world.clock.clone(),
            ..Self::default()
        })
    }

    fn send_frame(&self, frame: &[u8], id: u8) {
        let mut fragments = BleFragmenter::new(frame, id, DEFAULT_BLE_ATT_PAYLOAD).unwrap();
        let mut fragment = [0; DEFAULT_BLE_ATT_PAYLOAD];
        while let Some(len) = fragments.next_fragment(&mut fragment) {
            let fragment = fragment[..len].to_vec();
            self.to_module.borrow_mut().push_back(fragment);
        }
    }

    fn receive_frame(&self) -> Vec<u8> {
        let mut frames = BleReassembler::<BLE_OTA_MAX_FRAME>::new();
        loop {
            let fragment = self.to_mac.borrow_mut().pop_front();
            let fragment = fragment.expect("a frame from the module");
            if let Some(frame) = frames.push(&fragment).unwrap() {
                return frame.to_vec();
            }
        }
    }
}

/// A parked module that knows that the car stands still.
struct Module {
    world: Handle,
    car: Car<TestBoard>,
    saves: Saves<TestBoard>,
    budget: DataBudgetGovernor,
    auth: CommandAuthenticator,
    rng: MockRng,
    slots: Rc<Slots>,
    air: Rc<Air>,
    updates: Updates<TestBoard>,
}

impl Module {
    async fn new() -> Self {
        Self::boot(BootRecord::Confirmed).await
    }

    async fn boot(record: BootRecord) -> Self {
        let (world, mut car) = new_car();
        let slots = Rc::<Slots>::default();
        let air = Air::new(&world);
        let updates = Updates::open(
            OtaManager::new(
                OtaBoard::LilyGo,
                RUNNING_VERSION,
                image_key().verifying_key(),
            ),
            TestSlots {
                world: world.clone(),
                slots: slots.clone(),
                record,
            },
            BleOtaSession::new(DEVICE_PRIV, x25519_public_from_secret(&MAC_PRIV)),
            TestRadio(air.clone()),
            world.now_ms(),
        )
        .await;
        run_for(&mut car, &world, SETTLE_MS).await;
        world.longest_unfed_ms.set(0);
        Self {
            saves: boot_saves(&world).await,
            budget: DataBudgetGovernor::new(world.now_ms()),
            auth: CommandAuthenticator::new(DEVICE_ID, command_key().verifying_key()),
            rng: MockRng(0),
            world,
            car,
            slots,
            air,
            updates,
        }
    }

    /// An update over the relay has begun. Returns the module and its first request.
    async fn receiving() -> (Self, OtaChunkReq) {
        let mut module = Self::new().await;
        let request = module.begin().await.unwrap();
        (module, request)
    }

    /// The whole image has come over the relay.
    async fn staged() -> Self {
        let (mut module, first) = Self::receiving().await;
        let second = module.on_chunk(first).await.unwrap().unwrap();
        assert_eq!(module.on_chunk(second).await, Ok(None));
        module
    }

    async fn begin(&mut self) -> Result<OtaChunkReq, RefusalReason> {
        let request = self.updates.begin(manifest(), &self.car).await?;
        self.updates.ota.note_request_sent(self.world.now_ms());
        Ok(request)
    }

    /// The relay answers `request`.
    async fn on_chunk(&mut self, request: OtaChunkReq) -> Result<Option<OtaChunkReq>, FaultCode> {
        self.updates.on_chunk(&chunk(request), &mut self.car).await
    }

    async fn abort(&mut self) -> Result<(), RefusalReason> {
        self.updates.abort(&self.car).await
    }

    async fn check_image(&mut self) -> Option<AlertEvent> {
        self.updates.check_image(&self.car).await
    }

    /// Returns once a tick has read the new voltage.
    async fn set_vbat(&mut self, vbat_mv: u16) {
        self.world.vbat_mv.set(vbat_mv);
        // The first tick may not be due yet.
        run_for(&mut self.car, &self.world, 2 * TICK_MS).await;
    }

    async fn begin_press(&mut self) {
        let outcome = self.car.press(FobCommand::Lock).await;
        assert_eq!(outcome, CommandOutcome::Confirmed);
        run_for(&mut self.car, &self.world, TICK_MS).await;
        assert!(self.car.outputs_busy());
    }

    async fn end_press(&mut self) {
        while self.car.outputs_busy() {
            run_for(&mut self.car, &self.world, TICK_MS).await;
        }
    }

    /// The longest time without a tick until now.
    async fn longest_gap_ms(&mut self) -> u64 {
        // Ends the last gap.
        self.car.tick().await;
        self.world.longest_unfed_ms.get()
    }

    fn open_window(&mut self) {
        let (now_ms, state) = (self.world.now_ms(), &mut self.car.state);
        let opened = state
            .ble_window
            .enable_ble_ota(now_ms, &state.supervisor, &state.engine);
        assert_eq!(opened, Ok(()));
    }

    async fn poll_bluetooth(&mut self) -> Result<(), FaultCode> {
        self.updates
            .poll_bluetooth(
                &mut self.car,
                &mut self.saves,
                &mut self.budget,
                &mut self.auth,
                &mut self.rng,
                TelemetrySnapshot::default(),
            )
            .await
    }

    /// The window opens, and the Mac connects.
    async fn connect_mac(&mut self) -> Mac {
        self.open_window();
        let state = Mac::connect(&self.air);
        assert_eq!(self.poll_bluetooth().await, Ok(()));
        Mac::connected(&self.air, state)
    }

    /// The Mac asks for an update with a command numbered `counter`. Returns the answer.
    async fn ask_from(&mut self, mac: &mut Mac, counter: u64) -> CommandOutcome {
        let nonce = self
            .auth
            .issue_challenge(self.world.now_ms(), &mut self.rng);
        let command = SignedCommandPayload {
            device_id: DEVICE_ID,
            challenge_nonce: nonce,
            monotonic_counter: counter,
            command: Command::OtaBegin(manifest()),
        };
        mac.send(&Packet::CommandExec {
            req_id: 1,
            cmd: command.sign(&command_key()),
        });
        assert_eq!(self.poll_bluetooth().await, Ok(()));
        match mac.receive() {
            Packet::CommandResult { outcome, .. } => outcome,
            other => panic!("expected an answer, got {other:?}"),
        }
    }

    /// The Mac begins an update with a command numbered `counter`. Returns the first request.
    async fn begin_from(&mut self, mac: &mut Mac, counter: u64) -> OtaChunkReq {
        let answer = self.ask_from(mac, counter).await;
        assert_eq!(answer, CommandOutcome::Confirmed);
        request_in(mac.receive())
    }
}

pub(super) fn request_in(packet: Packet) -> OtaChunkReq {
    match packet {
        Packet::OtaChunkReq(request) => request,
        other => panic!("expected a request, got {other:?}"),
    }
}

#[test]
fn a_slow_chunk_does_not_stop_the_tick() {
    block_on(async {
        let (mut module, first) = Module::receiving().await;
        module.slots.access_ms.set(200);
        let second = module.on_chunk(first).await.unwrap().unwrap();
        // Then the whole image is read back and checked.
        assert_eq!(module.on_chunk(second).await, Ok(None));
        assert!(module.longest_gap_ms().await <= LONGEST_GAP_MS);
        assert_eq!(*module.slots.image.borrow(), IMAGE);
        assert!(module.slots.staged.get());
    });
}

#[test]
fn a_chunk_during_a_fob_press_is_dropped_and_asked_for_again() {
    block_on(async {
        let (mut module, first) = Module::receiving().await;
        module.begin_press().await;
        assert_eq!(module.on_chunk(first).await, Ok(None));
        assert!(module.slots.image.borrow().is_empty());

        module.end_press().await;
        let now_ms = module.world.now_ms();
        assert_eq!(module.updates.request_again(now_ms, false), Ok(None));
        let later_ms = now_ms + ANSWER_WAIT_MS;
        assert_eq!(
            module.updates.request_again(later_ms, false),
            Ok(Some(first))
        );
        assert!(matches!(module.on_chunk(first).await, Ok(Some(_))));
    });
}

#[test]
fn a_damaged_image_is_not_staged() {
    block_on(async {
        let (mut module, first) = Module::receiving().await;
        let second = module.on_chunk(first).await.unwrap().unwrap();
        module.slots.image.borrow_mut()[0] ^= 1;
        let failed = module.on_chunk(second).await;
        assert_eq!(failed, Err(FaultCode::OtaVerifyFailed));
        assert!(!module.slots.staged.get());
    });
}

#[test]
fn an_update_does_not_begin_during_a_fob_press() {
    block_on(async {
        let mut module = Module::new().await;
        module.begin_press().await;
        assert_eq!(module.begin().await, Err(RefusalReason::OtaUnsafeState));
        module.end_press().await;
        assert!(module.begin().await.is_ok());
    });
}

#[test]
fn an_update_does_not_begin_in_a_car_that_may_move() {
    block_on(async {
        let mut module = Module::new().await;
        // No frame says how fast.
        module.world.vbat_mv.set(CHARGING_MV);
        run_for(&mut module.car, &module.world, SETTLE_MS).await;
        assert!(!module.car.outputs_busy());
        assert_eq!(module.begin().await, Err(RefusalReason::OtaUnsafeState));
    });
}

#[test]
fn an_update_does_not_begin_in_the_cooldown_after_a_fault() {
    block_on(async {
        let mut module = Module::new().await;
        module.begin_press().await;
        module.world.expander_was_reset.set(true);
        run_for(&mut module.car, &module.world, TICK_MS).await;
        let state = module.car.state.supervisor.state();
        assert!(matches!(state, IgnitionState::FaultCooldown { .. }));
        assert!(!module.car.outputs_busy());
        assert_eq!(module.begin().await, Err(RefusalReason::OtaUnsafeState));

        let cooldown_ms = IgnitionConfig::default_config().fault_cooldown_ms;
        run_for(&mut module.car, &module.world, cooldown_ms).await;
        assert!(module.begin().await.is_ok());
    });
}

#[test]
fn an_update_does_not_begin_on_a_low_battery() {
    block_on(async {
        let mut module = Module::new().await;
        let mut mac = module.connect_mac().await;
        module.set_vbat(LOW_MV).await;
        let refused = RefusalReason::OtaUnsafeState;
        assert_eq!(module.begin().await, Err(refused));
        let answer = module.ask_from(&mut mac, 1).await;
        assert_eq!(answer, CommandOutcome::Refused(refused));

        module.set_vbat(RESTING_MV).await;
        module.begin_from(&mut mac, 2).await;
    });
}

#[test]
fn a_transfer_ends_at_any_time_but_a_staged_image_is_taken_back_only_with_idle_outputs() {
    block_on(async {
        let (mut module, _) = Module::receiving().await;
        module.begin_press().await;
        assert_eq!(module.abort().await, Ok(()));
        assert_eq!(module.updates.ota.state(), OtaState::Idle);

        let mut module = Module::staged().await;
        module.begin_press().await;
        assert_eq!(module.abort().await, Err(RefusalReason::OtaUnsafeState));
        assert!(module.slots.staged.get());
        module.end_press().await;
        assert_eq!(module.abort().await, Ok(()));
        assert!(!module.slots.staged.get());
        assert_eq!(module.updates.ota.state(), OtaState::Idle);
    });
}

#[test]
fn a_new_image_is_confirmed_once_every_output_is_off() {
    block_on(async {
        let mut module = Module::boot(BootRecord::Unconfirmed { boots: 1 }).await;
        assert_eq!(module.check_image().await, None);
        module.updates.ota.confirm_boot(module.world.now_ms());
        module.begin_press().await;
        assert_eq!(module.check_image().await, None);
        module.end_press().await;
        let completed = AlertEvent::OtaCompleted {
            firmware_version: RUNNING_VERSION,
        };
        assert_eq!(module.check_image().await, Some(completed));
        assert_eq!(module.check_image().await, None);
    });
}

#[test]
fn what_the_boot_found_out_is_raised_once() {
    block_on(async {
        let mut module = Module::boot(BootRecord::FellBack).await;
        let rolled_back = AlertEvent::Fault(FaultCode::OtaRolledBack);
        assert_eq!(module.check_image().await, Some(rolled_back));
        assert_eq!(module.check_image().await, None);
    });
}

#[test]
fn the_radio_comes_on_only_with_idle_outputs_but_goes_off_at_any_time() {
    block_on(async {
        let mut module = Module::new().await;
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        assert!(!module.air.radio_on.get());

        module.open_window();
        module.begin_press().await;
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        assert!(!module.air.radio_on.get());
        module.end_press().await;
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        assert!(module.air.radio_on.get());

        module.begin_press().await;
        module.car.state.ble_window.close();
        module.air.off_ms.set(200);
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        assert!(!module.air.radio_on.get());
        assert!(module.longest_gap_ms().await <= LONGEST_GAP_MS);
    });
}

#[test]
fn an_accepted_start_ends_an_update_over_bluetooth() {
    block_on(async {
        let mut module = Module::new().await;
        let mut mac = module.connect_mac().await;
        module.begin_from(&mut mac, 1).await;
        module.updates.close_bluetooth().await;
        assert!(!module.air.radio_on.get());
        assert_eq!(module.updates.ota.state(), OtaState::Idle);
    });
}

#[test]
fn a_mac_updates_the_module_while_the_tick_goes_on() {
    const COUNTER: u64 = 7;
    block_on(async {
        let mut module = Module::new().await;
        let mut mac = module.connect_mac().await;
        module.slots.access_ms.set(200);
        let mut request = module.begin_from(&mut mac, COUNTER).await;
        // Nobody can send the command again after a power loss.
        let saved = sec_store(&module.world).load().await.unwrap();
        assert_eq!(saved.cmd_counter, COUNTER);

        mac.send(&Packet::OtaChunkResp(chunk(request)));
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        request = request_in(mac.receive());
        mac.send(&Packet::OtaChunkResp(chunk(request)));
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        assert!(module.longest_gap_ms().await <= LONGEST_GAP_MS);
        assert_eq!(*module.slots.image.borrow(), IMAGE);
        assert!(module.slots.staged.get());

        // A restart waits until the Mac has heard of it, but not for ever.
        let staged_ms = module.world.now_ms();
        let is_done = |at_ms| module.updates.bluetooth_done(at_ms);
        assert!(!is_done(staged_ms));
        assert!(!is_done(staged_ms + NOTICE_MAX_MS - 1));
        assert!(is_done(staged_ms + NOTICE_MAX_MS));
        assert!(matches!(mac.receive(), Packet::AlertPush { .. }));
        assert!(is_done(staged_ms));
    });
}

#[test]
fn a_damaged_image_over_bluetooth_is_a_failed_update_too() {
    block_on(async {
        let mut module = Module::new().await;
        let mut mac = module.connect_mac().await;
        let first = module.begin_from(&mut mac, 1).await;
        mac.send(&Packet::OtaChunkResp(chunk(first)));
        assert_eq!(module.poll_bluetooth().await, Ok(()));
        let second = request_in(mac.receive());
        module.slots.image.borrow_mut()[0] ^= 1;
        mac.send(&Packet::OtaChunkResp(chunk(second)));
        let failed = module.poll_bluetooth().await;
        assert_eq!(failed, Err(FaultCode::OtaVerifyFailed));
    });
}
