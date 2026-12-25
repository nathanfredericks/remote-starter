//! Golden command bytes shared with the iOS encoder (`tests/fixtures/command_wire.json`).
//!
//! For every [`Command`] variant, with a fixed device id, nonce and counter, the fixture records
//! the Ed25519 signing preimage and the wire body (the wire encoding without the trailing 64-byte
//! signature). One full signed example uses a fixed seed. Run with `UPDATE_GOLDEN=1` to rewrite
//! the file after an intentional wire change; otherwise the test fails when it differs.

use ed25519_dalek::SigningKey;
use relay_server::api::encode_authenticated_command;
use relay_server::config::encode_hex;
use rstart_proto::{
    sign_command, AuthenticatedCommand, Command, OtaManifest, SignedCommandPayload,
};
use serde_json::{json, Value};

const DEVICE_ID: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
const COUNTER: u64 = 0x0102_0304_0506_0708;
const SEED: [u8; 32] = [0x5A; 32];

fn nonce() -> [u8; 16] {
    std::array::from_fn(|i| i as u8)
}

/// All eleven commands with representative arguments, named after their Rust variants.
fn commands() -> Vec<(&'static str, Command)> {
    let manifest = OtaManifest {
        firmware_version: 0x0001_0300,
        image_size: 123_456,
        sha256: std::array::from_fn(|i| i as u8),
        signature: std::array::from_fn(|i| (64 + i) as u8),
    };
    vec![
        ("Start", Command::Start { run_s: 900 }),
        ("Stop", Command::Stop),
        ("Lock", Command::Lock),
        ("Unlock", Command::Unlock),
        ("RequestStatus", Command::RequestStatus),
        ("OtaBegin", Command::OtaBegin(manifest)),
        ("OtaAbort", Command::OtaAbort),
        ("PanicPress", Command::PanicPress),
        ("TrunkRelease", Command::TrunkRelease),
        ("EnableBleOta", Command::EnableBleOta),
        ("ExtendRun", Command::ExtendRun { add_s: 300 }),
    ]
}

/// Compile-time reminder: a new [`Command`] variant must be added to [`commands`].
fn variant_name(c: &Command) -> &'static str {
    match c {
        Command::Start { .. } => "Start",
        Command::Stop => "Stop",
        Command::Lock => "Lock",
        Command::Unlock => "Unlock",
        Command::RequestStatus => "RequestStatus",
        Command::OtaBegin(_) => "OtaBegin",
        Command::OtaAbort => "OtaAbort",
        Command::PanicPress => "PanicPress",
        Command::TrunkRelease => "TrunkRelease",
        Command::EnableBleOta => "EnableBleOta",
        Command::ExtendRun { .. } => "ExtendRun",
    }
}

fn payload(command: Command) -> SignedCommandPayload {
    SignedCommandPayload {
        device_id: DEVICE_ID,
        challenge_nonce: nonce(),
        monotonic_counter: COUNTER,
        command,
    }
}

fn golden() -> Value {
    let entries: Vec<Value> = commands()
        .into_iter()
        .map(|(name, command)| {
            assert_eq!(name, variant_name(&command));
            let p = payload(command);
            let mut buf = [0u8; 160];
            let preimage = p.canonical_signing_bytes(&mut buf).to_vec();
            let wire = encode_authenticated_command(&AuthenticatedCommand {
                payload: p,
                signature: [0u8; 64],
            });
            let body = &wire[..wire.len() - 64];
            json!({
                "name": name,
                "signing_preimage_hex": encode_hex(&preimage),
                "wire_body_hex": encode_hex(body),
            })
        })
        .collect();

    let key = SigningKey::from_bytes(&SEED);
    let signed = sign_command(payload(Command::Lock), &key);
    json!({
        "device_id_hex": encode_hex(&DEVICE_ID),
        "nonce_hex": encode_hex(&nonce()),
        "counter": COUNTER,
        "counter_hex": format!("{COUNTER:016x}"),
        "commands": entries,
        "signed_example": {
            "seed_hex": encode_hex(&SEED),
            "public_key_hex": encode_hex(key.verifying_key().as_bytes()),
            "command": "Lock",
            "wire_hex": encode_hex(&encode_authenticated_command(&signed)),
        },
    })
}

#[test]
fn command_wire_fixture_is_current() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/command_wire.json"
    );
    let mut text = serde_json::to_string_pretty(&golden()).unwrap();
    text.push('\n');
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(path, &text).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(path)
        .expect("tests/fixtures/command_wire.json missing; run with UPDATE_GOLDEN=1");
    assert_eq!(
        committed, text,
        "command_wire.json is stale; rerun with UPDATE_GOLDEN=1 if the wire change is intended"
    );
}

#[test]
fn signed_example_verifies_and_round_trips() {
    let g = golden();
    let wire = relay_server::config::decode_hex(g["signed_example"]["wire_hex"].as_str().unwrap())
        .unwrap();
    let cmd = relay_server::api::decode_authenticated_command(&wire).unwrap();
    let key = SigningKey::from_bytes(&SEED);
    rstart_proto::verify_command(&cmd, &key.verifying_key()).unwrap();
    assert_eq!(cmd.payload, payload(Command::Lock));
}
