//! Dev-only Wi-Fi station uplink (feature `wifi-dev`): joins the network named by
//! `RSTART_WIFI_SSID`, gets an address by DHCP and carries the relay's
//! UDP datagrams. Never ships: the feature cannot be combined with `prod-secure`.
//!
//! [`init`] spawns two tasks (the radio with its join/rejoin loop, and the network stack runner)
//! and returns a [`WifiLink`]. The main loop switches the radio on with `set_on`, and then uses the
//! link like a datagram modem: `connect`, then `udp_send` / `udp_recv` (non-blocking),
//! `disconnect_socket` to start over.

use core::task::Poll;

use embassy_executor::Spawner;
use embassy_futures::poll_once;
use embassy_futures::select::select;
use embassy_net::dns::DnsQueryType;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{
    Config as NetConfig, IpAddress, IpEndpoint, Ipv4Address, Runner, Stack, StackResources,
};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{with_timeout, Duration, Instant, Timer};
use esp_hal::peripherals::WIFI;
use esp_println::println;
use esp_radio::wifi::sta::{ScanMethod, StationConfig};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, ControllerConfig, Interface, PowerSaveMode, WifiController,
    WifiError as WifiDriverError,
};
use static_cell::StaticCell;

use crate::config;

const SOCKET_BUF: usize = 1600;
const META_SLOTS: usize = 4;
/// Longest a single send may wait for room in the transmit buffer.
const SEND_TIMEOUT_MS: u64 = 1_000;
/// Longest the DNS lookup of the relay host may take.
const DNS_TIMEOUT_MS: u64 = 5_000;
/// The country whose radio rules apply.
const COUNTRY: &[u8; 2] = b"CA";
/// 15 dBm. More than 16 dBm makes some boards fail to join.
const TX_POWER_QUARTER_DBM: i8 = 60;
/// Longest a join may take, the scan of every channel included.
const JOIN_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest the end of a join that took too long may take.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const AFTER_LOSS: Duration = Duration::from_secs(1);
const BETWEEN_JOINS: Duration = Duration::from_secs(5);

/// Why a [`WifiLink`] call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiError {
    /// No association or no DHCP lease, or `connect` has not succeeded yet.
    NotUp,
    /// The network did not come up (or the send did not fit) in time.
    Timeout,
    /// The relay host did not resolve to an IPv4 address.
    Dns,
    /// The datagram could not be queued.
    Send,
}

struct SocketBufs {
    rx_meta: [PacketMetadata; META_SLOTS],
    rx: [u8; SOCKET_BUF],
    tx_meta: [PacketMetadata; META_SLOTS],
    tx: [u8; SOCKET_BUF],
}

static RESOURCES: StaticCell<StackResources<4>> = StaticCell::new();
static BUFS: StaticCell<SocketBufs> = StaticCell::new();

/// Handle to the Wi-Fi uplink, owned by the main loop.
pub struct WifiLink {
    stack: Stack<'static>,
    socket: UdpSocket<'static>,
    relay: Option<IpEndpoint>,
    /// Without its task the radio stays off.
    has_task: bool,
}

/// What [`WifiLink::set_on`] asks of [`wifi_task`], and the task's answer once it is done.
static WANTED: Signal<CriticalSectionRawMutex, bool> = Signal::new();
static DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Spawns the tasks of the radio and of the IP stack. The radio stays off until
/// [`WifiLink::set_on`]. Its driver takes its memory from the heap of `ble_driver::init_heap`.
pub fn init(spawner: &Spawner, wifi: WIFI<'static>) -> WifiLink {
    let seed = {
        let rng = esp_hal::rng::Rng::new();
        (u64::from(rng.random()) << 32) | u64::from(rng.random())
    };
    let (stack, runner) = embassy_net::new(
        Interface::station(),
        NetConfig::dhcpv4(Default::default()),
        RESOURCES.init(StackResources::new()),
        seed,
    );

    let has_task = match wifi_task(wifi) {
        Ok(token) => {
            spawner.spawn(token);
            true
        }
        Err(_) => {
            println!("wifi: radio task did not start");
            false
        }
    };
    match net_task(runner) {
        Ok(token) => spawner.spawn(token),
        Err(_) => println!("wifi: net task did not start"),
    }

    let b = BUFS.init(SocketBufs {
        rx_meta: [PacketMetadata::EMPTY; META_SLOTS],
        rx: [0; SOCKET_BUF],
        tx_meta: [PacketMetadata::EMPTY; META_SLOTS],
        tx: [0; SOCKET_BUF],
    });
    let socket = UdpSocket::new(stack, &mut b.rx_meta, &mut b.rx, &mut b.tx_meta, &mut b.tx);
    WifiLink {
        stack,
        socket,
        relay: None,
        has_task,
    }
}

/// Owns the radio for the life of the program. It starts and stops it only when asked to, because
/// both hold the CPU, and with it the safety tick.
#[embassy_executor::task]
async fn wifi_task(mut wifi: WIFI<'static>) {
    loop {
        if !WANTED.wait().await {
            DONE.signal(());
            continue;
        }
        let began = Instant::now();
        let radio = start_radio(wifi.reborrow());
        println!("wifi: start took {} ms", began.elapsed().as_millis());
        DONE.signal(());
        let radio = match radio {
            Ok(radio) => radio,
            // The next request to switch it on tries again.
            Err(e) => {
                println!("wifi: start failed: {:?}", e);
                continue;
            }
        };
        // The end of this drops the radio, which switches it off.
        let until_unwanted = async {
            while WANTED.wait().await {
                DONE.signal(());
            }
        };
        select(stay_joined(radio), until_unwanted).await;
        println!("wifi: off (heap free {} B)", esp_alloc::HEAP.free());
        DONE.signal(());
    }
}

