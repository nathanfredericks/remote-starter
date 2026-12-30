//! ESP32-S3 BLE GATT peripheral for the local OTA window, implementing
//! [`rstart_core::BleRadio`].
//!
//! Two halves:
//! - [`ble_task`] owns the `BT` peripheral for the life of the program. While the window is
//!   closed it holds no controller and no host stack, so the radio draws no RF current. When
//!   [`BleRadio::enable_advertising`] asks for the radio it brings up the esp-radio controller
//!   and the trouble-host stack, advertises the OTA service (connectable, scannable,
//!   undirected, 100-150 ms; flags + the 128-bit service UUID in the advertising data,
//!   "Remote Starter" in the scan response), serves one central at a time and advertises again after
//!   a disconnect. [`BleRadio::disable`] tears it all down (the stack, then `BleConnector`,
//!   whose drop deinitialises the controller and releases the radio).
//! - [`EspBleRadio`] is the non-blocking shim the supervisory loop polls. It talks to the task
//!   through statics: one shared state under a critical-section mutex (requested state, an
//!   inbound byte ring, an outbound byte ring) and four `Signal`s that wake the task.
//!
//! # Queues
//! Fragments are stored as length-prefixed records in byte rings, so a 20-byte fragment
//! costs 24 bytes rather than a 512-byte slot.
//! - Inbound ([`INBOUND_CAP`]): writes from the central *and* link events in one ordered
//!   ring, so a `Connected` is always taken before any fragment that followed it.
//!   [`BleRadio::take_link_event`] only pops an event at the head; [`BleRadio::recv_fragment`]
//!   only pops a fragment at the head. The Mac has at most one frame in flight (it waits for
//!   each reply), and the largest frame at the minimum MTU is 64 x (20 + 4) = 1536 bytes, so
//!   the ring does not fill while the supervisory loop polls. If it does fill, the task holds
//!   the write (a write request is answered only once queued) and stops reading the link;
//!   trouble-host then buffers up to 8 ATT PDUs (`L2CAP_RX_QUEUE_SIZE`) and drops further
//!   write commands, which the Mac sees as a lost frame and a timeout.
//! - Outbound ([`OUTBOUND_CAP`]): `BleOtaSession` fragments a whole frame per `send_fragment`
//!   loop and can send two frames in one poll (`CommandResult` + `OtaChunkReq`). The worst
//!   case is two 1024-byte frames at the minimum ATT MTU: 2 x 64 fragments x (20 + 4) bytes =
//!   3072 bytes, which is the ring size. A full ring returns `HalError::IoError` (the session
//!   propagates it from `poll`); it never blocks.
//!
//! # Link events
//! `Connected { att_mtu }` is queued when a central connects (trouble-host reports 23 until
//! the central's MTU exchange). Each write re-reads the ATT MTU and, if it differs from the
//! one announced, queues a fresh `Connected` *before* that write's fragment. The central
//! exchanges the MTU at most once per connection and CoreBluetooth does it right after
//! connecting, so the re-announcement lands before the first fragment of the handshake: the
//! session's `end_link` on it discards nothing. `Disconnected` is queued on any link loss
//! (or stack error), after dropping the link's undelivered fragments, and again before the
//! `Connected` of a new link.
//!
//! Outbound fragments carry the id of the link the session last saw a `Connected` for, so a
//! response the session produces for a link that has since dropped is never notified to the
//! next central. Notifications wait until the central has subscribed to RX (trouble-host 0.7
//! `notify_raw` silently drops a notification on an unsubscribed CCCD).
//!
//! # Boot requirements (`main`)
//! Call [`init_heap`] once before spawning [`ble_task`] (the controller blob allocates from
//! the heap), and spawn [`ble_task`] with `peripherals.BT` after `esp_rtos::start`.

