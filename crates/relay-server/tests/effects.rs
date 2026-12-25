//! What a packet from the car sets off, and in which order, and what the relay fetches.

mod common;

use std::net::UdpSocket;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::Path;
use axum::routing::get;
use axum::Router;
use common::{alert, settle, start, telemetry, Car, CAR};
use relay_server::glance_push::Surface;
use relay_server::push_tokens::PushTokenKind;
use relay_server::run_activity::LiveActivityPush;
use relay_server::settings::{Home, Settings};
use relay_server::weather::Weather;
use relay_server::{
    AlertNotifier, PushNotification, RecordingAlertNotifier, RelayConfig, RelayEvent, RelayHandle,
};
use rstart_proto::{
    AlertEvent, DistanceQuality, FuelMethod, GpsFix, LogBody, LogChunk, LogRecord, Packet,
    ParkSource, TelemetrySnapshot, TripRecord, VehicleState, UNKNOWN_FUEL_X2,
};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);
const HOME: GpsFix = GpsFix {
    lat_e7: 446_476_000,
    lon_e7: -635_806_000,
    accuracy_m: 5,
    age_s: 0,
};

fn in_state(vehicle_state: VehicleState) -> TelemetrySnapshot {
    TelemetrySnapshot {
        vehicle_state,
        ..Default::default()
    }
}

fn running() -> TelemetrySnapshot {
    in_state(VehicleState::RemoteRunning { remaining_s: 900 })
}

fn now() -> i64 {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since_1970.as_secs() as i64
}

/// Notes what leaves the relay: the pushes and events in order. An answer is seen only by a push
/// that comes after it, so an event after the last push may also have come after the answer.
#[derive(Default)]
struct Journal(Mutex<Option<Page>>);

struct Page {
    entries: Vec<&'static str>,
    events: broadcast::Receiver<RelayEvent>,
    car: UdpSocket,
}

impl Page {
    /// Events and answers do not report themselves, so each push looks for those before it.
    fn catch_up(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.entries.push(match event {
                RelayEvent::Alert { .. } => "alert event",
                RelayEvent::RefuelDetected { .. } => "fill-up event",
                RelayEvent::TripRecorded { .. } => "trip event",
                other => panic!("{other:?}"),
            });
        }
        settle();
        if self.car.peek(&mut [0]).is_ok() {
            self.entries.push("answer");
        }
    }
}

impl Journal {
    fn note(&self, push: &'static str) {
        if let Some(page) = self.0.lock().unwrap().as_mut() {
            page.catch_up();
            page.entries.push(push);
        }
    }

    /// Sends `packet` and returns what was noted once its `answer` is here.
    async fn of(
        &self,
        relay: &RelayHandle,
        car: &mut Car,
        packet: Packet,
        answer: Packet,
    ) -> Vec<&'static str> {
        *self.0.lock().unwrap() = Some(Page {
            entries: Vec::new(),
            events: relay.subscribe_events(),
            car: car.socket(),
        });
        car.send(&packet).await;
        assert_eq!(car.recv(WAIT).await, Some(answer));
        let mut page = self.0.lock().unwrap().take().unwrap();
        page.catch_up();
        page.entries
    }
}

impl AlertNotifier for Journal {
    fn on_alert(&self, _: [u8; 8], _: AlertEvent, _: TelemetrySnapshot) {
        self.note("alert push");
    }

    fn on_push(&self, _: [u8; 8], push: PushNotification) -> bool {
        self.note(match push.kind {
            "refuel" => "fill-up push",
            "climate" => "climate push",
            other => panic!("{other}"),
        });
        true
    }

    fn on_live_activity(&self, _: [u8; 8], _: Vec<String>, _: LiveActivityPush) {
        self.note("activity push");
    }

    fn on_reload(&self, _: [u8; 8], surface: Surface) {
        self.note(match surface {
            Surface::Widgets => "widgets reload",
            Surface::Controls => "controls reload",
        });
    }

    fn on_park_refresh(&self, _: [u8; 8]) {
        self.note("park refresh");
    }
}