/// The radio, with the network set but not joined.
fn start_radio(wifi: WIFI<'_>) -> Result<WifiController<'_>, WifiDriverError> {
    // 64 hex digits are the key itself. From a password the driver would compute it at the first
    // join, which can come with an output on, and hold up the safety tick for about a second.
    let key = config::WIFI_KEY_HEX.try_into()?;
    let station = StationConfig::default()
        .with_ssid(config::RSTART_WIFI_SSID.try_into()?)
        .with_authentication(AuthenticationMethodConfig::Wpa2Personal(key))
        // A large network has many access points of one name: the strongest, not the first one found.
        .with_scan_method(ScanMethod::AllChannels);
    let mut radio = WifiController::new(
        wifi,
        ControllerConfig::default()
            .with_country_info(*COUNTRY)
            .with_static_rx_buf_num(4)
            .with_dynamic_rx_buf_num(8)
            .with_dynamic_tx_buf_num(8)
            .with_initial_config(Config::Station(station)),
    )?;
    // Asleep between the beacons. A datagram for the car waits for the next one.
    radio.set_power_saving(PowerSaveMode::Minimum)?;
    // Every start resets it to 5 dBm.
    radio.set_max_tx_power(TX_POWER_QUARTER_DBM)?;
    Ok(radio)
}

/// Joins the network, again after every loss.
async fn stay_joined(mut radio: WifiController<'_>) {
    loop {
        match with_timeout(JOIN_TIMEOUT, radio.connect_async()).await {
            Ok(Ok(_)) => {
                println!("wifi: joined, {} dBm", radio.rssi().unwrap_or(0));
                let _ = radio.wait_for_disconnect_async().await;
                println!("wifi: lost");
                Timer::after(AFTER_LOSS).await;
                continue;
            }
            Ok(Err(e)) => println!("wifi: join failed: {:?}", e),
            Err(_) => {
                println!("wifi: join timed out");
                let _ = with_timeout(DISCONNECT_TIMEOUT, radio.disconnect_async()).await;
            }
        }
        Timer::after(BETWEEN_JOINS).await;
    }
}

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

impl WifiLink {
    /// Switches the radio on or off, and returns once that is done. It holds the CPU meanwhile,
    /// so no output may be on. The join follows in the background.
    pub async fn set_on(&mut self, on: bool) {
        if !on {
            self.disconnect_socket();
        }
        if self.has_task {
            DONE.reset();
            WANTED.signal(on);
            DONE.wait().await;
        }
    }

    /// `true` while the station is associated and holds an IPv4 configuration.
    pub fn is_up(&self) -> bool {
        self.stack.is_link_up() && self.stack.is_config_up()
    }

    /// Wait up to `timeout_ms` for the DHCP lease, resolve the relay host (an IPv4 literal
    /// skips DNS) and open the UDP socket towards it.
    pub async fn connect(&mut self, timeout_ms: u64) -> Result<(), WifiError> {
        with_timeout(
            Duration::from_millis(timeout_ms),
            self.stack.wait_config_up(),
        )
        .await
        .map_err(|_| WifiError::Timeout)?;

        let addr = match config::RSTART_RELAY_HOST.parse::<core::net::Ipv4Addr>() {
            Ok(a) => Ipv4Address::from(a.octets()),
            Err(_) => {
                let found = with_timeout(
                    Duration::from_millis(DNS_TIMEOUT_MS),
                    self.stack
                        .dns_query(config::RSTART_RELAY_HOST, DnsQueryType::A),
                )
                .await
                .map_err(|_| WifiError::Timeout)?
                .map_err(|_| WifiError::Dns)?;
                match found.iter().next() {
                    Some(IpAddress::Ipv4(a)) => *a,
                    _ => return Err(WifiError::Dns),
                }
            }
        };
        let relay = IpEndpoint::new(IpAddress::Ipv4(addr), config::RSTART_RELAY_PORT);

        self.socket.close();
        self.socket.bind(0).map_err(|_| WifiError::Send)?;
        self.relay = Some(relay);
        println!("wifi: relay endpoint ready");
        Ok(())
    }

    /// Queue one datagram to the relay. Fails when `connect` has not succeeded or the link
    /// is down.
    pub async fn udp_send(&mut self, data: &[u8]) -> Result<(), WifiError> {
        let relay = self.relay.ok_or(WifiError::NotUp)?;
        if !self.is_up() {
            return Err(WifiError::NotUp);
        }
        match with_timeout(
            Duration::from_millis(SEND_TIMEOUT_MS),
            self.socket.send_to(data, relay),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(WifiError::Send),
            Err(_) => Err(WifiError::Timeout),
        }
    }

    /// Take one queued datagram from the relay into `buf` without waiting. `Ok(0)` means
    /// nothing was queued (or the datagram came from somewhere else and was dropped).
    pub async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, WifiError> {
        let relay = self.relay.ok_or(WifiError::NotUp)?;
        if !self.is_up() {
            return Err(WifiError::NotUp);
        }
        match poll_once(self.socket.recv_from(buf)) {
            Poll::Pending => Ok(0),
            Poll::Ready(Ok((n, meta))) => {
                if meta.endpoint == relay {
                    Ok(n)
                } else {
                    Ok(0)
                }
            }
            // Larger than `buf`: smoltcp has already dropped it. Not a link failure.
            Poll::Ready(Err(embassy_net::udp::RecvError::Truncated)) => Ok(0),
        }
    }

    /// Close the socket and forget the relay address, so the next `connect` resolves again.
    pub fn disconnect_socket(&mut self) {
        self.socket.close();
        self.relay = None;
    }
}
