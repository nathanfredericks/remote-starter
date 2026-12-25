//! Standalone Tokio UDP + HTTP/WS relay server binary (`relay-server`) for Remote Starter.
//!
//! Loads configuration from `--config <path>` (JSON) or falls back to environment variables,
//! validates production secret requirements, registers configured vehicles, and serves both
//! the raw-UDP Noise-IK relay and the authenticated HTTP/WebSocket API until `Ctrl-C` or SIGTERM.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use relay_server::api::{spawn_http_api, HttpApiHandle};
use relay_server::apns::ApnsNotifier;
use relay_server::config::{decode_hex_array, ServerConfig};
use relay_server::push_tokens::PushTokens;
use relay_server::store::Store;
use relay_server::{spawn_relay, RelayConfig, RelayHandle};
use tokio::signal::unix::{signal, SignalKind};

/// How long a stop waits for the requests and pushes in progress.
const STOP_LIMIT: Duration = Duration::from_secs(5);

/// The path given with `--config`, or `None` when the relay is started without arguments.
fn config_path(args: &[String]) -> Result<Option<&String>, String> {
    match args {
        [] => Ok(None),
        [flag, path] if flag == "--config" => Ok(Some(path)),
        _ => Err("usage: relay-server [--config <path>]".to_string()),
    }
}

/// Runs until the relay is told to stop. It is an error when a server ends by itself: the
/// process must then end too, so that whatever started it can start it again.
async fn run(relay: &RelayHandle, http: &HttpApiHandle) -> Result<(), Box<dyn Error>> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        ctrl_c = tokio::signal::ctrl_c() => Ok(ctrl_c?),
        _ = terminate.recv() => Ok(()),
        () = relay.stopped() => Err("the UDP server ended".into()),
        () = http.stopped() => Err("the HTTP server ended".into()),
    }
}

/// Stops both servers and lets what they had started finish.
async fn stop(relay: &RelayHandle, http: &HttpApiHandle, apns: Option<&ApnsNotifier>) {
    http.shutdown();
    let finished = async {
        // A request may wait for the car's answer, so the UDP server stops after the last one.
        http.stopped().await;
        relay.shutdown().await;
        relay.stopped().await;
        if let Some(apns) = apns {
            apns.idle().await;
        }
    };
    if tokio::time::timeout(STOP_LIMIT, finished).await.is_err() {
        eprintln!("stopped before every request and push was finished");
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let server_cfg = match config_path(&args)? {
        Some(path) => ServerConfig::from_file(path)?,
        None => ServerConfig::from_env(),
    };
    server_cfg.validate()?;
    if server_cfg.devices.is_empty() {
        eprintln!(
            "warning: no car is registered (`devices` in the config file), so none can connect"
        );
    }

    let udp_bind: SocketAddr = server_cfg.udp_bind.parse()?;
    let http_bind: SocketAddr = server_cfg.http_bind.parse()?;

    // One token set shared by the HTTP route (via the relay) and the APNs sender.
    let push_tokens = PushTokens::load(Store::open(&server_cfg.data_dir)?)?;
    let mut relay_cfg =
        RelayConfig::from_server(&server_cfg)?.with_push_tokens(push_tokens.clone());

    let apns = match server_cfg.apns.clone() {
        Some(cfg) => Some(ApnsNotifier::from_config(cfg)?.with_push_tokens(push_tokens)),
        None => None,
    };
    if let Some(notifier) = apns.clone() {
        relay_cfg = relay_cfg.with_alert_notifier(Arc::new(notifier));
    }

    let relay = spawn_relay(udp_bind, relay_cfg).await?;
    for dev in &server_cfg.devices {
        let device_id = decode_hex_array::<8>(&dev.device_id_hex)?;
        let device_pub = decode_hex_array::<32>(&dev.device_static_pub_hex)?;
        relay.register_device(device_id, device_pub).await;
    }

    let background = relay.spawn_background_tasks();

    let http = spawn_http_api(http_bind, relay.clone(), server_cfg.ios_bearer_token).await?;

    println!(
        "rstart-relay listening on udp://{} and http://{} ({} s strict command TTL)",
        relay.local_addr(),
        http.local_addr(),
        server_cfg.command_ttl_secs,
    );

    let ended = run(&relay, &http).await;
    for task in background {
        task.abort();
    }
    stop(&relay, &http, apns.as_ref()).await;
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_relay_does_not_keep_running_with_a_dead_server() {
        for dead in ["UDP", "HTTP"] {
            let any = "127.0.0.1:0".parse().unwrap();
            let relay = spawn_relay(any, RelayConfig::new([0x11; 32]))
                .await
                .unwrap();
            let http = spawn_http_api(any, relay.clone(), "token".into())
                .await
                .unwrap();
            let stop_one = async {
                match dead {
                    "UDP" => relay.shutdown().await,
                    _ => http.shutdown(),
                }
                std::future::pending::<()>().await;
            };
            let ended = tokio::select! {
                ended = run(&relay, &http) => ended,
                () = stop_one => unreachable!(),
                () = tokio::time::sleep(Duration::from_secs(5)) => panic!("still running without {dead}"),
            };
            assert!(ended.unwrap_err().to_string().contains(dead));
        }
    }

    #[test]
    fn a_mistyped_argument_is_an_error_and_not_the_development_defaults() {
        let parse = |line: &str| {
            let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            config_path(&args).map(|path| path.cloned())
        };
        assert_eq!(parse(""), Ok(None));
        assert_eq!(parse("--config relay.json"), Ok(Some("relay.json".into())));
        for line in [
            "--config",
            "--config=relay.json",
            "-config relay.json",
            "relay.json",
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }
}
