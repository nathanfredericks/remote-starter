//! Dev-only Wi-Fi station uplink (feature `wifi-dev`): joins the network named by
//! `RSTART_WIFI_SSID` / `RSTART_WIFI_PASS`, gets an address by DHCP and carries the relay's
//! UDP datagrams. Never ships: the feature cannot be combined with `prod-secure`.
//!
//! [`init`] spawns two tasks (the Wi-Fi join/rejoin loop and the network stack runner) and
//! returns a [`WifiLink`] that the main loop uses like a datagram modem: `connect`, then
//! `udp_send` / `udp_recv` (non-blocking), `disconnect_socket` to start over.

use core::task::Poll;

use embassy_executor::Spawner;
use embassy_futures::poll_once;
use embassy_net::dns::DnsQueryType;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{
    Config as NetConfig, IpAddress, IpEndpoint, Ipv4Address, Runner, Stack, StackResources,
};
use embassy_time::{with_timeout, Duration, Timer};
use esp_println::println;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, ControllerConfig, Interface, WifiController,
};
use static_cell::StaticCell;

use crate::config;

const SOCKET_BUF: usize = 1600;
const META_SLOTS: usize = 4;
/// Longest a single send may wait for room in the transmit buffer.
const SEND_TIMEOUT_MS: u64 = 1_000;
/// Longest the DNS lookup of the relay host may take.
const DNS_TIMEOUT_MS: u64 = 5_000;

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
}

/// Bring up the Wi-Fi driver and the IP stack and spawn their tasks. Needs the heap from
/// `ble_driver::init_heap` to be set up first. The join starts at once and repeats after
/// every loss.
pub fn init(spawner: &Spawner, wifi: esp_hal::peripherals::WIFI<'static>) -> WifiLink {
    let station = StationConfig::default()
        .with_ssid(
            config::RSTART_WIFI_SSID
                .try_into()
                .expect("wifi: SSID too long"),
        )
        .with_authentication(AuthenticationMethodConfig::Wpa2Personal(
            config::RSTART_WIFI_PASS
                .try_into()
                .expect("wifi: password too long"),
        ));
    let controller = WifiController::new(
        wifi,
        ControllerConfig::default().with_initial_config(Config::Station(station)),
    )
    .expect("wifi: controller init failed");
    // PowerSaveMode::None is the default; the link stays awake for the 250 ms polling.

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

    match wifi_task(controller) {
        Ok(token) => spawner.spawn(token),
        Err(_) => println!("wifi: join task did not start"),
    }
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
    }
}

#[embassy_executor::task]
async fn wifi_task(mut controller: WifiController<'static>) {
    loop {
        match controller.connect_async().await {
            Ok(_) => {
                println!("wifi: joined");
                let _ = controller.wait_for_disconnect_async().await;
                println!("wifi: lost");
                Timer::after(Duration::from_secs(1)).await;
            }
            Err(e) => {
                println!("wifi: join failed: {:?}", e);
                Timer::after(Duration::from_secs(5)).await;
            }
        }
    }
}

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

impl WifiLink {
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
