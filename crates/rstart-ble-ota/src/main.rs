//! CLI for signing OTA manifests and pushing firmware over macOS CoreBluetooth
//! for Remote Starter BLE OTA.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use rstart_ble_ota::btle::BtleplugTransport;
use rstart_ble_ota::{
    build_signed_manifest, clamp_att_mtu, encode_hex, image_board, parse_hex_exact, BleOtaClient,
    FirmwarePush,
};
use rstart_proto::{CAR_BUILD_MARKER, DEFAULT_BLE_ATT_PAYLOAD};
use serde::Serialize;

/// Default BLE peripheral scan timeout in seconds.
const DEFAULT_SCAN_TIMEOUT_SECS: u64 = 15;

/// JSON representation written by `rstart-ble-ota sign-manifest`.
#[derive(Serialize)]
struct SignedManifestJson {
    firmware_version: u32,
    image_size: u32,
    sha256_hex: String,
    signature_hex: String,
}

/// Returns the CLI usage banner for `rstart-ble-ota`.
fn usage() -> &'static str {
    "Remote Starter BLE OTA\n\n\
     Usage:\n  \
     rstart-ble-ota sign-manifest --image <path> --version <u32> --ota-key-file <path> --out <path>\n  \
     rstart-ble-ota push --image <path> --version <u32> --device-id-hex <16-hex> \
     --client-priv-file <path> --device-pub-hex <64-hex> --ios-key-file <path> \
     --ota-key-file <path> --counter <u64> [--scan-timeout-secs <u64>] [--att-mtu <usize>]\n\n\
     Only an image of the car build is accepted, unless --allow-any-build is added.\n\
     The update is signed for the board that the image names, and any other board refuses it.\n\
     An image that names none is signed for the LilyGo.\n\n\
     A key file holds 64 hex digits. --client-priv-hex, --ios-key-hex and --ota-key-hex take the\n\
     digits themselves, but they then show in the shell history and in the process list."
}

/// Extracts the value of a required `--flag <value>` pair from `args`.
fn take_flag(args: &[String], flag: &str) -> Result<String, String> {
    take_optional_flag(args, flag)?.ok_or_else(|| format!("missing required flag {flag}"))
}

/// Extracts the value of an optional `--flag <value>` pair from `args`.
fn take_optional_flag(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter
                .next()
                .cloned()
                .map(Some)
                .ok_or_else(|| format!("missing value for {flag}"));
        }
    }
    Ok(None)
}

/// Reads the private key `name`: 64 hex digits, in the file `<name>-file` or given as
/// `<name>-hex`.
fn take_key(args: &[String], name: &str) -> Result<[u8; 32], String> {
    let path = take_optional_flag(args, &format!("{name}-file"))?;
    let hex = match (path, take_optional_flag(args, &format!("{name}-hex"))?) {
        (Some(path), None) => {
            fs::read_to_string(&path).map_err(|e| format!("failed to read {path}: {e}"))?
        }
        (None, Some(hex)) => hex,
        _ => return Err(format!("give either {name}-file or {name}-hex")),
    };
    parse_hex_exact(&hex).map_err(|e| format!("invalid {name}: {e}"))
}

/// Reads the firmware image to sign or send, and prints which board it is for. Only the car build
/// is accepted, unless `--allow-any-build` is given.
fn read_image(args: &[String]) -> Result<Vec<u8>, String> {
    let path = take_flag(args, "--image")?;
    let image = fs::read(&path).map_err(|e| format!("failed to read {path}: {e}"))?;
    let marker = CAR_BUILD_MARKER.as_bytes();
    let is_car_build = image.windows(marker.len()).any(|bytes| bytes == marker);
    if is_car_build || args.iter().any(|arg| arg == "--allow-any-build") {
        let board = image_board(&image).map_err(|e| format!("{path}: {e}"))?;
        println!("{path}: image for the {board:?} board only");
        return Ok(image);
    }
    Err(format!(
        "{path} is not a car build (no {CAR_BUILD_MARKER} in it); --allow-any-build uses it anyway"
    ))
}

/// Handles the `sign-manifest` subcommand by hashing and signing a firmware image
/// and writing the resulting [`SignedManifestJson`] to `--out`.
fn run_sign_manifest(args: &[String]) -> Result<(), String> {
    let version: u32 = take_flag(args, "--version")?
        .parse()
        .map_err(|e| format!("invalid --version: {e}"))?;
    let ota_key = take_key(args, "--ota-key")?;
    let out_path = PathBuf::from(take_flag(args, "--out")?);

    let image_bytes = read_image(args)?;
    let manifest = build_signed_manifest(version, &image_bytes, &ota_key)?;

    let json_doc = SignedManifestJson {
        firmware_version: manifest.firmware_version,
        image_size: manifest.image_size,
        sha256_hex: encode_hex(&manifest.sha256),
        signature_hex: encode_hex(&manifest.signature),
    };
    let serialized = serde_json::to_string_pretty(&json_doc)
        .map_err(|e| format!("failed to serialize manifest JSON: {e}"))?;
    fs::write(&out_path, serialized)
        .map_err(|e| format!("failed to write {}: {e}", out_path.display()))?;

    println!(
        "Signed manifest v{} ({} bytes, sha256={}) -> {}",
        manifest.firmware_version,
        manifest.image_size,
        json_doc.sha256_hex,
        out_path.display()
    );
    Ok(())
}

