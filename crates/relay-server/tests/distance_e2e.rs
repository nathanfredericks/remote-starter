mod common;

use common::Car;
use relay_server::{api::spawn_http_api, config::encode_hex};
use rstart_proto::{DistanceQuality, FuelMethod, TripRecord};
use serde_json::{json, Value};
const TOKEN: &str = "distance-test";
use relay_server::{spawn_relay, RelayConfig};
use rstart_proto::{x25519_public_from_secret, Packet};
use tokio::time::{timeout, Duration};

#[tokio::test]
async fn encrypted_trip_pushes_are_acked_and_scoped_in_distance_history() {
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
        let other = [34; 8];
        relay
            .register_device(other, x25519_public_from_secret(&[23; 32]))
            .await;
        let http = spawn_http_api(
            "127.0.0.1:0".parse().unwrap(),
            relay.clone(),
            TOKEN.to_owned(),
        )
        .await
        .unwrap();
        let estimated = TripRecord {
            trip_id: 1,
            start_unix: 123,
            end_unix: 183,
            duration_s: 60,
            start_fix: None,
            end_fix: None,
            odo_start_km: 100,
            odo_end_km: 101,
            distance_m: 500,
            distance_quality: DistanceQuality::Estimated,
            fuel_used_ml: 50,
            fuel_method: FuelMethod::Maf,
            fuel_start_pct_x2: 150,
            fuel_end_pct_x2: 149,
            max_speed_kmh: 60,
        };
        let legacy = TripRecord {
            trip_id: 2,
            start_unix: 200,
            end_unix: 260,
            distance_m: 1000,
            distance_quality: DistanceQuality::Legacy,
            ..estimated
        };
        // Retry with a fresh Noise counter, as a device would after losing an ACK.
        for (trip, tag) in [(estimated, 19), (estimated, 19), (legacy, 11)] {
            let packet = Packet::TripPush(trip);
            let mut plain = [0; 1024];
            packet.encode(&mut plain).unwrap();
            assert_eq!(plain[2], tag);
            car.send(&packet).await;
            assert_eq!(
                car.recv(Duration::from_secs(2)).await,
                Some(Packet::TripAck {
                    trip_id: trip.trip_id
                })
            );
        }
        let client = reqwest::Client::new();
        let history = |device: [u8; 8], query: &str| {
            let url = format!(
                "http://{}/v1/devices/{}/distance-history{query}",
                http.local_addr(),
                encode_hex(&device)
            );
            let request = client.get(url).bearer_auth(TOKEN);
            async move {
                let response = request.send().await.unwrap();
                assert_eq!(response.status(), 200);
                response.json::<Value>().await.unwrap()
            }
        };
        let first =
            json!({"trip_id":1,"start_unix":123,"distance_m":500,"distance_quality":"estimated"});
        let second =
            json!({"trip_id":2,"start_unix":200,"distance_m":1000,"distance_quality":"legacy"});
        assert_eq!(history(id, "").await, json!({"trips":[first,second]}));
        assert_eq!(history(other, "").await, json!({"trips":[]}));
        assert_eq!(
            history(id, "?from=123&to=123").await,
            json!({"trips":[first]})
        );
        assert_eq!(history(id, "?from=124").await, json!({"trips":[second]}));
        assert_eq!(history(id, "?to=122").await, json!({"trips":[]}));
    })
    .await
    .expect("encrypted trip upload and history timed out");
}
