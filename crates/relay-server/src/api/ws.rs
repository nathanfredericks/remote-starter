//! Live events of one car over a WebSocket.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::Response;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{interval_at, timeout, Instant, MissedTickBehavior};

use super::{
    parse_device_id, AlertEventDto, ApiError, ApiState, FuelPricesDto, TelemetrySnapshotDto,
    WsEventDto,
};
use crate::config::encode_hex;
use crate::records::RefuelView;
use crate::{RelayEvent, RelayHandle};

/// How often a WebSocket client is asked for a sign of life, and how long it may take to give one or
/// to take a frame. The app connects again by itself when it was only slow.
const WS_PING_PERIOD: Duration = Duration::from_secs(30);

pub(super) async fn ws_device_events(
    ws: WebSocketUpgrade,
    State(state): State<ApiState>,
    Path(device_id_hex): Path<String>,
) -> Result<Response, ApiError> {
    let device_id = parse_device_id(&device_id_hex)?;
    Ok(ws.on_upgrade(move |socket| handle_ws(socket, state.relay, device_id, WS_PING_PERIOD)))
}

/// Sends one frame. `false` when the client is gone or does not take the frame within `limit`.
async fn send_ws(socket: &mut WebSocket, frame: Message, limit: Duration) -> bool {
    matches!(timeout(limit, socket.send(frame)).await, Ok(Ok(())))
}

async fn send_ws_event(socket: &mut WebSocket, msg: &WsEventDto, limit: Duration) -> bool {
    match serde_json::to_string(msg) {
        Ok(text) => send_ws(socket, Message::Text(text.into()), limit).await,
        Err(_) => true,
    }
}

