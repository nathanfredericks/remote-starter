//! When the phone's widgets and controls should be told to reload.
//!
//! Pure: [`GlanceTracker`] compares what a snapshot would show with what was last pushed, and
//! keeps to one push per surface per window because Apple budgets reload pushes. A change inside
//! the window is not lost: it is due when the window ends.

use std::mem::{discriminant, Discriminant};
use std::time::Duration;

use rstart_proto::{LockState, TelemetrySnapshot, VehicleState, UNKNOWN_FUEL_PCT_X2};
use tokio::time::Instant;

use crate::run_activity::END_SHIFT_S;

/// A smaller change in whole-percent fuel is slosh.
const FUEL_STEP_PCT: u8 = 2;

/// Least time between two pushes to one surface.
const WINDOW: Duration = Duration::from_secs(60);

/// Something on the phone that a push can tell to reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Home and Lock Screen widgets.
    Widgets,
    /// Control Center controls.
    Controls,
}

/// What a widget shows of a snapshot.
#[derive(Clone, Copy)]
struct Widgets {
    lock: LockState,
    state: Discriminant<VehicleState>,
    run_end: Option<i64>,
    doors: u8,
    fuel_pct: Option<u8>,
}

impl Widgets {
    fn differs(old: &Self, new: &Self) -> bool {
        let end_moved = match (old.run_end, new.run_end) {
            (Some(a), Some(b)) => a.abs_diff(b) > END_SHIFT_S.unsigned_abs(),
            (a, b) => a != b,
        };
        let fuel_moved = match (old.fuel_pct, new.fuel_pct) {
            (Some(a), Some(b)) => a.abs_diff(b) >= FUEL_STEP_PCT,
            (a, b) => a != b,
        };
        old.lock != new.lock
            || old.state != new.state
            || old.doors != new.doors
            || end_moved
            || fuel_moved
    }
}

/// What the Start control says: Start, Starting or Running.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Off,
    Cranking,
    Running,
}

/// One surface's push budget.
struct Budget<T> {
    /// What the surface was last told. The first value seen counts as told: after a relay
    /// restart there is nothing to compare it with.
    pushed: Option<T>,
    pushed_at: Option<Instant>,
}

impl<T> Default for Budget<T> {
    fn default() -> Self {
        Self {
            pushed: None,
            pushed_at: None,
        }
    }
}

impl<T: Copy> Budget<T> {
    /// Whether to push `value` now.
    fn offer(&mut self, value: T, differs: impl Fn(&T, &T) -> bool, now: Instant) -> bool {
        let Some(pushed) = self.pushed else {
            self.pushed = Some(value);
            return false;
        };
        let is_open = self.pushed_at.is_none_or(|at| now >= at + WINDOW);
        let is_due = is_open && differs(&pushed, &value);
        if is_due {
            self.pushed = Some(value);
            self.pushed_at = Some(now);
        }
        is_due
    }
}

/// One car's widgets and controls.
#[derive(Default)]
pub(crate) struct GlanceTracker {
    latest: Option<(Widgets, Engine)>,
    widgets: Budget<Widgets>,
    controls: Budget<Engine>,
}

impl GlanceTracker {
    /// Takes a snapshot the car made at `taken` (Unix seconds).
    pub(crate) fn observe(&mut self, snapshot: &TelemetrySnapshot, taken: i64) {
        let known_fuel =
            (snapshot.fuel_pct_x2 != UNKNOWN_FUEL_PCT_X2).then_some(snapshot.fuel_pct_x2 / 2);
        let widgets = Widgets {
            lock: snapshot.lock_state,
            state: discriminant(&snapshot.vehicle_state),
            run_end: match snapshot.vehicle_state {
                VehicleState::RemoteRunning { remaining_s } => Some(taken + i64::from(remaining_s)),
                _ => None,
            },
            doors: snapshot.doors_ajar_mask,
            // A reading that drops out leaves the gauge where it was.
            fuel_pct: known_fuel.or_else(|| self.latest.and_then(|(w, _)| w.fuel_pct)),
        };
        let engine = match snapshot.vehicle_state {
            VehicleState::Cranking { .. } => Engine::Cranking,
            VehicleState::RemoteRunning { .. } => Engine::Running,
            _ => Engine::Off,
        };
        self.latest = Some((widgets, engine));
    }

