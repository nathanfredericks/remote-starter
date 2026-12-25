//! Dev-only dual uplink (feature `wifi-dev`): Wi-Fi when it is up, the SIM7080G cellular
//! modem otherwise. Presents the same [`CellularModem`] interface to the main loop, so the
//! session code above it does not change.
// A method that belongs in the trait but is written beside it would never be called.
#![deny(dead_code)]

use embassy_time::{Duration, Instant, Timer};
use embedded_hal::digital::OutputPin;
use embedded_hal_async::i2c::I2c;
use embedded_io_async::{Read, Write};
use esp_println::println;
use rstart_core::{CellularModem, GnssFix, HalError, LinkKind, LinkPolicy};

use crate::sim7080g::Sim7080g;
use crate::wifi_link::{WifiError, WifiLink};

/// How long `power_on` waits for Wi-Fi to come up before it falls back to cellular (ms).
const WIFI_WAIT_MS: u64 = 10_000;
/// Poll interval while waiting for Wi-Fi (ms).
const WIFI_POLL_MS: u64 = 250;
/// Longest the Wi-Fi socket setup (DHCP lease, DNS) may take (ms).
const WIFI_CONNECT_MS: u64 = 15_000;
/// How long Wi-Fi is skipped after it failed to carry a session (ms), so the device falls
/// back to cellular instead of retrying a Wi-Fi network that cannot reach the relay.
const WIFI_HOLD_MS: u64 = 5 * 60_000;
/// Failed handshakes over Wi-Fi in a row before Wi-Fi is put on hold.
const WIFI_MAX_STRIKES: u8 = 2;
/// Longest time between two keepalives over Wi-Fi (ms): home routers drop an idle UDP mapping
/// after 30-120 s, and this traffic is not metered.
const WIFI_KEEPALIVE_MS: u64 = 25_000;

/// Maps a Wi-Fi failure onto the closest [`HalError`]: a timeout stays a timeout, every
/// other failure is reported like a modem transport error.
fn map_wifi(e: WifiError) -> HalError {
    match e {
        WifiError::Timeout => HalError::Timeout,
        WifiError::NotUp | WifiError::Dns | WifiError::Send => HalError::ModemError,
    }
}

/// Wi-Fi uplink with the cellular modem as fallback and as the GNSS source.
pub struct DualLink<'a, U, P, D, I> {
    modem: Sim7080g<'a, U, P, D, I>,
    wifi: WifiLink,
    policy: LinkPolicy,
    /// Wi-Fi is skipped until this instant (set after Wi-Fi failed to carry a session).
    wifi_hold_until: Option<Instant>,
    /// Failed handshakes over Wi-Fi in a row.
    wifi_strikes: u8,
}

impl<'a, U, P, D, I> DualLink<'a, U, P, D, I> {
    pub fn new(modem: Sim7080g<'a, U, P, D, I>, wifi: WifiLink) -> Self {
        Self {
            modem,
            wifi,
            policy: LinkPolicy::new(),
            wifi_hold_until: None,
            wifi_strikes: 0,
        }
    }

    fn wifi_held(&self) -> bool {
        self.wifi_hold_until.is_some_and(|t| Instant::now() < t)
    }

    fn hold_wifi(&mut self) {
        println!("link: wifi on hold for 5 min");
        self.wifi_hold_until = Some(Instant::now() + Duration::from_millis(WIFI_HOLD_MS));
        self.wifi_strikes = 0;
    }

    /// Whether the modem's eDRX-off command was refused at power-on.
    #[cfg(feature = "bench")]
    pub fn edrx_disable_failed(&self) -> bool {
        self.modem.edrx_disable_failed()
    }
}

