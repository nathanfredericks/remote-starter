//! What the module sends by itself, and that nothing is lost on the way.

use rstart_proto::{Command, DistanceQuality, LogBody, Packet, TripRecord};

use super::module::{Answers, Module};
use super::updates::SETTLE_MS;
use super::*;
use crate::testing::trip;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;

fn is_keepalive(packet: &Packet) -> bool {
    matches!(packet, Packet::Keepalive { .. })
}

fn is_trip(packet: &Packet) -> bool {
    matches!(packet, Packet::TripPush(_))
}

/// The state of a run, or its end.
fn is_run(packet: &Packet) -> bool {
    matches!(packet, Packet::IdlePush(_))
}

#[test]
fn a_trip_and_an_alert_stay_until_the_relay_has_them() {
    block_on(async {
        let mut module = Module::new().await;
        module.relay.answers = Answers::NoAcks;
        module.controller.car.queue_trip(trip(1));
        module.controller.car.queue_trip(trip(2));
        module.raise(AlertEvent::RemoteStartExpired).await;
        module.run(5_000).await;
        assert_eq!(module.count(is_trip), 1);

        let mut module = module.reboot().await;
        module.relay.answers = Answers::All;
        module.run(5_000).await;
        assert_eq!(module.count(is_trip), 2);
        assert_eq!(module.alerts(), [AlertEvent::RemoteStartExpired]);
        assert!(module.controller.car.state.trips.peek_oldest().is_none());

        let mut module = module.reboot().await;
        module.run(5_000).await;
        assert_eq!(module.count(is_trip), 0);
        assert_eq!(module.alerts(), []);
    });
}

#[test]
fn what_was_on_its_way_goes_again_at_once_in_the_next_session() {
    block_on(async {
        let mut module = Module::new().await;
        module.relay.answers = Answers::NoAcks;
        module.start(60).await;
        assert_eq!(
            module.command(Command::Stop).await,
            CommandOutcome::Confirmed
        );
        module.run(5_000).await;
        module.controller.car.queue_trip(trip(1));
        module.raise(AlertEvent::RemoteStartExpired).await;
        module.run(1_000).await;
        let is_end =
            |p: &Packet| matches!(p, Packet::IdlePush(run) if run.outcome != IdleOutcome::Running);
        let sent = |module: &Module| {
            let (trips, ends) = (module.count(is_trip), module.count(is_end));
            (trips, ends, module.alerts().len())
        };
        assert_eq!(sent(&module), (1, 1, 1));

        module.network.better_link.set(true);
        module
            .run_until(|module| !module.controller.link.is_up())
            .await;
        module.network.better_link.set(false);
        module.run(1_000).await;
        assert_eq!(sent(&module), (2, 2, 2));
    });
}

#[test]
fn a_run_shows_from_its_first_packet_to_its_last() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(SETTLE_MS).await;
        assert_eq!(module.count(is_run), 0);
        let start = Command::Start { run_s: 300 };
        assert_eq!(module.command(start).await, CommandOutcome::Confirmed);
        module
            .run_until(|module| module.is_running() || module.count(is_run) > 0)
            .await;
        assert!(module.is_running());
        module.run(1_000).await;
        assert_eq!(module.count(is_run), 1);
        // Then with every keepalive.
        module.run(4 * MINUTE_MS).await;
        assert_eq!(module.count(is_run), 5);
        module.run(5 * MINUTE_MS).await;
        assert!(!module.is_running());
        assert_eq!(module.count(is_run), 6);
        let relay = module.network.relay.borrow();
        let last = relay.received.iter().rfind(|p| is_run(p));
        assert!(matches!(last, Some(Packet::IdlePush(run)) if run.outcome == IdleOutcome::Expired));
    });
}

/// A relay that does not know how a distance was measured would refuse the trip.
#[test]
fn the_relay_is_asked_whether_it_knows_how_a_distance_was_measured() {
    block_on(async {
        let mut module = Module::new().await;
        let measured = TripRecord {
            distance_quality: DistanceQuality::Odometer,
            ..trip(1)
        };
        module.controller.car.queue_trip(measured);
        module.run(5_000).await;
        let is_measured = |p: &Packet| *p == Packet::TripPush(measured);
        assert_eq!(module.count(is_measured), 1);
    });
}

#[test]
fn keepalives_go_as_often_as_someone_needs_them() {
    block_on(async {
        let mut module = Module::new().await;
        // The look for satellites ends with one more.
        module.run(SETTLE_MS + MINUTE_MS).await;
        let before = module.count(is_keepalive);
        module.rest(HOUR_MS).await;
        assert_eq!(module.count(is_keepalive) - before, 20);

        module.use_up_data();
        let before = module.count(is_keepalive);
        module.rest(HOUR_MS).await;
        assert_eq!(module.count(is_keepalive) - before, 6);

        // A new image waits for a packet of the relay, and here none comes.
        let new_image = BootRecord::Unconfirmed { boots: 1 };
        let mut module = Module::boot(new_world(), new_image, |_| {}).await;
        module.relay.answers = Answers::Nothing;
        module.run(30_000).await;
        assert_eq!(module.count(is_keepalive), 2);
    });
}

#[test]
fn above_the_data_cap_trips_and_runs_wait() {
    let is_status = |p: &Packet| matches!(p, Packet::TelemetryPush(_));
    block_on(async {
        let mut module = Module::new().await;
        module.start(700).await;
        module.run(TICK_MS).await;
        module.use_up_data();
        let sent = |module: &Module| [is_trip, is_run, is_status].map(|kind| module.count(kind));
        let before = sent(&module);
        module.controller.car.queue_trip(trip(1));
        // There is one keepalive in this time.
        module.run(13 * MINUTE_MS).await;
        assert!(!module.is_running());
        assert_eq!(sent(&module), before);

        let mut module = module.reboot().await;
        module.controller.link.budget = DataBudgetGovernor::new(module.world.now_ms());
        module.run(5_000).await;
        assert_eq!((module.count(is_trip), module.count(is_run)), (1, 1));
    });
}

#[test]
fn a_run_above_the_data_cap_brings_no_more_keepalives() {
    block_on(async {
        let mut module = Module::new().await;
        module.run(SETTLE_MS).await;
        module.use_up_data();
        module.start(300).await;
        let before = module.count(is_keepalive);
        module.run(4 * MINUTE_MS).await;
        assert!(module.is_running());
        assert!(module.count(is_keepalive) - before <= 1);
    });
}

#[test]
fn the_state_of_the_car_is_recorded_without_a_session_too() {
    block_on(async {
        let mut module = Module::new().await;
        module.network.out_of_reach.set(true);
        module.rest(HOUR_MS).await;
        module.network.out_of_reach.set(false);
        module.rest(HOUR_MS).await;
        let is_state = |record: &&LogBody| matches!(record, LogBody::Telem(_));
        let states = module.records().iter().filter(is_state).count();
        assert!((8..=10).contains(&states), "{states}");
    });
}
