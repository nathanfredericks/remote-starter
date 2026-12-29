//! Compile-time provisioning and board hardware configuration for `firmware-esp32s3`.
//!
//! Reads provisioning parameters via `option_env!`:
//! - `RSTART_APN` (cellular access point name)
//! - `RSTART_RELAY_HOST`
//! - `RSTART_RELAY_PORT` (default `4141`)
//! - `RSTART_DEVICE_ID_HEX` (16 hex chars = 8 bytes)
//! - `RSTART_DEVICE_STATIC_PRIV_HEX` (64 hex chars = 32 bytes)
//! - `RSTART_SERVER_STATIC_PUB_HEX` (64 hex chars = 32 bytes)
//! - `RSTART_CLIENT_VERIFYING_PUB_HEX` (64 hex chars = 32 bytes)
//! - `RSTART_OTA_VERIFYING_PUB_HEX` (64 hex chars = 32 bytes)
//! - `RSTART_BLE_CLIENT_STATIC_PUB_HEX` (64 hex chars = 32 bytes)
//! - `VBAT_CAL_READ1_MV`, `VBAT_CAL_TRUE1_MV`, and the same for points 2 and 3 (three-point
//!   battery-voltage calibration: what the firmware read, and what the meter read)
//! - `RSTART_HS_CAN_LISTEN_ONLY` (`1`: never send on the engine bus)
//! - `RSTART_MCP2515_CRYSTAL_HZ` (`8000000`, the default, or `16000000`: read off the crystal
//!   can)
//! - `RSTART_MS_CAN_BITRATE` (body-bus bit rate, default `125000`)
//! - `RSTART_NTC_REF_C_X10` (temperature at which the cabin thermistor measures 10 kΩ, in
//!   tenths of a degree C, default `250`)
//! - `RSTART_WIFI_SSID`, `RSTART_WIFI_PASS` (only with the dev-only `wifi-dev` feature, where
//!   both are required; WPA2-Personal)
//! - `RSTART_CELLULAR` (`on`, the default, or `off`: never tries the SIM card. Only with
//!   `wifi-dev`)
//!
//! Every key, the device id, the APN and the relay host are required, and neither verifying
//! key may be the placeholder. Only a `bench` build may go without them: it uses placeholders
//! and lists them at boot.

#[cfg(all(feature = "bench", feature = "prod-secure"))]
compile_error!(
    "Feature `bench` (USB console, placeholder keys) must never be built with `prod-secure`."
);

#[cfg(all(feature = "wifi-dev", feature = "prod-secure"))]
compile_error!("Feature `wifi-dev` is a development-only Wi-Fi uplink and must never be built with `prod-secure`.");

use esp_println::println;
use rstart_core::clock::BOOT_BASE_MS;
use rstart_core::{NtcConfig, VbatCalibration};

const fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("invalid hex character in provisioning env var"),
    }
}

const fn parse_hex_bytes<const N: usize>(s: &str) -> [u8; N] {
    let bytes = s.as_bytes();
    assert!(
        bytes.len() == N * 2,
        "provisioning hex string length mismatch"
    );
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = (hex_nibble(bytes[2 * i]) << 4) | hex_nibble(bytes[2 * i + 1]);
        i += 1;
    }
    out
}

const fn parse_u16_const(s: &str) -> u16 {
    let val = parse_u32_const(s);
    assert!(val <= u16::MAX as u32, "u16 overflow");
    val as u16
}

const fn parse_u32_const(s: &str) -> u32 {
    let bytes = s.as_bytes();
    assert!(!bytes.is_empty(), "empty u32 env var");
    let mut val = 0u64;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        assert!(b >= b'0' && b <= b'9', "invalid u32 digit");
        val = val * 10 + (b - b'0') as u64;
        assert!(val <= u32::MAX as u64, "u32 overflow");
        i += 1;
    }
    val as u32
}

/// A setting that only a `bench` build may go without. The car needs it, and some are missed
/// only on the day they are used, such as the key for the Bluetooth update.
macro_rules! required {
    ($name:literal, $placeholder:expr) => {
        match option_env!($name) {
            Some(v) => v,
            None if cfg!(feature = "bench") => $placeholder,
            None => panic!(concat!(
                $name,
                " is not set: only a `bench` build can do without it"
            )),
        }
    };
}