use core::cell::RefCell;
use core::convert::Infallible;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_futures::select::{select, select3, Either, Either3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{with_timeout, Duration, Timer};
use esp_hal::peripherals::BT;
use esp_println::println;
use esp_radio::ble::controller::BleConnector;
use rstart_core::{BleLinkEvent, BleRadio, HalError};
use trouble_host::prelude::*;

/// Heap for the esp-radio BLE controller (it allocates inside the blob adapter). 72 KiB as
/// in the esp-radio BLE examples; 64 KiB is unproven. Call once at boot, before
/// [`ble_task`] is spawned.
pub fn init_heap() {
    #[cfg(not(feature = "wifi-dev"))]
    esp_alloc::heap_allocator!(size: 72 * 1024);
    // The Wi-Fi stack needs more heap. `#[ram(reclaimed)]` needs the esp-idf bootloader, so
    // this is plain DRAM (two regions, as the esp-radio Wi-Fi examples size it).
    #[cfg(feature = "wifi-dev")]
    {
        esp_alloc::heap_allocator!(size: 64 * 1024);
        esp_alloc::heap_allocator!(size: 64 * 1024);
    }
}

const CONNECTIONS_MAX: usize = 1;
/// Signal + ATT.
const L2CAP_CHANNELS_MAX: usize = 2;
/// Largest characteristic value (and fragment) the protocol allows.
const VALUE_MAX: usize = 512;
/// ATT write/notify header: the usable value is `att_mtu - 3`.
const ATT_HEADER_LEN: u16 = 3;
/// Inbound ring (writes + link events). Back-pressures the central when full.
pub const INBOUND_CAP: usize = 2048;
/// Outbound ring: two 1024-byte frames at the 20-byte minimum fragment (see module docs).
pub const OUTBOUND_CAP: usize = 3072;
/// Record header in both rings: tag (u16) + length (u16).
const REC_HEADER: usize = 4;
/// Wait for the controller to confirm a disconnect we requested before tearing down.
const DISCONNECT_WAIT: Duration = Duration::from_secs(3);
/// Pause before re-initialising after a controller or host error.
const RETRY_BACKOFF: Duration = Duration::from_secs(2);
/// Fallback poll while waiting for inbound space (the shim also signals).
const SPACE_POLL: Duration = Duration::from_millis(10);

const _: () = assert!(OUTBOUND_CAP >= 2 * 64 * (20 + REC_HEADER));
// A whole 1024-byte frame at 20-byte fragments plus a `Disconnected` and two `Connected` records.
const _: () = assert!(INBOUND_CAP >= 64 * (20 + REC_HEADER) + REC_HEADER + 2 * (REC_HEADER + 4));

/// a7e40001-8c3b-4d92-b61e-9f01d2c4e800 in the little-endian order advertising data uses.
const SERVICE_UUID_LE: [u8; 16] = [
    0x00, 0xe8, 0xc4, 0xd2, 0x01, 0x9f, 0x1e, 0xb6, 0x92, 0x4d, 0x3b, 0x8c, 0x01, 0x00, 0xe4, 0xa7,
];

#[gatt_server]
struct Server {
    link: LinkService,
}

/// `rstart_proto::ble` identifiers: TX = central -> device writes, RX = device -> central
/// notifications.
#[gatt_service(uuid = "a7e40001-8c3b-4d92-b61e-9f01d2c4e800")]
struct LinkService {
    #[characteristic(
        uuid = "a7e40002-8c3b-4d92-b61e-9f01d2c4e800",
        write,
        write_without_response
    )]
    tx: heapless::Vec<u8, VALUE_MAX>,
    #[characteristic(uuid = "a7e40003-8c3b-4d92-b61e-9f01d2c4e800", notify)]
    rx: heapless::Vec<u8, VALUE_MAX>,
}

// ---------------------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------------------

/// Inbound record tags.
const IN_FRAGMENT: u16 = 0;
const IN_CONNECTED: u16 = 1;
const IN_DISCONNECTED: u16 = 2;

/// Byte ring of `[tag u16][len u16][len bytes]` records.
struct Ring<const N: usize> {
    buf: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            head: 0,
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn free(&self) -> usize {
        N - self.len
    }

