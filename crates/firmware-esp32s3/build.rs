//! Checks the two Ed25519 verifying keys. About half of all 32-byte values are not a public
//! key; the image would start, find that out and panic, on every boot.

use ed25519_dalek::VerifyingKey;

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