/// Prints which of the [`required`] settings this `bench` build fills with a placeholder.
#[cfg(feature = "bench")]
macro_rules! print_unset {
    ($($name:literal),*) => {
        $(if option_env!($name).is_none() {
            println!(concat!($name, " is not set: using a placeholder"));
        })*
    };
}

/// Wi-Fi network name for the dev-only uplink. `build.rs` requires it.
#[cfg(feature = "wifi-dev")]
pub const RSTART_WIFI_SSID: &str = env!("RSTART_WIFI_SSID");

/// The network's WPA2 key as 64 hex digits, which `build.rs` makes from `RSTART_WIFI_PASS`.
#[cfg(feature = "wifi-dev")]
pub const WIFI_KEY_HEX: &str = env!("RSTART_WIFI_KEY_HEX");

/// `false`: the SIM card is never tried, and only Wi-Fi reaches the relay.
pub const HAS_CELLULAR: bool = match option_env!("RSTART_CELLULAR") {
    None => true,
    Some(v) => match v.as_bytes() {
        b"on" => true,
        b"off" => false,
        _ => panic!("RSTART_CELLULAR must be on or off"),
    },
};

const _: () = assert!(
    HAS_CELLULAR || cfg!(feature = "wifi-dev"),
    "RSTART_CELLULAR=off needs the wifi-dev feature: the car build has no other link"
);

/// Cellular APN, named by the SIM card's provider.
pub const RSTART_APN: &str = required!("RSTART_APN", "internet");

/// Relay UDP host (domain name or IPv4 address).
pub const RSTART_RELAY_HOST: &str = required!("RSTART_RELAY_HOST", "relay.dev.invalid");

const _: () = assert!(
    !RSTART_RELAY_HOST.is_empty() && !RSTART_APN.is_empty(),
    "RSTART_RELAY_HOST and RSTART_APN must not be empty"
);

/// Relay UDP port (default `4141`).
pub const RSTART_RELAY_PORT: u16 = match option_env!("RSTART_RELAY_PORT") {
    Some(v) => parse_u16_const(v),
    None => 4141,
};

/// 8-byte unique device identifier bound into UDP transport framing and Ed25519 commands.
pub const RSTART_DEVICE_ID: [u8; 8] =
    parse_hex_bytes::<8>(required!("RSTART_DEVICE_ID_HEX", "0102030405060708"));

/// 32-byte Noise-IK device static X25519 private key.
pub const RSTART_DEVICE_STATIC_PRIV: [u8; 32] = parse_hex_bytes::<32>(required!(
    "RSTART_DEVICE_STATIC_PRIV_HEX",
    "1111111111111111111111111111111111111111111111111111111111111111"
));

/// 32-byte Noise-IK relay server static X25519 public key.
pub const RSTART_SERVER_STATIC_PUB: [u8; 32] = parse_hex_bytes::<32>(required!(
    "RSTART_SERVER_STATIC_PUB_HEX",
    "2222222222222222222222222222222222222222222222222222222222222222"
));

/// 32-byte Noise-IK BLE OTA client static X25519 public key.
pub const RSTART_BLE_CLIENT_STATIC_PUB: [u8; 32] = parse_hex_bytes::<32>(required!(
    "RSTART_BLE_CLIENT_STATIC_PUB_HEX",
    "3333333333333333333333333333333333333333333333333333333333333333"
));

/// Placeholder Ed25519 verifying key: the public key of the all-zero seed, so anyone can
/// sign with it. Only a `bench` build may carry it.
const PLACEHOLDER_VERIFYING_PUB_HEX: &str =
    "3b6a27bcceb6a42d62a3a8d02a6f0d73653215771de243a63ac048a18b59da29";

const fn verifying_key(hex: &str) -> [u8; 32] {
    let key = parse_hex_bytes::<32>(hex);
    let placeholder = parse_hex_bytes::<32>(PLACEHOLDER_VERIFYING_PUB_HEX);
    let mut same = true;
    let mut i = 0;
    while i < key.len() {
        same = same && key[i] == placeholder[i];
        i += 1;
    }
    assert!(
        cfg!(feature = "bench") || !same,
        "this verifying key is the placeholder: only a `bench` build may use it"
    );
    key
}

/// 32-byte client Ed25519 verifying public key for authenticated remote commands.
pub const RSTART_CLIENT_VERIFYING_PUB: [u8; 32] = verifying_key(required!(
    "RSTART_CLIENT_VERIFYING_PUB_HEX",
    PLACEHOLDER_VERIFYING_PUB_HEX
));

