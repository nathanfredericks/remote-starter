//! The remote run a phone's Live Activity shows, followed from car snapshots.
//!
//! Pure: [`RunTracker`] takes snapshots and says what to push. The content state must decode
//! with Swift's default `Codable` for the app's `RunActivityState`, and the end reasons and
//! timings follow the app's own, so the push and the app never disagree about a run.
//! `tests/fixtures/live_activity.json` pins the JSON for both sides.

use rstart_proto::{AlertEvent, FaultCode, TelemetrySnapshot, VehicleState, UNKNOWN_COOLANT_C};
use serde::Serialize;
use serde_json::{json, Value};

/// Swift's default `Date` coding counts seconds from 2001-01-01 UTC.
const SWIFT_EPOCH_UNIX: i64 = 978_307_200;
/// The longest a run can last, and the length sent when there is none to show.
const MAX_RUN_S: i64 = 30 * 60;
const STARTING_STALE_S: i64 = 30;
const RUNNING_STALE_GRACE_S: i64 = 60;
/// No start takes this long, so one still cranking after it has lost its ending.
const STARTING_LIMIT_S: i64 = 5 * 60;
/// How long a finished activity stays on the Lock Screen.
const DISMISSAL_S: i64 = 15 * 60;
/// A smaller move of the end is jitter in the car's remaining time, not an extension.
pub(crate) const END_SHIFT_S: i64 = 30;
/// A run that ends this close to its end time ran out rather than being stopped.
const EXPIRED_SLACK_S: i64 = 5;
const COOLANT_STEP_C: i16 = 5;
/// The app calls the engine warm from here.
const WARM_COOLANT_C: i16 = 55;

/// Why a run ended (`RunEndReason` in the app).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RunEndReason {
    /// The run time was up.
    Expired,
    /// Somebody stopped it.
    Stopped,
    /// The engine never started.
    FailedToStart,
    /// The engine stopped on its own.
    Stalled,
    /// The car was driven away with the key.
    DrivingWithKey,
}

/// `RunPhase` in the app, in the shape Swift gives an enum: `{"case":{"_0":value}}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum RunPhase {
    Starting {},
    Running {},
    Ended {
        #[serde(rename = "_0")]
        reason: RunEndReason,
    },
}

/// The Live Activity's `content-state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentState {
    phase: RunPhase,
    /// Seconds since 2001 (see [`SWIFT_EPOCH_UNIX`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    ends_at: Option<i64>,
    total_duration: i64,
    /// The buttons' progress is known only to the phone that tapped them.
    stop_status: &'static str,
    extend_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    coolant_c: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_coolant_c: Option<i16>,
}

impl ContentState {
    fn new(phase: RunPhase) -> Self {
        Self {
            phase,
            ends_at: None,
            total_duration: MAX_RUN_S,
            stop_status: "none",
            extend_status: "none",
            coolant_c: None,
            start_coolant_c: None,
        }
    }
}

/// One Live Activity push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveActivityPush {
    /// When it was composed (Unix seconds); iOS drops an update older than the one it shows.
    pub timestamp: i64,
    /// `apns-priority`.
    pub priority: &'static str,
    /// What the activity should show.
    pub content_state: ContentState,
}

impl LiveActivityPush {
    /// The last push of a run.
    pub(crate) fn end(reason: RunEndReason, now: i64) -> Self {
        Self {
            timestamp: now,
            priority: "10",
            content_state: ContentState::new(RunPhase::Ended { reason }),
        }
    }

    /// `true` for the last push of a run, after which its token is useless.
    pub(crate) fn is_end(&self) -> bool {
        matches!(self.content_state.phase, RunPhase::Ended { .. })
    }

    /// When the content is out of date, or for an end, when the activity leaves the screen.
    /// APNs need not try to deliver it any later.
    pub fn expiration(&self) -> i64 {
        match self.content_state.phase {
            RunPhase::Starting {} => self.timestamp + STARTING_STALE_S,
            RunPhase::Running {} => {
                let ends_at = self.content_state.ends_at.unwrap_or_default();
                ends_at + SWIFT_EPOCH_UNIX + RUNNING_STALE_GRACE_S
            }
            RunPhase::Ended { .. } => self.timestamp + DISMISSAL_S,
        }
    }

    /// The APNs JSON payload.
    pub fn payload(&self) -> Value {
        let mut aps = json!({
            "timestamp": self.timestamp,
            "event": if self.is_end() { "end" } else { "update" },
            "content-state": self.content_state,
        });
        let date_key = if self.is_end() {
            "dismissal-date"
        } else {
            "stale-date"
        };
        aps[date_key] = json!(self.expiration());
        json!({ "aps": aps })
    }
}