    fn write(&mut self, data: &[u8]) {
        let tail = (self.head + self.len) % N;
        let first = data.len().min(N - tail);
        self.buf[tail..tail + first].copy_from_slice(&data[..first]);
        self.buf[..data.len() - first].copy_from_slice(&data[first..]);
        self.len += data.len();
    }

    fn read_at(&self, offset: usize, out: &mut [u8]) {
        let start = (self.head + offset) % N;
        let first = out.len().min(N - start);
        out[..first].copy_from_slice(&self.buf[start..start + first]);
        let rest = out.len() - first;
        out[first..].copy_from_slice(&self.buf[..rest]);
    }

    /// Appends one record; `false` (nothing written) if it does not fit.
    fn push(&mut self, tag: u16, data: &[u8]) -> bool {
        if data.len() > u16::MAX as usize || REC_HEADER + data.len() > self.free() {
            return false;
        }
        let len = data.len() as u16;
        let mut header = [0u8; REC_HEADER];
        header[..2].copy_from_slice(&tag.to_le_bytes());
        header[2..].copy_from_slice(&len.to_le_bytes());
        self.write(&header);
        self.write(data);
        true
    }

    /// Tag and length of the oldest record.
    fn peek(&self) -> Option<(u16, usize)> {
        if self.len < REC_HEADER {
            return None;
        }
        let mut header = [0u8; REC_HEADER];
        self.read_at(0, &mut header);
        let tag = u16::from_le_bytes([header[0], header[1]]);
        let len = usize::from(u16::from_le_bytes([header[2], header[3]]));
        Some((tag, len))
    }

    /// Removes the oldest record, copying its data into `out` when it fits. Returns its tag
    /// and length (a length above `out.len()` means the data was discarded).
    fn pop(&mut self, out: &mut [u8]) -> Option<(u16, usize)> {
        let (tag, len) = self.peek()?;
        if len <= out.len() {
            self.read_at(REC_HEADER, &mut out[..len]);
        }
        self.head = (self.head + REC_HEADER + len) % N;
        self.len -= REC_HEADER + len;
        Some((tag, len))
    }
}

struct Shared {
    /// What the supervisory loop asked for (`is_enabled`).
    requested: bool,
    /// Bumped on every enable/disable; the task drops work from an older generation.
    generation: u32,
    /// Last link id handed out by the task (never 0).
    task_link: u16,
    /// Link id of the last `Connected` the session took (0 = none / disconnected).
    session_link: u16,
    inbound: Ring<INBOUND_CAP>,
    /// Records are tagged with the link id they were produced for.
    outbound: Ring<OUTBOUND_CAP>,
}

impl Shared {
    fn clear_queues(&mut self) {
        self.inbound.clear();
        self.outbound.clear();
        self.session_link = 0;
    }
}

static SHARED: Mutex<CriticalSectionRawMutex, RefCell<Shared>> = Mutex::new(RefCell::new(Shared {
    requested: false,
    generation: 0,
    task_link: 0,
    session_link: 0,
    inbound: Ring::new(),
    outbound: Ring::new(),
}));
/// Requested state or generation changed (shim -> task).
static WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// An outbound fragment was queued (shim -> task).
static OUT_READY: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// Inbound space was freed (shim -> task).
static IN_SPACE: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// The link with this id is to be ended (shim -> task).
static DROP_LINK: Signal<CriticalSectionRawMutex, u16> = Signal::new();

/// The controller is up, or on its way up or down. That lasts longer than the request for it.
static RADIO_ON: AtomicBool = AtomicBool::new(false);

/// The radio would not outlast a sleep of the processor.
pub fn is_radio_on() -> bool {
    RADIO_ON.load(Ordering::Relaxed)
}

fn with_shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    SHARED.lock(|s| f(&mut s.borrow_mut()))
}

/// Generation the task should run for, if the radio is requested.
fn requested_generation() -> Option<u32> {
    with_shared(|s| s.requested.then_some(s.generation))
}

/// Resolves once the radio is no longer requested for `generation`.
async fn until_released(generation: u32) {
    loop {
        if requested_generation() != Some(generation) {
            return;
        }
        WAKE.wait().await;
    }
}

