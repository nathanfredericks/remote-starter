//! The relay as the program that runs on the server.

use std::net::SocketAddr;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use relay_server::config::encode_hex;
use rstart_proto::x25519_public_from_secret;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command as Process};
use tokio::time::timeout;

pub const LIMIT: Duration = Duration::from_secs(10);
pub const RELAY_KEY: [u8; 32] = [0x11; 32];
pub const CAR_KEY: [u8; 32] = [0x22; 32];
pub const CAR_ID: [u8; 8] = [0x33; 8];

/// The real program, with one car registered.
pub struct Relay {
    process: Child,
    pub udp: SocketAddr,
    pub http: SocketAddr,
}

impl Relay {
    /// `log` is where the lines go that it writes about itself.
    pub async fn start(dir: &Path, apns: Value, log: Stdio) -> Self {
        let config = json!({
            "udp_bind": "127.0.0.1:0",
            "http_bind": "127.0.0.1:0",
            "server_static_priv_hex": encode_hex(&RELAY_KEY),
            "ios_bearer_token": "token",
            "data_dir": dir.join("data"),
            "external_fetch_enabled": false,
            "devices": [{
                "device_id_hex": encode_hex(&CAR_ID),
                "device_static_pub_hex": encode_hex(&x25519_public_from_secret(&CAR_KEY)),
            }],
            "apns": apns,
        });
        std::fs::write(dir.join("relay.json"), config.to_string()).unwrap();
        let mut process = Process::new(env!("CARGO_BIN_EXE_relay-server"))
            .arg("--config")
            .arg(dir.join("relay.json"))
            .stdout(Stdio::piped())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap()).lines();
        let listening = timeout(LIMIT, output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let address = |scheme: &str| {
            let rest = listening.split(scheme).nth(1).unwrap();
            rest.split(' ').next().unwrap().parse().unwrap()
        };
        Self {
            udp: address("udp://"),
            http: address("http://"),
            process,
        }
    }

    /// Asks the program to stop, as a service manager does.
    pub async fn terminate(&self) {
        let pid = self.process.id().unwrap().to_string();
        assert!(Process::new("kill")
            .args(["-TERM", &pid])
            .status()
            .await
            .unwrap()
            .success());
    }

    pub async fn ended(mut self) -> ExitStatus {
        timeout(LIMIT, self.process.wait())
            .await
            .expect("still running")
            .unwrap()
    }
}