/// The climate reminder on, for the place of [`HOME`].
fn climate_on() -> Settings {
    let mut settings = Settings::default();
    settings.climate.enabled = true;
    settings.climate.home = Some(Home {
        lat: 44.6476,
        lon: -63.5806,
    });
    settings
}

/// A car in a remote run that the phone shows. A park at home calls for the climate reminder.
async fn remote_run() -> (RelayHandle, Car, Arc<Journal>) {
    let journal = Arc::new(Journal::default());
    let cfg = RelayConfig::new([0x11; 32]).with_alert_notifier(journal.clone());
    let (relay, mut car) = start(cfg).await;
    relay.put_settings(CAR, climate_on()).await.unwrap();
    let cold = Weather {
        city: "Halifax".into(),
        city_lat: 44.65,
        city_lon: -63.57,
        target_lat_e7: 0,
        target_lon_e7: 0,
        low_c: Some(-12),
        high_c: Some(3),
        issued: None,
        fetched_unix: now(),
    };
    relay.set_weather(CAR, cold).await;
    let token = "ab".repeat(32);
    relay
        .register_push_token(CAR, PushTokenKind::LiveActivity, &token)
        .await
        .unwrap();
    car.send(&telemetry(1, running())).await;
    let answer = Packet::BatchAck { batch_seq: 1 };
    assert_eq!(car.recv(WAIT).await, Some(answer));
    (relay, car, journal)
}

fn parked(last_fix: Option<GpsFix>) -> AlertEvent {
    AlertEvent::Parked {
        source: ParkSource::GearPark,
        last_fix,
        fuel_pct_x2: UNKNOWN_FUEL_X2,
        odometer_km: 0,
    }
}

fn fill_up(pct_after_x2: u8) -> AlertEvent {
    AlertEvent::RefuelDetected {
        pct_before_x2: 40,
        pct_after_x2,
        location: None,
    }
}

#[tokio::test]
async fn a_fill_up_is_announced_before_its_alert_and_both_before_the_answer() {
    let (relay, mut car, journal) = remote_run().await;
    let filled = |alert_seq, age_s, pct_after_x2| {
        let snapshot = in_state(VehicleState::DrivingHidden);
        alert(alert_seq, age_s, fill_up(pct_after_x2), snapshot)
    };
    let answer = |alert_seq| Packet::AlertAck { alert_seq };
    assert_eq!(
        journal
            .of(&relay, &mut car, filled(1, 0, 80), answer(1))
            .await,
        [
            "fill-up push",
            "fill-up event",
            "alert push",
            "alert event",
            "activity push",
            "widgets reload",
            "controls reload",
        ]
    );
    let copy = journal
        .of(&relay, &mut car, filled(1, 5, 80), answer(1))
        .await;
    assert!(copy.is_empty(), "{copy:?}");
    let late = journal
        .of(&relay, &mut car, filled(2, 3600, 120), answer(2))
        .await;
    assert_eq!(late, ["fill-up event", "alert event"]);
    relay.shutdown().await;
}

#[tokio::test]
async fn a_park_sends_its_alert_then_the_reminder_then_the_lock_screen_then_the_answer() {
    let (relay, mut car, journal) = remote_run().await;
    let park = |alert_seq, age_s| {
        let snapshot = in_state(VehicleState::Parked);
        alert(alert_seq, age_s, parked(Some(HOME)), snapshot)
    };
    let answer = |alert_seq| Packet::AlertAck { alert_seq };
    assert_eq!(
        journal.of(&relay, &mut car, park(1, 0), answer(1)).await,
        [
            "alert push",
            "alert event",
            "park refresh",
            "climate push",
            "activity push",
            "widgets reload",
            "controls reload",
        ]
    );
    let copy = journal.of(&relay, &mut car, park(1, 5), answer(1)).await;
    assert!(copy.is_empty(), "{copy:?}");
    let late = journal.of(&relay, &mut car, park(2, 3600), answer(2)).await;
    assert_eq!(late, ["alert event"]);
    relay.shutdown().await;
}