/// A central connected: new link id, stale queues dropped, `Disconnected` and `Connected`
/// queued. `None` if the generation is stale.
fn link_up(generation: u32, att_mtu: u16) -> Option<u16> {
    with_shared(|s| {
        if !s.requested || s.generation != generation {
            return None;
        }
        s.task_link = s.task_link.wrapping_add(1).max(1);
        let link = s.task_link;
        s.inbound.clear();
        s.outbound.clear();
        // The session may not have read yet that the last link ended. It would take this one
        // for a new MTU of that link, and give it only the time that link had left.
        let _ = s.inbound.push(IN_DISCONNECTED, &[]);
        let _ = s
            .inbound
            .push(IN_CONNECTED, &connected_record(att_mtu, link));
        Some(link)
    })
}

/// The link (if any) is gone: undelivered traffic dropped, `Disconnected` queued.
fn link_down(generation: u32) {
    with_shared(|s| {
        if !s.requested || s.generation != generation {
            return;
        }
        s.inbound.clear();
        s.outbound.clear();
        let _ = s.inbound.push(IN_DISCONNECTED, &[]);
    });
}

fn connected_record(att_mtu: u16, link: u16) -> [u8; 4] {
    let m = att_mtu.to_le_bytes();
    let l = link.to_le_bytes();
    [m[0], m[1], l[0], l[1]]
}

enum Push {
    Queued,
    Full,
    Stale,
}

/// Queues one write from `link`, preceded by `Connected { att_mtu }` when the MTU differs
/// from `announced` (updated on success). Both go in, or neither.
fn push_write(generation: u32, link: u16, announced: &mut u16, att_mtu: u16, data: &[u8]) -> Push {
    with_shared(|s| {
        if !s.requested || s.generation != generation || s.task_link != link {
            return Push::Stale;
        }
        let event = att_mtu != *announced;
        let need = REC_HEADER + data.len() + if event { REC_HEADER + 4 } else { 0 };
        if s.inbound.free() < need {
            return Push::Full;
        }
        if event {
            let _ = s
                .inbound
                .push(IN_CONNECTED, &connected_record(att_mtu, link));
            *announced = att_mtu;
        }
        let _ = s.inbound.push(IN_FRAGMENT, data);
        Push::Queued
    })
}

/// Pops the next outbound fragment for `link` into `out`, discarding ones for other links.
fn pop_outbound(link: u16, out: &mut [u8; VALUE_MAX]) -> Option<usize> {
    with_shared(|s| loop {
        let (tag, len) = s.outbound.pop(out)?;
        if tag == link && len <= VALUE_MAX {
            return Some(len);
        }
    })
}

// ---------------------------------------------------------------------------------------
// Shim
// ---------------------------------------------------------------------------------------

/// Non-blocking handle to [`ble_task`] implementing [`rstart_core::BleRadio`]. Every method
/// is a short critical section; none waits on the radio.
pub struct EspBleRadio {
    _private: (),
}

impl Default for EspBleRadio {
    fn default() -> Self {
        Self::new()
    }
}

impl EspBleRadio {
    /// Handle to the radio, initially not requested (`0 mA` RF).
    pub const fn new() -> Self {
        Self { _private: () }
    }
}

impl BleRadio for EspBleRadio {
    async fn enable_advertising(&mut self) -> Result<(), HalError> {
        with_shared(|s| {
            if !s.requested {
                s.requested = true;
                s.generation = s.generation.wrapping_add(1);
                s.clear_queues();
            }
        });
        WAKE.signal(());
        Ok(())
    }

    async fn disable(&mut self) -> Result<(), HalError> {
        with_shared(|s| {
            if s.requested {
                s.requested = false;
                s.generation = s.generation.wrapping_add(1);
            }
            s.clear_queues();
        });
        WAKE.signal(());
        Ok(())
    }

    fn is_enabled(&self) -> bool {
        with_shared(|s| s.requested)
    }

