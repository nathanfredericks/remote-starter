mod common;

use common::Car;
use relay_server::{spawn_relay, RelayConfig};
use rstart_proto::{x25519_public_from_secret, Packet};
use tokio::time::{timeout, Duration};

#[tokio::test]
async fn relay_confirms_distance_over_noise() {
    timeout(Duration::from_secs(5), async {
        let cfg = RelayConfig::new([11; 32]);
        let key = [22; 32];
        let id = [33; 8];
        let relay_key = cfg.server_static_pub();
        let relay = spawn_relay("127.0.0.1:0".parse().unwrap(), cfg)
            .await
            .unwrap();
        relay
            .register_device(id, x25519_public_from_secret(&key))
            .await;
        let mut car = Car::connect(relay.local_addr(), relay_key, id, key).await;
        car.send(&Packet::DistanceProbe).await;
        assert_eq!(
            car.recv(Duration::from_secs(2)).await,
            Some(Packet::DistanceSupported)
        );
    })
    .await
    .unwrap();
}