#[tokio::test]
async fn a_trip_sends_the_reminder_that_waited_for_its_place_then_its_event() {
    let (relay, mut car, journal) = remote_run().await;
    let park = alert(1, 0, parked(None), in_state(VehicleState::Parked));
    car.send(&park).await;
    let answer = Packet::AlertAck { alert_seq: 1 };
    assert_eq!(car.recv(WAIT).await, Some(answer));

    let trip = Packet::TripPush(TripRecord {
        trip_id: 5,
        start_unix: 0,
        end_unix: now() as u32,
        duration_s: 600,
        start_fix: None,
        end_fix: Some(HOME),
        odo_start_km: 100,
        odo_end_km: 108,
        distance_m: 8_000,
        distance_quality: DistanceQuality::Odometer,
        fuel_used_ml: 500,
        fuel_method: FuelMethod::Maf,
        fuel_start_pct_x2: UNKNOWN_FUEL_X2,
        fuel_end_pct_x2: UNKNOWN_FUEL_X2,
        max_speed_kmh: 90,
    });
    let answer = Packet::TripAck { trip_id: 5 };
    assert_eq!(
        journal.of(&relay, &mut car, trip, answer).await,
        ["climate push", "park refresh", "trip event"]
    );
    let copy = journal.of(&relay, &mut car, trip, answer).await;
    assert!(copy.is_empty(), "{copy:?}");
    relay.shutdown().await;
}

/// What the car could not send in time says nothing about now.
#[tokio::test]
async fn only_the_newest_snapshot_reaches_the_lock_screen_and_only_when_it_is_live() {
    let in_alert = |number, age_s| {
        let event = AlertEvent::WarmupReady { coolant_c: 60 };
        alert(number, age_s, event, running())
    };
    let in_fill_up = |number, age_s| alert(number, age_s, fill_up(80), running());
    let in_log = |number, age_s| {
        let mut chunk = LogChunk::new(1, 10_000, number - 1);
        let record = LogRecord {
            seq: number,
            boot_id: 1,
            mono_s: 10_000 - age_s,
            body: LogBody::Telem(running()),
        };
        chunk.push(&record).unwrap();
        Packet::LogPush(chunk)
    };
    let ways: [fn(u32, u32) -> Packet; 3] = [in_alert, in_fill_up, in_log];
    for running_in in ways {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let cfg = RelayConfig::new([0x11; 32]).with_alert_notifier(notifier.clone());
        let (relay, mut car) = start(cfg).await;
        let add_token = async || {
            let (kind, token) = (PushTokenKind::LiveActivity, "ab".repeat(32));
            relay.register_push_token(CAR, kind, &token).await.unwrap();
        };
        let mut pushes_after = async |packet| {
            car.send(&packet).await;
            assert!(car.recv(WAIT).await.is_some());
            notifier.live_activities().await.len()
        };

        add_token().await;
        assert_eq!(pushes_after(running_in(1, 601)).await, 0, "late");
        let shadow = relay.shadow_state(CAR).await.unwrap();
        assert_eq!(shadow.latest_snapshot, Some(running()));
        assert_eq!(pushes_after(running_in(2, 600)).await, 1, "live");
        // The run ends 900 s after its snapshot, not after the packet. The push holds a minute more.
        let (_, _, push) = &notifier.live_activities().await[0];
        let left = push.expiration() - now();
        assert!((350..=360).contains(&left), "{left} s left");

        let parked = telemetry(1, in_state(VehicleState::Parked));
        assert_eq!(pushes_after(parked).await, 2, "the end of the run");
        add_token().await;
        assert_eq!(pushes_after(running_in(3, 60)).await, 2, "overtaken");
        relay.shutdown().await;
    }
}

/// Stands in for the internet. Returns its address and the paths that it is asked for.
async fn internet() -> (String, mpsc::UnboundedReceiver<String>) {
    let (asked, requests) = mpsc::unbounded_channel();
    let answer = move |Path(path): Path<String>| async move { drop(asked.send(path)) };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/{path}", get(answer));
    tokio::spawn(async move { axum::serve(listener, app).await });
    (format!("http://{address}"), requests)
}