    async fn recv_fragment(&mut self, buf: &mut [u8]) -> Result<Option<usize>, HalError> {
        let res = with_shared(|s| {
            if !s.requested {
                return Ok(None);
            }
            match s.inbound.peek() {
                Some((IN_FRAGMENT, _)) => {
                    let (_, len) = s.inbound.pop(buf).ok_or(HalError::IoError)?;
                    // The session sizes `buf` to att_mtu - 3, but trouble-host also passes on
                    // writes above the MTU; the fragment is dropped, not truncated.
                    if len > buf.len() {
                        return Err(HalError::IoError);
                    }
                    Ok(Some(len))
                }
                _ => Ok(None),
            }
        });
        if !matches!(res, Ok(None)) {
            IN_SPACE.signal(());
        }
        res
    }

    async fn send_fragment(&mut self, data: &[u8]) -> Result<(), HalError> {
        if data.is_empty() || data.len() > VALUE_MAX {
            return Err(HalError::IoError);
        }
        let queued = with_shared(|s| {
            if !s.requested || s.session_link == 0 {
                return Err(HalError::IoError);
            }
            if s.outbound.push(s.session_link, data) {
                Ok(())
            } else {
                Err(HalError::IoError)
            }
        });
        if queued.is_ok() {
            OUT_READY.signal(());
        }
        queued
    }

    fn tx_pending(&self) -> bool {
        with_shared(|s| !s.outbound.is_empty())
    }

    fn disconnect(&mut self) {
        DROP_LINK.signal(with_shared(|s| s.session_link));
    }

    fn take_link_event(&mut self) -> Option<BleLinkEvent> {
        let ev = with_shared(|s| {
            if !s.requested {
                return None;
            }
            match s.inbound.peek()? {
                (IN_CONNECTED, 4) => {
                    let mut rec = [0u8; 4];
                    s.inbound.pop(&mut rec)?;
                    s.session_link = u16::from_le_bytes([rec[2], rec[3]]);
                    Some(BleLinkEvent::Connected {
                        att_mtu: u16::from_le_bytes([rec[0], rec[1]]),
                    })
                }
                (IN_DISCONNECTED, _) => {
                    s.inbound.pop(&mut [])?;
                    s.session_link = 0;
                    Some(BleLinkEvent::Disconnected)
                }
                _ => None,
            }
        });
        if ev.is_some() {
            IN_SPACE.signal(());
        }
        ev
    }
}

// ---------------------------------------------------------------------------------------
// Task
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum BleError {
    /// `BleConnector::new` failed.
    Init,
    /// Advertising or accept failed.
    Host,
    /// The host runner returned.
    Runner,
    /// A notification failed or a requested disconnect was not confirmed.
    Link,
}

/// Owns `BT` for the life of the program; see the module docs. Spawn once after
/// [`init_heap`] and `esp_rtos::start`.
#[embassy_executor::task]
pub async fn ble_task(mut bt: BT<'static>) {
    let address = static_address();
    // Built once for every radio session: its storage is in statics that panic when they are
    // filled a second time.
    let Ok(server) = Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: "Remote Starter",
        appearance: &appearance::UNKNOWN,
    })) else {
        println!("ble: GATT setup failed");
        return;
    };
    loop {
        let generation = loop {
            if let Some(g) = requested_generation() {
                break g;
            }
            WAKE.wait().await;
        };
        RADIO_ON.store(true, Ordering::Relaxed);
        // Either the radio session fails or the request ends; both drop every radio object
        // (stack, controller, `BleConnector`), which powers the controller down.
        let session = radio_session(bt.reborrow(), address, &server, generation);
        let failed = match select(session, until_released(generation)).await {
            Either::First(Err(e)) => Some(e),
            Either::First(Ok(never)) => match never {},
            Either::Second(()) => None,
        };
        RADIO_ON.store(false, Ordering::Relaxed);
        println!(
            "ble: radio off, {} bytes of heap free",
            esp_alloc::HEAP.free()
        );
        if let Some(e) = failed {
            println!("ble: {:?}, restarting", e);
            link_down(generation);
            let _ = select(Timer::after(RETRY_BACKOFF), until_released(generation)).await;
        }
    }
}

