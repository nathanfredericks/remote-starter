//! Checks the two Ed25519 verifying keys. About half of all 32-byte values are not a public
//! key; the image would start, find that out and panic, on every boot.
//!
//! For `wifi-dev` it also makes the key of the Wi-Fi network from its name and password. The
//! module would take about a second for that, in which the safety tick stands still.

use ed25519_dalek::VerifyingKey;
use sha1::Sha1;

fn main() {
    for name in [
        "RSTART_CLIENT_VERIFYING_PUB_HEX",
        "RSTART_OTA_VERIFYING_PUB_HEX",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
        // `src/config.rs` decides whether the build may go without it.
        let Ok(hex) = std::env::var(name) else {
            continue;
        };
        assert!(
            is_public_key(&hex),
            "{name} is not an Ed25519 public key: 64 hex digits, copied without a mistake"
        );
    }
    if std::env::var_os("CARGO_FEATURE_WIFI_DEV").is_some() {
        make_wifi_key();
    }
}

/// Sets `RSTART_WIFI_KEY_HEX` for `src/config.rs`: the WPA2 key as 64 hex digits.
fn make_wifi_key() {
    let [ssid, password] = ["RSTART_WIFI_SSID", "RSTART_WIFI_PASS"].map(|name| {
        println!("cargo:rerun-if-env-changed={name}");
        std::env::var(name).unwrap_or_else(|_| panic!("the wifi-dev build needs {name}"))
    });
    assert!(
        (1..=32).contains(&ssid.len()),
        "RSTART_WIFI_SSID must have 1 to 32 bytes"
    );
    assert!(
        (8..=63).contains(&password.len()),
        "RSTART_WIFI_PASS must have 8 to 63 characters"
    );
    let key: [u8; 32] =
        pbkdf2::pbkdf2_hmac_array::<Sha1, 32>(password.as_bytes(), ssid.as_bytes(), 4_096);
    let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    println!("cargo:rustc-env=RSTART_WIFI_KEY_HEX={hex}");
}

fn is_public_key(hex: &str) -> bool {
    let digits = hex.as_bytes();
    if digits.len() != 64 || !digits.iter().all(u8::is_ascii_hexdigit) {
        return false;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
    }
    VerifyingKey::from_bytes(&key).is_ok_and(|key| !key.is_weak())
}
