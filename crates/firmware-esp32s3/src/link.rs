//! Dev-only dual uplink (feature `wifi-dev`): Wi-Fi when it is up, the cellular modem
//! otherwise. Presents the same [`CellularModem`] interface to the main loop, so the
//! session code above it does not change.
// A method that belongs in the trait but is written beside it would never be called.
#![deny(dead_code)]

use embassy_time::{Duration, Instant};
use esp_println::println;
use rstart_core::{CellularModem, GnssFix, HalError, LinkKind, LinkPolicy};

use crate::wifi_link::{WifiError, WifiLink};

/// Longest the Wi-Fi socket setup (DHCP lease, DNS) may take (ms).
const WIFI_CONNECT_MS: u64 = 15_000;
/// How long Wi-Fi is skipped after it failed to carry a session (ms), so the device falls
/// back to cellular instead of retrying a Wi-Fi network that cannot reach the relay.
const WIFI_HOLD_MS: u64 = 5 * 60_000;
/// The same without cellular: only the time until the next try.
const WIFI_ONLY_HOLD_MS: u64 = 30_000;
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
pub struct DualLink<M> {
    modem: M,
    wifi: WifiLink,
    policy: LinkPolicy,
    /// Wi-Fi is skipped until this instant (set after Wi-Fi failed to carry a session).
    wifi_hold_until: Option<Instant>,
    /// Failed handshakes over Wi-Fi in a row.
    wifi_strikes: u8,
    /// The main loop knows that Wi-Fi is up.
    wifi_told: bool,
    /// `false`: the SIM side is never tried, and the modem only looks for satellites.
    has_cellular: bool,
}

impl<M> DualLink<M> {
    pub fn new(modem: M, wifi: WifiLink, has_cellular: bool) -> Self {
        Self {
            modem,
            wifi,
            policy: LinkPolicy::new(),
            wifi_hold_until: None,
            wifi_strikes: 0,
            wifi_told: false,
            has_cellular,
        }
    }

    fn wifi_usable(&self) -> bool {
        self.wifi.is_up() && !self.wifi_held()
    }

    /// Wi-Fi is down: its return is news. Without cellular it also ends a hold. With cellular it
    /// does not: a network that comes and goes without the relay behind it would block cellular.
    fn forget_wifi(&mut self) {
        self.wifi_told = false;
        if !self.has_cellular {
            self.wifi_hold_until = None;
            self.wifi_strikes = 0;
        }
    }

    /// Fails when the session goes over Wi-Fi, and that is gone.
    fn check_wifi(&mut self) -> Result<(), HalError> {
        if self.policy.active_link_ok(self.wifi.is_up()) {
            return Ok(());
        }
        self.policy.on_down();
        self.forget_wifi();
        Err(HalError::ModemError)
    }

    fn wifi_held(&self) -> bool {
        self.wifi_hold_until.is_some_and(|t| Instant::now() < t)
    }

    fn hold_wifi(&mut self) {
        let hold_ms = if self.has_cellular {
            WIFI_HOLD_MS
        } else {
            WIFI_ONLY_HOLD_MS
        };
        println!("link: wifi on hold for {} s", hold_ms / 1_000);
        self.wifi_hold_until = Some(Instant::now() + Duration::from_millis(hold_ms));
        self.wifi_strikes = 0;
    }
}

#[cfg(feature = "bench")]
impl DualLink<crate::boards::Modem> {
    /// Whether the modem's eDRX-off command was refused at power-on.
    pub fn edrx_disable_failed(&self) -> bool {
        self.modem.edrx_disable_failed()
    }

    pub async fn print_version_and_supply(&mut self) -> Result<(), HalError> {
        self.modem.print_version_and_supply().await
    }

    pub async fn ask_only(&mut self) -> Result<(), HalError> {
        self.modem.ask_only().await
    }

    pub async fn test_joining(&mut self) -> Result<(), HalError> {
        self.modem.test_joining().await
    }
}

impl<M: CellularModem> CellularModem for DualLink<M> {
    async fn power_on(&mut self) -> Result<(), HalError> {
        if self.wifi_usable() {
            // Wi-Fi carries the session, so the modem rests. A fix switches it on for itself.
            let _ = self.modem.power_off().await;
            if self.wifi.connect(WIFI_CONNECT_MS).await.is_ok() {
                self.policy.on_connected(LinkKind::Wifi);
                println!("link: wifi (heap free {} B)", esp_alloc::HEAP.free());
                return Ok(());
            }
            self.wifi.disconnect_socket();
            self.hold_wifi();
        }
        if !self.has_cellular {
            self.policy.on_down();
            return Err(HalError::ModemError);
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

    async fn before_restart(&mut self) {
        self.modem.before_restart().await;
    }

    async fn udp_send(&mut self, data: &[u8]) -> Result<(), HalError> {
        self.check_wifi()?;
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
        self.check_wifi()?;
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

    fn note_wake(&mut self) {
        self.modem.note_wake();
    }

    fn no_sim(&self) -> bool {
        !self.has_cellular || self.modem.no_sim()
    }

    async fn set_wifi(&mut self, on: bool) {
        self.wifi.set_on(on).await;
        if !on && self.policy.active() == Some(LinkKind::Wifi) {
            self.policy.on_down();
        }
    }

    fn take_link_up(&mut self) -> bool {
        if !self.wifi.is_up() {
            self.forget_wifi();
            return false;
        }
        let up = self.wifi_usable();
        let was_told = core::mem::replace(&mut self.wifi_told, up);
        up && !was_told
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