/// Static random address derived from the factory MAC (two top bits set).
fn static_address() -> Address {
    let mac = esp_hal::efuse::base_mac_address();
    let b = mac.as_bytes();
    let mut le = [0u8; 6];
    for (i, byte) in le.iter_mut().enumerate() {
        *byte = b.get(5 - i).copied().unwrap_or(0x5a);
    }
    le[5] |= 0xc0;
    Address::random(le)
}

/// Brings the radio up and serves centrals until an error. Never returns `Ok`.
async fn radio_session(
    bt: BT<'_>,
    address: Address,
    server: &Server<'_>,
    generation: u32,
) -> Result<Infallible, BleError> {
    let connector = BleConnector::new(bt, Default::default()).map_err(|_| BleError::Init)?;
    // What is left holds the packets received while another task computes.
    println!(
        "ble: radio on, {} bytes of heap free",
        esp_alloc::HEAP.free()
    );
    let controller: ExternalController<_, 1> = ExternalController::new(connector);
    let mut resources: HostResources<_, DefaultPacketPool, CONNECTIONS_MAX, L2CAP_CHANNELS_MAX> =
        HostResources::new();
    let stack = trouble_host::new(controller, &mut resources)
        .set_random_address(address)
        .build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();

    let app = never_ok(async {
        let mut adv_data = [0u8; 31];
        let adv_len = AdStructure::encode_slice(
            &[
                AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
                AdStructure::CompleteServiceUuids128(&[SERVICE_UUID_LE]),
            ],
            &mut adv_data[..],
        )
        .map_err(|_| BleError::Host)?;
        let mut scan_data = [0u8; 31];
        let scan_len = AdStructure::encode_slice(
            &[AdStructure::CompleteLocalName(b"Remote Starter")],
            &mut scan_data[..],
        )
        .map_err(|_| BleError::Host)?;
        let params = AdvertisementParameters {
            interval_min: Duration::from_millis(100),
            interval_max: Duration::from_millis(150),
            // Advertise until a central connects or the window closes (task cancelled).
            timeout: None,
            ..Default::default()
        };

        loop {
            let advertiser = peripheral
                .advertise(
                    &params,
                    Advertisement::ConnectableScannableUndirected {
                        adv_data: &adv_data[..adv_len],
                        scan_data: &scan_data[..scan_len],
                    },
                )
                .await
                .map_err(|_| BleError::Host)?;
            let conn = advertiser
                .accept()
                .await
                .map_err(|_| BleError::Host)?
                .with_attribute_server(server)
                .map_err(|_| BleError::Host)?;
            println!("ble: central connected, ATT MTU {}", conn.raw().att_mtu());
            let served = serve_link(&conn, server, &stack, generation).await;
            link_down(generation);
            println!("ble: central gone");
            served?;
            // Dropping `conn` here; advertise again.
        }
    });

    match select(runner.run(), app).await {
        Either::First(_) => Err(BleError::Runner),
        Either::Second(Err(e)) => Err(e),
        Either::Second(Ok(never)) => match never {},
    }
}

/// Pins the output type of the advertising loop (it only ever ends with an error).
fn never_ok<F: core::future::Future<Output = Result<Infallible, BleError>>>(f: F) -> F {
    f
}