/// 32-byte offline OTA signing Ed25519 verifying public key.
pub const RSTART_OTA_VERIFYING_PUB: [u8; 32] = verifying_key(required!(
    "RSTART_OTA_VERIFYING_PUB_HEX",
    PLACEHOLDER_VERIFYING_PUB_HEX
));

const fn optional_u16(value: Option<&str>) -> Option<u16> {
    match value {
        Some(v) => Some(parse_u16_const(v)),
        None => None,
    }
}

/// Three-point `VBAT_SENSE` calibration, lowest voltage first.
///
/// Without the variables it changes nothing. The battery reading must come out within 0.3 V of
/// the meter; if it does not, set the six `VBAT_CAL_*` build variables from three readings.
///
/// Unproven: meter and log at about 11.5, 12.6 and 14.4 V (docs/checks.md).
pub const VBAT_CALIBRATION: VbatCalibration = VbatCalibration::new([
    (
        optional_u16(option_env!("VBAT_CAL_READ1_MV")),
        optional_u16(option_env!("VBAT_CAL_TRUE1_MV")),
    ),
    (
        optional_u16(option_env!("VBAT_CAL_READ2_MV")),
        optional_u16(option_env!("VBAT_CAL_TRUE2_MV")),
    ),
    (
        optional_u16(option_env!("VBAT_CAL_READ3_MV")),
        optional_u16(option_env!("VBAT_CAL_TRUE3_MV")),
    ),
]);

/// The cabin sensor's divider and thermistor, with the temperature at which this thermistor
/// measures 10 kΩ (docs/build.md, "Cabin sensor").
pub const CABIN_NTC: NtcConfig = {
    let c_x10 = match option_env!("RSTART_NTC_REF_C_X10") {
        Some(v) => parse_u16_const(v),
        None => NtcConfig::default_config().ntc_t_c_x10 as u16,
    };
    assert!(
        c_x10 >= 150 && c_x10 <= 350,
        "RSTART_NTC_REF_C_X10 must be 150 to 350 (15.0 to 35.0 C)"
    );
    NtcConfig {
        ntc_t_c_x10: c_x10 as i16,
        ..NtcConfig::default_config()
    }
};

/// `MCP2515` crystal frequency in Hz: 8 MHz by default. With a wrong value the chip answers
/// but reads no frame, as if the body bus were asleep.
pub const MCP2515_CRYSTAL_HZ: u32 = {
    let hz = match option_env!("RSTART_MCP2515_CRYSTAL_HZ") {
        Some(v) => parse_u32_const(v),
        None => 8_000_000,
    };
    assert!(
        hz == 8_000_000 || hz == 16_000_000,
        "RSTART_MCP2515_CRYSTAL_HZ must be 8000000 or 16000000"
    );
    hz
};

/// Body-bus (MS-CAN) bit rate in bit/s (125 kbit/s on the 2009 sedan this was designed for).
pub const MS_CAN_BITRATE: u32 = match option_env!("RSTART_MS_CAN_BITRATE") {
    Some(v) => parse_u32_const(v),
    None => 125_000,
};

/// `true` when the module only listens on the engine bus, for a transceiver that cannot send. It
/// then sends no request and no acknowledgement, and cannot start the engine
/// ([`rstart_core::CanProfileConfig::listen_only`]).
pub const HS_CAN_LISTEN_ONLY: bool = match option_env!("RSTART_HS_CAN_LISTEN_ONLY") {
    Some(v) => parse_u32_const(v) != 0,
    None => false,
};

/// Prints what this image was built with: a value lost with an old shell shows nowhere else.
pub fn print_settings() {
    println!(
        "relay {}:{}, APN {}, device {:02x?}",
        RSTART_RELAY_HOST, RSTART_RELAY_PORT, RSTART_APN, RSTART_DEVICE_ID
    );
    println!("battery calibration: {:?}", VBAT_CALIBRATION);
    println!(
        "cabin thermistor: 10 kohm at {} tenths of a degree C",
        CABIN_NTC.ntc_t_c_x10
    );
    println!(
        "body bus: {} Hz crystal, {} bit/s",
        MCP2515_CRYSTAL_HZ, MS_CAN_BITRATE
    );
    if HS_CAN_LISTEN_ONLY {
        println!("engine bus: listen only, no remote start");
    }
    if !HAS_CELLULAR {
        println!("cellular: off, Wi-Fi only");
    }
    #[cfg(feature = "bench")]
    print_unset!(
        "RSTART_APN",
        "RSTART_RELAY_HOST",
        "RSTART_DEVICE_ID_HEX",
        "RSTART_DEVICE_STATIC_PRIV_HEX",
        "RSTART_SERVER_STATIC_PUB_HEX",
        "RSTART_BLE_CLIENT_STATIC_PUB_HEX",
        "RSTART_CLIENT_VERIFYING_PUB_HEX",
        "RSTART_OTA_VERIFYING_PUB_HEX"
    );
}