async fn handle_ws(
    mut socket: WebSocket,
    relay: RelayHandle,
    device_id: [u8; 8],
    ping_period: Duration,
) {
    let mut rx = relay.subscribe_events();
    let mut ping = interval_at(Instant::now() + ping_period, ping_period);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // Whether the client has sent anything since the last ping, which it answers by itself.
    let mut heard = true;
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let msg = match ev {
                    Ok(RelayEvent::Telemetry { device_id: ev_dev, snapshot }) if ev_dev == device_id => {
                        Some(WsEventDto::Telemetry {
                            device_id: encode_hex(&ev_dev),
                            snapshot: TelemetrySnapshotDto::from(snapshot),
                        })
                    }
                    Ok(RelayEvent::Alert { device_id: ev_dev, alert, snapshot, raised_unix })
                        if ev_dev == device_id =>
                    {
                        Some(WsEventDto::Alert {
                            device_id: encode_hex(&ev_dev),
                            alert: AlertEventDto::from(alert),
                            snapshot: TelemetrySnapshotDto::from(snapshot),
                            raised_unix,
                        })
                    }
                    Ok(RelayEvent::TripRecorded { device_id: ev_dev, trip }) if ev_dev == device_id => {
                        Some(WsEventDto::TripRecorded { device_id: encode_hex(&ev_dev), trip })
                    }
                    Ok(RelayEvent::RefuelDetected { device_id: ev_dev, refuel }) if ev_dev == device_id => {
                        Some(WsEventDto::RefuelDetected {
                            device_id: encode_hex(&ev_dev),
                            refuel: RefuelView::new(refuel, None),
                        })
                    }
                    Ok(RelayEvent::PricesUpdated) => {
                        let snap = relay.price_snapshot().await;
                        Some(WsEventDto::PricesUpdated {
                            prices: FuelPricesDto::from_snapshot(snap, false),
                        })
                    }
                    Ok(RelayEvent::Operator { message }) => Some(WsEventDto::OperatorAlert { message }),
                    Ok(_) => None,
                    // A client that fell behind has missed events. It asks for the current state
                    // when it connects again.
                    Err(RecvError::Lagged(_) | RecvError::Closed) => break,
                };
                if let Some(msg) = msg {
                    if !send_ws_event(&mut socket, &msg, ping_period).await {
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    // axum answers a ping by itself.
                    Some(Ok(_)) => heard = true,
                }
            }
            _ = ping.tick() => {
                if !heard || !send_ws(&mut socket, Message::Ping(Bytes::new()), ping_period).await {
                    break;
                }
                heard = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;
    use crate::{spawn_relay, RelayConfig};
    use axum::{routing::get, Router};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;

    const PING: u8 = 0x89;
    const PONG: u8 = 0x8a;

    /// One WebSocket client of a relay.
    struct Client {
        relay: RelayHandle,
        stream: TcpStream,
        /// Changes when the relay is done with the socket.
        done: watch::Receiver<bool>,
    }

    impl Client {
        async fn connect(ping_period: Duration) -> Self {
            let any = "127.0.0.1:0".parse::<SocketAddr>().unwrap();
            let relay = spawn_relay(any, RelayConfig::new([0x11; 32]))
                .await
                .unwrap();
            let (done_tx, done) = watch::channel(false);
            let served = relay.clone();
            let open = move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |socket| async move {
                    handle_ws(socket, served, [0x33; 8], ping_period).await;
                    done_tx.send_replace(true);
                })
            };
            let listener = TcpListener::bind(any).await.unwrap();
            let mut stream = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let app = Router::new().route("/", get(open));
            tokio::spawn(async move { axum::serve(listener, app).await });

            let upgrade = "GET / HTTP/1.1\r\nHost: relay\r\nUpgrade: websocket\r\n\
                Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                Sec-WebSocket-Version: 13\r\n\r\n";
            stream.write_all(upgrade.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            while !answer.ends_with(b"\r\n\r\n") {
                answer.push(stream.read_u8().await.unwrap());
            }
            while relay.event_tx.receiver_count() == 0 {
                tokio::task::yield_now().await;
            }
            Self {
                relay,
                stream,
                done,
            }
        }

        fn announce(&self, message: String) {
            self.relay
                .event_tx
                .send(RelayEvent::Operator { message })
                .unwrap();
        }

        /// The kind of the next frame, which must be empty.
        async fn receive(&mut self) -> u8 {
            let mut frame = [0; 2];
            let read = self.stream.read_exact(&mut frame);
            timeout(Duration::from_secs(2), read)
                .await
                .expect("no frame")
                .unwrap();
            assert_eq!(frame[1], 0);
            frame[0]
        }

        /// Sends an empty frame, masked with zeros.
        async fn send(&mut self, kind: u8) {
            self.stream
                .write_all(&[kind, 0x80, 0, 0, 0, 0])
                .await
                .unwrap();
        }

        /// `true` when the relay ends the connection within `limit`.
        async fn is_dropped_within(&mut self, limit: Duration) -> bool {
            timeout(limit, self.done.wait_for(|done| *done))
                .await
                .is_ok()
        }
    }

    const PERIOD: Duration = Duration::from_millis(200);
    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_websocket_client_that_says_nothing_is_dropped() {
        let mut client = Client::connect(PERIOD).await;
        assert!(!client.is_dropped_within(PERIOD).await);
        assert!(client.is_dropped_within(10 * PERIOD).await);
    }

    #[tokio::test]
    async fn a_websocket_client_that_answers_pings_stays() {
        let mut client = Client::connect(PERIOD).await;
        for _ in 0..5 {
            assert_eq!(client.receive().await, PING);
            client.send(PONG).await;
        }
        assert!(!client.is_dropped_within(Duration::ZERO).await);
    }

    /// The app finds out that a socket is open this way.
    #[tokio::test]
    async fn a_ping_from_a_websocket_client_is_answered() {
        let mut client = Client::connect(LONG).await;
        client.send(PING).await;
        assert_eq!(client.receive().await, PONG);
    }

    #[tokio::test]
    async fn a_websocket_client_that_takes_nothing_is_dropped() {
        let mut client = Client::connect(PERIOD).await;
        // More than the buffers between the two hold.
        client.announce("x".repeat(10 * 1024 * 1024));
        assert!(client.is_dropped_within(Duration::from_secs(10)).await);
    }

    /// The app then connects again and asks for the current state.
    #[tokio::test]
    async fn a_websocket_client_that_missed_events_is_dropped() {
        let mut client = Client::connect(LONG).await;
        for n in 0..1000 {
            client.announce(n.to_string());
        }
        assert!(client.is_dropped_within(Duration::from_secs(2)).await);
    }
}