/// Serves one connection until it drops (`Ok`) or fails (`Err`).
async fn serve_link<C: Controller>(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    stack: &Stack<'_, C, DefaultPacketPool>,
    generation: u32,
) -> Result<(), BleError> {
    let mut announced = conn.raw().att_mtu();
    let Some(link) = link_up(generation, announced) else {
        // Released while connecting; the task is about to be cancelled.
        return Ok(());
    };
    let mut frag = [0u8; VALUE_MAX];
    let mut out = [0u8; VALUE_MAX];

    loop {
        flush_outbound(conn, server, link, &mut out).await?;
        // `DROP_LINK` first: a central that never stops writing is dropped too.
        match select3(DROP_LINK.wait(), conn.next(), OUT_READY.wait()).await {
            Either3::First(dropped) if dropped == link => {
                println!("ble: dropping the central");
                conn.raw().disconnect();
                return wait_disconnected(conn).await;
            }
            // Meant for an earlier link.
            Either3::First(_) => {}
            Either3::Second(GattConnectionEvent::Disconnected { .. }) => return Ok(()),
            Either3::Second(GattConnectionEvent::Gatt { event }) => match event {
                GattEvent::Write(write) if write.handle() == server.link.tx.handle => {
                    let len = write.with_data(|offset, data| {
                        (offset == 0 && data.len() <= VALUE_MAX).then(|| {
                            frag[..data.len()].copy_from_slice(data);
                            data.len()
                        })
                    });
                    let Some(len) = len else {
                        if let Ok(reply) =
                            write.reject(AttErrorCode::INVALID_ATTRIBUTE_VALUE_LENGTH)
                        {
                            reply.send().await;
                        }
                        continue;
                    };
                    if len > 0 {
                        // Queue first, then answer: a write request is acknowledged only once
                        // its fragment is queued, which paces a write-with-response central.
                        deliver(
                            conn,
                            server,
                            generation,
                            link,
                            &mut announced,
                            &frag[..len],
                            &mut out,
                        )
                        .await?;
                    }
                    if let Ok(reply) = write.accept_unprocessed() {
                        reply.send().await;
                    }
                }
                // CCCD writes, reads, discovery and anything not allowed.
                other => {
                    if let Ok(reply) = other.accept() {
                        reply.send().await;
                    }
                }
            },
            Either3::Second(GattConnectionEvent::RequestConnectionParams(req)) => {
                let _ = req.accept(None, stack).await;
            }
            Either3::Second(_) => {}
            Either3::Third(()) => {}
        }
    }
}

/// Waits for the controller to confirm a disconnect; an unconfirmed one fails the session
/// so the whole stack is torn down.
async fn wait_disconnected(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
) -> Result<(), BleError> {
    let confirmed = with_timeout(DISCONNECT_WAIT, async {
        loop {
            match conn.next().await {
                GattConnectionEvent::Disconnected { .. } => return,
                GattConnectionEvent::Gatt { event } => {
                    if let Ok(reply) = event.reject(AttErrorCode::UNLIKELY_ERROR) {
                        reply.send().await;
                    }
                }
                _ => {}
            }
        }
    })
    .await;
    confirmed.map_err(|_| BleError::Link)
}

/// Queues one write (and a `Connected` with a changed MTU before it), waiting for inbound
/// space while still sending notifications.
#[allow(clippy::too_many_arguments)]
async fn deliver(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    generation: u32,
    link: u16,
    announced: &mut u16,
    data: &[u8],
    out: &mut [u8; VALUE_MAX],
) -> Result<(), BleError> {
    loop {
        if !conn.raw().is_connected() {
            // Dropped while waiting; `conn.next()` reports the disconnect next.
            return Ok(());
        }
        let att_mtu = conn.raw().att_mtu();
        match push_write(generation, link, announced, att_mtu, data) {
            Push::Queued | Push::Stale => return Ok(()),
            Push::Full => {}
        }
        flush_outbound(conn, server, link, out).await?;
        let _ = select(IN_SPACE.wait(), Timer::after(SPACE_POLL)).await;
    }
}

/// Notifies every queued fragment for `link`, once the central has subscribed to RX.
async fn flush_outbound(
    conn: &GattConnection<'_, '_, DefaultPacketPool>,
    server: &Server<'_>,
    link: u16,
    out: &mut [u8; VALUE_MAX],
) -> Result<(), BleError> {
    if !server.link.rx.should_notify(conn) {
        return Ok(());
    }
    let max = usize::from(conn.raw().att_mtu().saturating_sub(ATT_HEADER_LEN));
    while let Some(len) = pop_outbound(link, out) {
        if len > max {
            // The session sizes fragments to att_mtu - 3 from the Connected it was given.
            println!("ble: dropped {}-byte notification above ATT MTU", len);
            continue;
        }
        server
            .link
            .rx
            .notify_raw(conn, &out[..len], false)
            .await
            .map_err(|_| BleError::Link)?;
    }
    Ok(())
}