/// Current firmware version embedded in the image.
pub const FIRMWARE_VERSION: u32 = 1;

/// Which build this is, as text in the image: `rstart-ble-ota` signs and sends only the car's.
pub const BUILD_MARKER: &str = if crate::testbuild::ACTIVE {
    "RSTART-BUILD:test"
} else if cfg!(feature = "wifi-dev") {
    "RSTART-BUILD:wifi-dev"
} else if cfg!(feature = "bench") {
    "RSTART-BUILD:bench"
} else {
    rstart_proto::CAR_BUILD_MARKER
};

/// Monotonic time (ms) for `rstart-core`: [`BOOT_BASE_MS`] plus the uptime. Every time given
/// to a core controller comes from here, so all of them share one time domain.
#[inline]
pub fn mono_now_ms() -> u64 {
    BOOT_BASE_MS + embassy_time::Instant::now().as_millis()
}

/// The addresses, times and calibration of this board.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BoardHardwareConfig {
    /// 7-bit I2C address of the X-Powers AXP2101 PMU on I2C0 (`0x34`).
    pub axp2101_addr: u8,
    /// 7-bit I2C address of the Microchip MCP23017 relay expander on I2C1 (`0x20`).
    pub mcp23017_addr: u8,
    /// Upper resistor of the `VBAT_SENSE` voltage divider in kΩ (`470 kΩ`).
    pub vbat_r_top_kohm: u32,
    /// Lower leg of the `VBAT_SENSE` voltage divider in kΩ (one 51 kΩ).
    pub vbat_r_bot_kohm: u32,
    /// Three-point battery-voltage calibration (see [`VBAT_CALIBRATION`]).
    pub vbat_cal: VbatCalibration,
    /// `MCP2515` crystal frequency in Hz (see [`MCP2515_CRYSTAL_HZ`]).
    pub mcp2515_crystal_hz: u32,
    /// Body-bus bit rate in bit/s (see [`MS_CAN_BITRATE`]).
    pub ms_can_bitrate: u32,
    /// Hardware `MWDT0` (`TIMG0`) watchdog timeout in milliseconds (`15_000 ms`).
    pub watchdog_timeout_ms: u64,
    /// Deep-sleep wakeup timer duration during `< 11.60 V` self-hibernation in seconds (`14_400 s` = 4 h).
    pub hibernate_sleep_secs: u32,
    /// Active/normal keepalive cap in milliseconds (`60_000 ms` = 60 s).
    pub keepalive_active_ms: u64,
    /// Maximum GNSS fix acquisition timeout in milliseconds (`30_000 ms`).
    pub gnss_acquire_timeout_ms: u32,
    /// Maximum safety supervision loop sleep tick in milliseconds (`5 ms`).
    pub safety_tick_ms: u64,
}

impl BoardHardwareConfig {
    /// Returns the default hardware configuration for the LilyGo T-SIM7080G-S3 carrier board.
    pub const fn default_config() -> Self {
        Self {
            axp2101_addr: crate::axp2101::AXP2101_ADDR,
            mcp23017_addr: crate::mcp23017::MCP23017_ADDR,
            vbat_r_top_kohm: crate::inputs_adc::VBAT_R_TOP_KOHM,
            vbat_r_bot_kohm: crate::inputs_adc::VBAT_R_BOT_KOHM,
            vbat_cal: VBAT_CALIBRATION,
            mcp2515_crystal_hz: MCP2515_CRYSTAL_HZ,
            ms_can_bitrate: MS_CAN_BITRATE,
            watchdog_timeout_ms: 15_000,
            hibernate_sleep_secs: 4 * 3600,
            keepalive_active_ms: 60_000,
            gnss_acquire_timeout_ms: 30_000,
            safety_tick_ms: 5,
        }
    }
}