/// The request says where the owner lives.
#[tokio::test]
async fn a_park_looks_up_the_forecast_only_when_fetching_is_on() {
    let (internet, mut requests) = internet().await;
    for (relay, fetching) in [("off", false), ("on", true)] {
        let cfg = RelayConfig::new([0x11; 32])
            .with_weather_url(format!("{internet}/{relay}"))
            .with_external_fetch(fetching);
        let (relay, mut car) = start(cfg).await;
        relay.put_settings(CAR, climate_on()).await.unwrap();
        let park = alert(1, 0, parked(None), in_state(VehicleState::Parked));
        car.send(&park).await;
        let answer = Packet::AlertAck { alert_seq: 1 };
        assert_eq!(car.recv(WAIT).await, Some(answer));
    }
    // A request of the first relay would have come before this one.
    let first = timeout(WAIT, requests.recv()).await;
    assert_eq!(first.unwrap().as_deref(), Some("on"));
}

/// The relay takes in one packet after the other, and gives a request 20 s.
#[tokio::test]
async fn a_silent_weather_service_does_not_hold_the_car_up() {
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = RelayConfig::new([0x11; 32])
        .with_weather_url(format!("http://{}", silent.local_addr().unwrap()))
        .with_external_fetch(true);
    let (relay, mut car) = start(cfg).await;
    relay.put_settings(CAR, climate_on()).await.unwrap();
    let park = alert(1, 0, parked(None), in_state(VehicleState::Parked));
    car.send(&park).await;
    let answer = Packet::AlertAck { alert_seq: 1 };
    assert_eq!(car.recv(WAIT).await, Some(answer));
    let asked = timeout(WAIT, silent.accept()).await;
    assert!(asked.is_ok(), "the relay asks for a forecast");
    relay.shutdown().await;
}

#[tokio::test]
async fn an_empty_url_leaves_the_other_fetch_on() {
    let (internet, mut requests) = internet().await;
    for (prices, forecast, expected) in [
        (String::new(), format!("{internet}/forecast"), "forecast"),
        (format!("{internet}/prices"), String::new(), "prices"),
    ] {
        let cfg = RelayConfig::new([0x11; 32])
            .with_price_url(prices)
            .with_weather_url(forecast)
            .with_external_fetch(true);
        let (relay, _car) = start(cfg).await;
        relay.put_settings(CAR, climate_on()).await.unwrap();
        let _running = relay.spawn_background_tasks();
        let asked = timeout(WAIT, requests.recv()).await;
        assert_eq!(asked.unwrap().as_deref(), Some(expected));
    }
}

/// Moves the clock on. It stands still only here: a paused clock runs on by itself while the test
/// waits for the network.
async fn skip(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

#[tokio::test]
async fn prices_and_forecasts_are_fetched_at_once_and_after_each_interval_when_fetching_is_on() {
    const HOUR: Duration = Duration::from_secs(3600);
    let (internet, mut requests) = internet().await;
    let fetch_tasks = async |fetching| {
        let cfg = RelayConfig::new([0x11; 32])
            .with_price_url(format!("{internet}/prices"))
            .with_weather_url(format!("{internet}/forecast"))
            .with_fetch_interval(2 * HOUR)
            .with_external_fetch(fetching);
        let (relay, _car) = start(cfg).await;
        relay.put_settings(CAR, climate_on()).await.unwrap();
        relay.spawn_background_tasks()
    };
    assert!(fetch_tasks(false).await.is_empty());

    let _running = fetch_tasks(true).await;
    let mut next = async || timeout(WAIT, requests.recv()).await.unwrap().unwrap();
    for _ in 0..3 {
        let mut asked = [next().await, next().await];
        asked.sort();
        assert_eq!(asked, ["forecast", "prices"]);
        skip(HOUR).await;
        // A fetch before its time would have come before this one.
        reqwest::get(format!("{internet}/early")).await.unwrap();
        assert_eq!(next().await, "early");
        skip(HOUR).await;
    }
}