/// Handles the `push` subcommand by scanning for the Remote Starter BLE OTA peripheral,
/// establishing a Noise-IK session, and transferring the signed firmware image.
async fn run_push(args: &[String]) -> Result<(), String> {
    let version: u32 = take_flag(args, "--version")?
        .parse()
        .map_err(|e| format!("invalid --version: {e}"))?;
    let device_id: [u8; 8] = parse_hex_exact(&take_flag(args, "--device-id-hex")?)
        .map_err(|e| format!("invalid --device-id-hex: {e}"))?;
    let client_priv = take_key(args, "--client-priv")?;
    let device_pub: [u8; 32] = parse_hex_exact(&take_flag(args, "--device-pub-hex")?)
        .map_err(|e| format!("invalid --device-pub-hex: {e}"))?;
    let ios_key = take_key(args, "--ios-key")?;
    let ota_key = take_key(args, "--ota-key")?;
    let counter: u64 = take_flag(args, "--counter")?
        .parse()
        .map_err(|e| format!("invalid --counter: {e}"))?;
    let scan_timeout_secs: u64 = match take_optional_flag(args, "--scan-timeout-secs")? {
        Some(raw) => raw
            .parse()
            .map_err(|e| format!("invalid --scan-timeout-secs: {e}"))?,
        None => DEFAULT_SCAN_TIMEOUT_SECS,
    };
    let att_mtu: usize = match take_optional_flag(args, "--att-mtu")? {
        Some(raw) => clamp_att_mtu(raw.parse().map_err(|e| format!("invalid --att-mtu: {e}"))?),
        None => DEFAULT_BLE_ATT_PAYLOAD,
    };

    let image_bytes = read_image(args)?;

    println!("Scanning for Remote Starter BLE OTA peripheral (timeout: {scan_timeout_secs}s)...");
    let mut transport = BtleplugTransport::connect(Duration::from_secs(scan_timeout_secs)).await?;
    println!("Connected. Starting Noise-IK handshake and OTA v{version} (ATT MTU: {att_mtu})...");

    let push = FirmwarePush {
        device_id,
        client_x25519_priv: client_priv,
        device_x25519_pub: device_pub,
        ios_ed25519_priv: ios_key,
        ota_ed25519_priv: ota_key,
        monotonic_counter: counter,
        firmware_version: version,
        image: &image_bytes,
        att_mtu,
    };
    BleOtaClient::push_firmware(&mut transport, &push, |sent, total| {
        let pct = sent.saturating_mul(100).checked_div(total).unwrap_or(100);
        eprintln!("OTA progress: {sent}/{total} bytes ({pct}%)");
    })
    .await?;

    println!("OTA v{version} completed and confirmed by device.");
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        eprintln!("{}", usage());
        return ExitCode::FAILURE;
    };

    let res = match cmd {
        "sign-manifest" => run_sign_manifest(&args[1..]),
        "push" => run_push(&args[1..]).await,
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown subcommand `{other}`\n\n{}", usage())),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn only_the_car_build_is_signed_or_sent_unless_asked() {
        let path = env::temp_dir().join(format!("rstart-ble-ota-image-{}", std::process::id()));
        let file = path.to_str().unwrap();
        let read = |build: &str, more: &[&str]| {
            fs::write(&path, format!("\u{e9}\0RSTART-BUILD:{build}\0rest")).unwrap();
            read_image(&args(&[&["--image", file], more].concat()))
        };
        let car = read("car", &[]);
        let bench = read("bench", &[]);
        let bench_anyway = read("bench", &["--allow-any-build"]);
        fs::remove_file(&path).unwrap();

        assert!(car.is_ok());
        assert!(
            bench.is_err(),
            "a bench image must not reach the car by mistake"
        );
        assert!(bench_anyway.is_ok());
    }

    #[test]
    fn a_key_comes_from_a_file_or_from_the_command_line() {
        let hex = "42".repeat(32);
        let path = env::temp_dir().join(format!("rstart-ble-ota-key-{}", std::process::id()));
        fs::write(&path, format!("{hex}\n")).unwrap();
        let file = path.to_str().unwrap();
        let from_file = take_key(&args(&["--ota-key-file", file]), "--ota-key");
        let from_both = take_key(
            &args(&["--ota-key-file", file, "--ota-key-hex", &hex]),
            "--ota-key",
        );
        fs::remove_file(&path).unwrap();

        assert_eq!(from_file, Ok([0x42; 32]));
        assert!(from_both.is_err(), "which one is meant is not clear");
        let from_line = take_key(&args(&["--ota-key-hex", &hex]), "--ota-key");
        assert_eq!(from_line, Ok([0x42; 32]));
        assert!(take_key(&args(&["--ota-key-file", file]), "--ota-key").is_err());
        assert!(take_key(&args(&[]), "--ota-key").is_err());
    }
}