#[derive(Default)]
struct Run {
    /// When the car was last seen cranking.
    cranked: i64,
    /// Start and end (Unix seconds); `None` while cranking.
    running: Option<(i64, i64)>,
    coolant: Option<i16>,
    start_coolant: Option<i16>,
    /// The coolant in the last push that carried one.
    pushed_coolant: Option<i16>,
}

impl Run {
    /// `true` when the car has been quiet for so long that the run must be over, its ending
    /// never having arrived.
    fn is_over(&self, at: i64) -> bool {
        match self.running {
            Some((_, end)) => end + RUNNING_STALE_GRACE_S < at,
            None => self.cranked + STARTING_LIMIT_S < at,
        }
    }

    fn note_coolant(&mut self, coolant_c: i16) {
        self.coolant = (coolant_c != UNKNOWN_COOLANT_C).then_some(coolant_c);
        self.start_coolant = self.start_coolant.or(self.coolant);
    }

    /// `true` when the coolant has moved enough to be worth a push.
    fn coolant_news(&self) -> bool {
        match (self.pushed_coolant, self.coolant) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(old), Some(new)) => {
                old.abs_diff(new) >= COOLANT_STEP_C.unsigned_abs()
                    || (old < WARM_COOLANT_C && new >= WARM_COOLANT_C)
            }
        }
    }

    fn push(&mut self, now: i64, priority: &'static str) -> LiveActivityPush {
        let content_state = match self.running {
            None => ContentState::new(RunPhase::Starting {}),
            Some((start, end)) => {
                self.pushed_coolant = self.coolant.or(self.pushed_coolant);
                ContentState {
                    ends_at: Some(end - SWIFT_EPOCH_UNIX),
                    total_duration: (end - start).min(MAX_RUN_S),
                    coolant_c: self.coolant,
                    start_coolant_c: self.coolant.and(self.start_coolant),
                    ..ContentState::new(RunPhase::Running {})
                }
            }
        };
        LiveActivityPush {
            timestamp: now,
            priority,
            content_state,
        }
    }
}

/// Follows one car's current run.
#[derive(Default)]
pub struct RunTracker {
    run: Option<Run>,
}

impl RunTracker {
    /// Takes a snapshot the car made at `taken`, with the alert it came with if any, and
    /// returns what to push at `now`, in order: a run may end and the next one begin at once.
    pub fn observe(
        &mut self,
        snapshot: &TelemetrySnapshot,
        alert: Option<AlertEvent>,
        taken: i64,
        now: i64,
    ) -> Vec<LiveActivityPush> {
        let mut pushes = Vec::from_iter(self.expire(taken, now));
        match snapshot.vehicle_state {
            VehicleState::Cranking { .. } => {
                // Cranking again after running is a new run.
                if self.run.as_ref().is_some_and(|r| r.running.is_some()) {
                    pushes.extend(self.finish(VehicleState::Parked, None, taken, now));
                }
                let new = self.run.is_none();
                let run = self.run.get_or_insert_default();
                run.cranked = taken;
                run.note_coolant(snapshot.coolant_c);
                if new {
                    pushes.push(run.push(now, "10"));
                }
            }
            VehicleState::RemoteRunning { remaining_s } => {
                let end = taken + i64::from(remaining_s);
                let run = self.run.get_or_insert_default();
                run.note_coolant(snapshot.coolant_c);
                let priority = match run.running {
                    None => {
                        run.running = Some((taken, end));
                        Some("10")
                    }
                    Some((start, old)) if old.abs_diff(end) > END_SHIFT_S.unsigned_abs() => {
                        run.running = Some((start, end));
                        Some("10")
                    }
                    Some(_) => run.coolant_news().then_some("5"),
                };
                pushes.extend(priority.map(|p| run.push(now, p)));
            }
            state => pushes.extend(self.finish(state, alert, taken, now)),
        }
        pushes
    }

    /// Ends a run whose ending never arrived, if there is one as of `at`.
    pub(crate) fn expire(&mut self, at: i64, now: i64) -> Option<LiveActivityPush> {
        if !self.run.as_ref()?.is_over(at) {
            return None;
        }
        self.finish(VehicleState::Parked, None, at, now)
    }

    /// `true` while a run is being followed.
    pub(crate) fn is_active(&self) -> bool {
        self.run.is_some()
    }

    /// The run as it stands, for an activity whose token has only just arrived.
    pub(crate) fn current(&mut self, now: i64) -> Option<LiveActivityPush> {
        Some(self.run.as_mut()?.push(now, "10"))
    }