impl<'a, U, P, D, I> CellularModem for DualLink<'a, U, P, D, I>
where
    U: Read + Write,
    P: OutputPin,
    D: OutputPin,
    I: I2c,
{
    async fn power_on(&mut self) -> Result<(), HalError> {
        // Give a Wi-Fi join that is still in progress a short chance before paying for a
        // cellular attach.
        let use_wifi = !self.wifi_held();
        let mut waited = 0;
        while use_wifi && !self.wifi.is_up() && waited < WIFI_WAIT_MS {
            Timer::after(Duration::from_millis(WIFI_POLL_MS)).await;
            waited += WIFI_POLL_MS;
        }
        if use_wifi && self.wifi.is_up() {
            // GNSS is optional: a silent modem never fails the Wi-Fi link.
            if self.modem.power_on_gnss_only().await.is_err() {
                println!("link: modem not ready for GNSS");
            }
            if self.wifi.connect(WIFI_CONNECT_MS).await.is_ok() {
                self.policy.on_connected(LinkKind::Wifi);
                println!("link: wifi (heap free {} B)", esp_alloc::HEAP.free());
                return Ok(());
            }
            self.wifi.disconnect_socket();
            self.hold_wifi();
        }
        match self.modem.power_on().await {
            Ok(()) => {
                self.policy.on_connected(LinkKind::Cellular);
                println!("link: cellular");
                Ok(())
            }
            Err(e) => {
                self.policy.on_down();
                Err(e)
            }
        }
    }

    async fn power_off(&mut self) -> Result<(), HalError> {
        self.wifi.disconnect_socket();
        self.policy.on_down();
        self.modem.power_off().await
    }

    async fn cut_supply(&mut self) -> Result<(), HalError> {
        self.modem.cut_supply().await
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        if !self.policy.active_link_ok(self.wifi.is_up()) {
            self.policy.on_down();
            return Err(HalError::ModemError);
        }
        match self.policy.active() {
            Some(LinkKind::Wifi) => self.wifi.udp_send(data).await.map_err(|e| {
                self.policy.on_down();
                map_wifi(e)
            }),
            Some(LinkKind::Cellular) => self.modem.udp_send(data).await,
            // Never fall through to the modem: its send would reopen the cellular socket.
            None => Err(HalError::ModemError),
        }
    }

    async fn udp_recv(&mut self, buf: &mut [u8]) -> Result<usize, HalError> {
        if !self.policy.active_link_ok(self.wifi.is_up()) {
            self.policy.on_down();
            return Err(HalError::ModemError);
        }
        match self.policy.active() {
            Some(LinkKind::Wifi) => self.wifi.udp_recv(buf).await.map_err(|e| {
                self.policy.on_down();
                map_wifi(e)
            }),
            Some(LinkKind::Cellular) => self.modem.udp_recv(buf).await,
            None => Err(HalError::ModemError),
        }
    }

    async fn acquire_gnss_fix(&mut self, timeout_ms: u32) -> Result<Option<GnssFix>, HalError> {
        self.modem.acquire_gnss_fix(timeout_ms).await
    }

    fn no_sim(&self) -> bool {
        self.modem.no_sim()
    }

    fn metered(&self) -> bool {
        self.policy.metered()
    }

    /// Repeated failures over Wi-Fi (associated, but the relay is not reachable) put Wi-Fi on
    /// hold, so the next attempts use cellular.
    fn note_session(&mut self, ok: bool) {
        if self.policy.active() != Some(LinkKind::Wifi) {
            return;
        }
        if ok {
            self.wifi_strikes = 0;
            return;
        }
        self.wifi_strikes = self.wifi_strikes.saturating_add(1);
        self.wifi.disconnect_socket();
        self.policy.on_down();
        if self.wifi_strikes >= WIFI_MAX_STRIKES {
            self.hold_wifi();
        }
    }

    fn should_switch(&self) -> bool {
        !self.wifi_held() && self.policy.should_switch(self.wifi.is_up())
    }

    async fn release_cellular_data(&mut self) {
        self.policy.on_down();
        self.modem.release_cellular_data().await;
    }

    fn max_keepalive_ms(&self) -> Option<u64> {
        (!self.metered()).then_some(WIFI_KEEPALIVE_MS)
    }
}