    /// The surfaces to reload now.
    pub(crate) fn due(&mut self, now: Instant) -> Vec<Surface> {
        let mut due = Vec::new();
        if let Some((widgets, engine)) = self.latest {
            if self.widgets.offer(widgets, Widgets::differs, now) {
                due.push(Surface::Widgets);
            }
            if self.controls.offer(engine, |a, b| a != b, now) {
                due.push(Surface::Controls);
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parked() -> TelemetrySnapshot {
        TelemetrySnapshot {
            fuel_pct_x2: 100,
            lock_state: LockState::Locked,
            ..Default::default()
        }
    }

    fn running(remaining_s: u16) -> TelemetrySnapshot {
        TelemetrySnapshot {
            vehicle_state: VehicleState::RemoteRunning { remaining_s },
            ..parked()
        }
    }

    const BOTH: [Surface; 2] = [Surface::Widgets, Surface::Controls];

    /// What `snapshot`, seen `at` seconds after `start`, reloads.
    fn see(t: &mut GlanceTracker, start: Instant, at: u64, s: TelemetrySnapshot) -> Vec<Surface> {
        t.observe(&s, at as i64);
        t.due(start + Duration::from_secs(at))
    }

    #[test]
    fn each_widget_change_pushes_and_noise_does_not() {
        let start = Instant::now();
        let mut t = GlanceTracker::default();
        assert_eq!(see(&mut t, start, 0, parked()), [], "first");
        let mut at = 0;
        let mut s = parked();
        let mut reloads_widgets = |s: TelemetrySnapshot| {
            at += 100;
            see(&mut t, start, at, s).contains(&Surface::Widgets)
        };
        s.lock_state = LockState::Unlocked;
        assert!(reloads_widgets(s), "lock");
        s.doors_ajar_mask = 1;
        assert!(reloads_widgets(s), "doors");
        s.fuel_pct_x2 = 98;
        assert!(!reloads_widgets(s), "1 % of fuel");
        s.fuel_pct_x2 = UNKNOWN_FUEL_PCT_X2;
        assert!(!reloads_widgets(s), "fuel reading lost");
        s.fuel_pct_x2 = 96;
        assert!(reloads_widgets(s), "2 % of fuel");
        s.vbat_mv = 14_000;
        assert!(!reloads_widgets(s), "not shown");
        s.vehicle_state = VehicleState::DrivingHidden;
        assert!(reloads_widgets(s), "state");
    }

    #[test]
    fn run_end_jitter_is_ignored_and_controls_push_only_on_a_flip() {
        let start = Instant::now();
        let mut t = GlanceTracker::default();
        see(&mut t, start, 0, parked());
        assert_eq!(see(&mut t, start, 100, running(900)), BOTH);
        assert_eq!(see(&mut t, start, 200, running(830)), []);
        assert_eq!(see(&mut t, start, 300, running(1000)), [Surface::Widgets]);
        assert_eq!(see(&mut t, start, 400, parked()), BOTH);
    }

    #[test]
    fn the_start_control_hears_that_the_engine_runs_after_the_crank() {
        let start = Instant::now();
        let mut t = GlanceTracker::default();
        let cranking = TelemetrySnapshot {
            vehicle_state: VehicleState::Cranking { attempt: 1 },
            ..parked()
        };
        see(&mut t, start, 0, parked());
        assert_eq!(see(&mut t, start, 10, cranking), BOTH);
        assert_eq!(
            see(&mut t, start, 15, running(900)),
            [],
            "window still shut"
        );
        assert_eq!(t.due(start + Duration::from_secs(70)), BOTH);
    }

    #[test]
    fn a_change_inside_the_window_is_pushed_when_it_ends_if_it_still_holds() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        for engine_came_back in [false, true] {
            let mut t = GlanceTracker::default();
            see(&mut t, start, 0, parked());
            assert_eq!(see(&mut t, start, 10, running(900)), BOTH);
            assert_eq!(see(&mut t, start, 20, parked()), []);
            if engine_came_back {
                assert_eq!(see(&mut t, start, 40, running(870)), []);
            }
            assert_eq!(t.due(after(69)), []);
            let reloads = if engine_came_back { &[][..] } else { &BOTH };
            assert_eq!(t.due(after(70)), reloads);
            assert_eq!(t.due(after(200)), [], "once");
        }
    }
}