    fn finish(
        &mut self,
        state: VehicleState,
        alert: Option<AlertEvent>,
        taken: i64,
        now: i64,
    ) -> Option<LiveActivityPush> {
        let reason = end_reason(state, alert, &self.run.take()?, taken);
        Some(LiveActivityPush::end(reason, now))
    }
}

/// Why `run` ended in `state`, as the app's `endReason` decides it. The alert matters because
/// the car reports itself parked while it hands a killed engine off.
fn end_reason(
    state: VehicleState,
    alert: Option<AlertEvent>,
    run: &Run,
    taken: i64,
) -> RunEndReason {
    if let Some(AlertEvent::Fault(code)) = alert {
        if code == FaultCode::MidRunStall {
            return RunEndReason::Stalled;
        }
        if run.running.is_none() {
            return RunEndReason::FailedToStart;
        }
    }
    match state {
        VehicleState::DrivingHidden => RunEndReason::DrivingWithKey,
        VehicleState::FaultCooldown { .. } if run.running.is_none() => RunEndReason::FailedToStart,
        VehicleState::FaultCooldown { .. } => RunEndReason::Stalled,
        _ if run
            .running
            .is_some_and(|(_, end)| end <= taken + EXPIRED_SLACK_S) =>
        {
            RunEndReason::Expired
        }
        _ => RunEndReason::Stopped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_800_000_000;
    const PARKED: VehicleState = VehicleState::Parked;
    const CRANKING: VehicleState = VehicleState::Cranking { attempt: 1 };
    const COOLDOWN: VehicleState = VehicleState::FaultCooldown { remaining_s: 60 };

    fn running(remaining_s: u16) -> VehicleState {
        VehicleState::RemoteRunning { remaining_s }
    }

    /// Observes `state` at `T + at` and returns the priority and content state pushed.
    fn see(
        tracker: &mut RunTracker,
        at: i64,
        state: VehicleState,
        coolant_c: i16,
    ) -> Option<(&'static str, Value)> {
        let snapshot = TelemetrySnapshot {
            vehicle_state: state,
            coolant_c,
            ..Default::default()
        };
        let mut pushes = tracker.observe(&snapshot, None, T + at, T + at);
        assert!(pushes.len() <= 1, "{pushes:?}");
        pushes.pop().map(described)
    }

    fn described(push: LiveActivityPush) -> (&'static str, Value) {
        let state = serde_json::to_value(push.content_state).unwrap();
        (push.priority, state)
    }

    /// Like [`see`] for a parked snapshot that came with a fault alert; returns the end reason.
    fn fault(tracker: &mut RunTracker, at: i64, code: FaultCode) -> Vec<Value> {
        let alert = Some(AlertEvent::Fault(code));
        tracker
            .observe(&TelemetrySnapshot::default(), alert, T + at, T + at)
            .into_iter()
            .map(|p| reason(&described(p).1))
            .collect()
    }

    fn reason(state: &Value) -> Value {
        state["phase"]["ended"]["_0"].clone()
    }

    const NONE: i16 = UNKNOWN_COOLANT_C;

    #[test]
    fn cranking_then_running_push_once_each() {
        let mut t = RunTracker::default();
        assert!(see(&mut t, 0, PARKED, NONE).is_none());
        assert_eq!(see(&mut t, 1, CRANKING, NONE).unwrap().0, "10");
        assert!(see(&mut t, 2, CRANKING, NONE).is_none(), "second attempt");
        let (priority, state) = see(&mut t, 5, running(900), NONE).unwrap();
        assert_eq!(priority, "10");
        assert_eq!(state["phase"], json!({ "running": {} }));
        assert_eq!(state["totalDuration"], 900);
    }

    #[test]
    fn jitter_keeps_the_end_and_an_extension_moves_it() {
        let mut t = RunTracker::default();
        let first = see(&mut t, 0, running(900), NONE).unwrap().1;
        assert!(see(&mut t, 100, running(830), NONE).is_none(), "30 s late");
        assert!(see(&mut t, 200, running(670), NONE).is_none(), "30 s early");
        let (priority, state) = see(&mut t, 300, running(900), NONE).unwrap();
        assert_eq!(priority, "10");
        assert_eq!(
            state["endsAt"].as_i64().unwrap(),
            first["endsAt"].as_i64().unwrap() + 300
        );
        assert_eq!(state["totalDuration"], 1200);
        let longer = see(&mut t, 400, running(1700), NONE).unwrap().1;
        assert_eq!(longer["totalDuration"], 1800, "capped");
    }

    #[test]
    fn coolant_pushes_at_first_value_steps_and_warm() {
        let mut t = RunTracker::default();
        see(&mut t, 0, running(900), NONE).unwrap();
        let mut at = |at: i64, c| see(&mut t, at, running(900 - at as u16), c).map(|p| p.0);
        assert_eq!(at(10, 40), Some("5"), "first known");
        assert_eq!(at(20, 44), None);
        assert_eq!(at(30, 45), Some("5"), "5 degrees");
        assert_eq!(at(40, NONE), None);
        assert_eq!(at(50, 52), Some("5"));
        assert_eq!(at(60, 54), None);
        assert_eq!(at(70, 55), Some("5"), "warm");
        assert_eq!(at(80, 54), None);
        assert_eq!(at(90, 55), None, "warm only the first time");
    }

    #[test]
    fn end_reasons_follow_the_app() {
        use RunEndReason::*;
        let cases = [
            (CRANKING, 10, COOLDOWN, FailedToStart),
            (running(900), 10, COOLDOWN, Stalled),
            (
                running(900),
                10,
                VehicleState::DrivingHidden,
                DrivingWithKey,
            ),
            (running(900), 894, PARKED, Stopped),
            (running(900), 895, PARKED, Expired),
            (running(900), 2000, VehicleState::Hibernating, Expired),
            (CRANKING, 10, PARKED, Stopped),
        ];
        for (from, after, to, reason) in cases {
            let mut t = RunTracker::default();
            see(&mut t, 0, from, NONE).unwrap();
            let (priority, state) = see(&mut t, after, to, 20).unwrap();
            assert_eq!(priority, "10");
            assert_eq!(
                state,
                json!({
                    "phase": { "ended": { "_0": reason } },
                    "totalDuration": 1800,
                    "stopStatus": "none",
                    "extendStatus": "none",
                }),
                "{from:?} to {to:?}"
            );
            assert!(see(&mut t, after + 1, to, NONE).is_none(), "ends once");
        }
    }

    #[test]
    fn a_failed_crank_and_a_stall_are_named_by_their_alerts() {
        // The car says it is parked while it hands off, then cools down.
        let mut t = RunTracker::default();
        see(&mut t, 0, CRANKING, NONE).unwrap();
        assert_eq!(
            fault(&mut t, 6, FaultCode::CrankFailedNoRpm),
            ["failedToStart"]
        );
        assert!(see(&mut t, 9, COOLDOWN, NONE).is_none());

        see(&mut t, 100, running(900), NONE).unwrap();
        assert_eq!(fault(&mut t, 200, FaultCode::MidRunStall), ["stalled"]);

        // Any other fault in a run is judged by the state, and one does not end an active run.
        see(&mut t, 300, running(900), NONE).unwrap();
        let alert = Some(AlertEvent::Fault(FaultCode::CanBusFault));
        let snapshot = TelemetrySnapshot {
            vehicle_state: running(890),
            ..Default::default()
        };
        assert!(t.observe(&snapshot, alert, T + 310, T + 310).is_empty());
        assert_eq!(fault(&mut t, 320, FaultCode::CanBusFault), ["stopped"]);
    }

    #[test]
    fn a_run_that_went_quiet_does_not_carry_into_the_next() {
        let mut t = RunTracker::default();
        see(&mut t, 0, running(900), 60).unwrap();
        assert!(t.expire(T + 960, T + 960).is_none());
        let snapshot = TelemetrySnapshot {
            vehicle_state: running(600),
            coolant_c: 5,
            ..Default::default()
        };
        let pushes: Vec<Value> = t
            .observe(&snapshot, None, T + 5000, T + 5000)
            .into_iter()
            .map(|p| described(p).1)
            .collect();
        assert_eq!(reason(&pushes[0]), "expired");
        assert_eq!(pushes[1]["totalDuration"], 600);
        assert_eq!(pushes[1]["startCoolantC"], 5);
        assert_eq!(pushes.len(), 2);

        // A start that was never heard of again.
        let mut t = RunTracker::default();
        see(&mut t, 0, CRANKING, NONE).unwrap();
        assert!(t.expire(T + 300, T + 300).is_none());
        assert!(t.expire(T + 301, T + 301).is_some());
    }

    #[test]
    fn cranking_after_running_ends_the_old_run_first() {
        let mut t = RunTracker::default();
        see(&mut t, 0, running(900), 60).unwrap();
        let snapshot = TelemetrySnapshot {
            vehicle_state: CRANKING,
            ..Default::default()
        };
        let pushes = t.observe(&snapshot, None, T + 100, T + 100);
        assert!(pushes[0].is_end());
        assert_eq!(
            described(pushes[1].clone()).1["phase"],
            json!({ "starting": {} })
        );
        assert_eq!(pushes.len(), 2);
    }
}
