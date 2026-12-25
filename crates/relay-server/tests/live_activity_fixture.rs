//! The Live Activity content the relay pushes. `tests/fixtures/live_activity.json` holds one
//! `content-state` per situation and what the app should read from it; RemoteStarterKit decodes the same
//! file. Run with `UPDATE_FIXTURES=1` to rewrite it from the code's output.

use relay_server::run_activity::RunTracker;
use rstart_proto::{TelemetrySnapshot, VehicleState, UNKNOWN_COOLANT_C};
use serde_json::{json, Value};

const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/live_activity.json"
);
/// 2027-01-15 08:00:00 UTC.
const T: i64 = 1_800_000_000;
const NONE: i16 = UNKNOWN_COOLANT_C;
const CRANKING: VehicleState = VehicleState::Cranking { attempt: 1 };
const PARKED: VehicleState = VehicleState::Parked;
const COOLDOWN: VehicleState = VehicleState::FaultCooldown { remaining_s: 60 };

fn running(remaining_s: u16) -> VehicleState {
    VehicleState::RemoteRunning { remaining_s }
}

/// Feeds `(seconds after T, state, coolant)` to a new tracker and returns the last push's content.
fn content(steps: &[(i64, VehicleState, i16)]) -> Value {
    let mut tracker = RunTracker::default();
    let mut last = None;
    for &(at, vehicle_state, coolant_c) in steps {
        let snapshot = TelemetrySnapshot {
            vehicle_state,
            coolant_c,
            ..Default::default()
        };
        last = tracker
            .observe(&snapshot, None, T + at, T + at)
            .pop()
            .or(last);
    }
    serde_json::to_value(last.expect("a push").content_state).unwrap()
}

fn running_case(
    name: &str,
    steps: &[(i64, VehicleState, i16)],
    ends_at: i64,
    total: i64,
    coolant: Option<i16>,
    start_coolant: Option<i16>,
) -> Value {
    json!({
        "name": name,
        "content_state": content(steps),
        "expected": {
            "phase": "running",
            "end_reason": null,
            "ends_at_unix": ends_at,
            "total_duration_s": total,
            "coolant_c": coolant,
            "start_coolant_c": start_coolant,
        },
    })
}

fn other_case(
    name: &str,
    steps: &[(i64, VehicleState, i16)],
    phase: &str,
    end_reason: Option<&str>,
) -> Value {
    json!({
        "name": name,
        "content_state": content(steps),
        "expected": {
            "phase": phase,
            "end_reason": end_reason,
            "ends_at_unix": null,
            "total_duration_s": 1800,
            "coolant_c": null,
            "start_coolant_c": null,
        },
    })
}

fn cases() -> Value {
    let run = (0, running(900), 20);
    let ended = |name, reason, steps: &[_]| other_case(name, steps, "ended", Some(reason));
    json!([
        other_case("starting", &[(0, CRANKING, -12)], "starting", None),
        running_case(
            "running without coolant",
            &[(0, running(900), NONE)],
            T + 900,
            900,
            None,
            None,
        ),
        running_case(
            "running with coolant",
            &[(0, running(900), -12), (60, running(840), 4)],
            T + 900,
            900,
            Some(4),
            Some(-12),
        ),
        running_case(
            "running and extended",
            &[run, (600, running(600), 41)],
            T + 1200,
            1200,
            Some(41),
            Some(20),
        ),
        ended("ended expired", "expired", &[run, (900, PARKED, 60)]),
        ended("ended stopped", "stopped", &[run, (60, PARKED, 30)]),
        ended(
            "ended failed to start",
            "failedToStart",
            &[(0, CRANKING, 20), (8, COOLDOWN, 20)],
        ),
        ended("ended stalled", "stalled", &[run, (60, COOLDOWN, 30)]),
        ended(
            "ended driving with the key",
            "drivingWithKey",
            &[run, (60, VehicleState::DrivingHidden, 30)],
        ),
    ])
}

/// Seconds between 1970 and Swift's 2001 reference date.
const SWIFT_EPOCH_UNIX: i64 = 978_307_200;

#[test]
fn the_code_produces_the_fixture() {
    let cases = cases();
    // What the fixture says to expect must be what its JSON holds.
    for case in cases.as_array().unwrap() {
        let (state, expected, name) = (&case["content_state"], &case["expected"], &case["name"]);
        let phase = &state["phase"][expected["phase"].as_str().unwrap()];
        assert!(phase.is_object(), "{name}: phase");
        assert_eq!(phase["_0"], expected["end_reason"], "{name}");
        let ends_at = state["endsAt"].as_i64().map(|s| s + SWIFT_EPOCH_UNIX);
        assert_eq!(json!(ends_at), expected["ends_at_unix"], "{name}");
        assert_eq!(
            state["totalDuration"], expected["total_duration_s"],
            "{name}"
        );
        assert_eq!(state["coolantC"], expected["coolant_c"], "{name}");
        assert_eq!(
            state["startCoolantC"], expected["start_coolant_c"],
            "{name}"
        );
        assert_eq!(state["stopStatus"], "none", "{name}");
        assert_eq!(state["extendStatus"], "none", "{name}");
    }
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        let text = serde_json::to_string_pretty(&cases).unwrap() + "\n";
        std::fs::write(PATH, text).unwrap();
        return;
    }
    let committed: Value = serde_json::from_str(&std::fs::read_to_string(PATH).unwrap()).unwrap();
    assert_eq!(committed, cases, "rerun with UPDATE_FIXTURES=1");
}
