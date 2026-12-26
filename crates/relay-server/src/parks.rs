//! The present park of each car, and what is still to do for it: the climate reminder, the
//! unlocked reminder, and telling the app where the car stands. In memory only.

use std::collections::HashMap;
use std::time::Duration;

use rstart_proto::{LocationReport, LockState, TelemetrySnapshot, VehicleState};
use tokio::time::Instant;

use crate::clock::Now;
use crate::records::Fix;

/// The oldest fix that says where the car parked rather than where it was before.
pub(crate) const FRESH_FIX_S: u16 = 3 * 60;

/// Where the car is parked, if the snapshot says so.
pub(crate) fn parked_fix(snapshot: &TelemetrySnapshot) -> Option<Fix> {
    let LocationReport::ParkedFix {
        lat_e7,
        lon_e7,
        acc_m,
        age_min,
    } = snapshot.location
    else {
        return None;
    };
    Some(Fix {
        lat_e7,
        lon_e7,
        accuracy_m: acc_m,
        age_s: u16::try_from(age_min.saturating_mul(60)).unwrap_or(u16::MAX),
    })
}

/// Why the driver is reminded to lock the car.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockReminder {
    Unlocked,
    /// The car can't tell.
    Unknown,
}

/// When to look whether the car was left unlocked.
#[derive(Clone, Copy)]
enum Look {
    Never,
    /// The car reports the park at the shift into Park. The driver, who has yet to lock it, still
    /// sits in it then.
    AfterKeyOff(Duration),
    At(Instant),
}

pub(crate) struct Park {
    /// When the car parked (Unix seconds).
    pub(crate) parked_unix: i64,
    /// While set, the climate decision waits for a fresh parked fix, since this time (Unix seconds).
    climate_waiting_since: Option<i64>,
    look: Look,
    /// The app has not yet been told this park's position is known.
    refresh_due: bool,
}

impl Park {
    /// Whether a trip that ended at `end_unix` led to this park, and is not an older one that
    /// waited in the car for a signal.
    pub(crate) fn is_end_of_trip(&self, end_unix: u32) -> bool {
        self.parked_unix <= parked_by(end_unix)
    }
}

/// When the park that a trip led to had begun at the latest (Unix seconds). The slack is for the
/// car's clock against the relay's.
pub(crate) fn parked_by(end_unix: u32) -> i64 {
    const CLOCK_SLACK_SECS: i64 = 120;
    i64::from(end_unix) + CLOCK_SLACK_SECS
}

#[derive(Default)]
pub(crate) struct Parks {
    cars: HashMap<[u8; 8], Park>,
    /// Where each car parked last, and when it had done so at the latest (Unix seconds).
    places: HashMap<[u8; 8], (Fix, i64)>,
    /// Local day (days since 1970-01-01) of the last climate reminder per car.
    reminded: HashMap<[u8; 8], i64>,
}

impl Parks {
    pub(crate) fn of(&self, device_id: &[u8; 8]) -> Option<&Park> {
        self.cars.get(device_id)
    }

    /// Replaces the present park. `unlocked_reminder` is how long after the key-off the locks are
    /// looked at, if at all.
    pub(crate) fn begin(
        &mut self,
        device_id: [u8; 8],
        parked_unix: i64,
        climate_waiting_since: Option<i64>,
        unlocked_reminder: Option<Duration>,
    ) {
        let park = Park {
            parked_unix,
            climate_waiting_since,
            look: unlocked_reminder.map_or(Look::Never, Look::AfterKeyOff),
            refresh_due: true,
        };
        self.cars.insert(device_id, park);
    }

    /// Ends the reminders of the present park, because the car has parked again since.
    pub(crate) fn end_reminders(&mut self, device_id: &[u8; 8]) {
        if let Some(park) = self.cars.get_mut(device_id) {
            park.climate_waiting_since = None;
            park.look = Look::Never;
        }
    }

    /// Keeps where a car has parked, unless that of a later park is held: the report of the park can
    /// still be on its way. `parked_by` is when the park had begun at the latest (Unix seconds).
    pub(crate) fn hold_place(&mut self, device_id: [u8; 8], place: Fix, parked_by: i64) {
        let held = self.places.get(&device_id);
        if held.is_none_or(|(_, held)| parked_by >= *held) {
            self.places.insert(device_id, (place, parked_by));
        }
    }

    /// The place held, if it is that of a park which began at `parked_unix`.
    pub(crate) fn place_held(&self, device_id: &[u8; 8], parked_unix: i64) -> Option<Fix> {
        let (place, parked_by) = self.places.get(device_id)?;
        (parked_unix <= *parked_by).then_some(*place)
    }

    /// `true` once per park, for the first fresh position after it.
    pub(crate) fn wants_position(&mut self, device_id: &[u8; 8], place: Option<Fix>) -> bool {
        let is_fresh = place.is_some_and(|fix| fix.age_s <= FRESH_FIX_S);
        let park = self.cars.get_mut(device_id).filter(|_| is_fresh);
        park.is_some_and(|p| std::mem::take(&mut p.refresh_due))
    }

    /// Ends the wait of the climate decision for a parked position. Returns whether the decision is
    /// still to be made.
    ///
    /// The wait counts from the key-off if that is later: the car reports the park at the shift
    /// into Park, and takes its fix only once the key is off.
    pub(crate) fn settle_climate(
        &mut self,
        device_id: &[u8; 8],
        key_off_unix: i64,
        now: Now,
    ) -> bool {
        const MAX_WAIT_SECS: i64 = 180;
        let park = self.cars.get_mut(device_id);
        park.and_then(|p| p.climate_waiting_since.take())
            .is_some_and(|since| now.unix - since.max(key_off_unix) <= MAX_WAIT_SECS)
    }

    /// Whether the climate reminder of this local day has been sent.
    pub(crate) fn is_reminded(&self, device_id: &[u8; 8], day: i64) -> bool {
        self.reminded.get(device_id) == Some(&day)
    }

    pub(crate) fn set_reminded(&mut self, device_id: [u8; 8], day: i64) {
        self.reminded.insert(device_id, day);
    }

    /// Starts the wait for the unlocked reminder if the key is off. Called after each packet: the
    /// key can be on again a moment later.
    pub(crate) fn note_key(
        &mut self,
        device_id: &[u8; 8],
        car: Option<&TelemetrySnapshot>,
        now: Now,
    ) {
        let key_on = car.is_some_and(|s| s.vehicle_state == VehicleState::DrivingHidden);
        if let Some(park) = self.cars.get_mut(device_id) {
            if let (Look::AfterKeyOff(delay), false) = (park.look, key_on) {
                park.look = Look::At(now.mono + delay);
            }
        }
    }

    /// Looks at the locks once per park, when it is time. Returns a reminder if the car stands there
    /// with all doors closed and is not known to be locked.
    pub(crate) fn lock_reminder(
        &mut self,
        device_id: &[u8; 8],
        car: Option<&TelemetrySnapshot>,
        now: Now,
    ) -> Option<LockReminder> {
        match self.cars.get_mut(device_id) {
            Some(park) if matches!(park.look, Look::At(time) if now.mono >= time) => {
                park.look = Look::Never;
            }
            _ => return None,
        }
        let car =
            car.filter(|s| s.doors_ajar_mask == 0 && s.vehicle_state == VehicleState::Parked)?;
        match car.lock_state {
            LockState::Unlocked => Some(LockReminder::Unlocked),
            LockState::Unknown => Some(LockReminder::Unknown),
            LockState::Locked => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use crate::RecordingAlertNotifier;
    use rstart_proto::{DoorMask, TripRecord};
    use std::sync::Arc;

    const CAR: [u8; 8] = [7; 8];
    const DELAY: Duration = Duration::from_secs(300);

    fn unlocked(vehicle_state: VehicleState) -> TelemetrySnapshot {
        TelemetrySnapshot {
            vehicle_state,
            lock_state: LockState::Unlocked,
            ..Default::default()
        }
    }

    fn after(start: Instant, seconds: u64) -> Now {
        Now {
            unix: 0,
            mono: start + Duration::from_secs(seconds),
        }
    }

    #[test]
    fn a_car_left_unlocked_is_found_once_when_the_time_is_up() {
        let (start, parked) = (Instant::now(), unlocked(VehicleState::Parked));
        let mut parks = Parks::default();
        parks.begin(CAR, 0, None, Some(DELAY));
        parks.note_key(&CAR, Some(&parked), after(start, 0));
        // What the car says later does not begin the wait again.
        parks.note_key(&CAR, Some(&parked), after(start, 200));
        for (seconds, is_found) in [(299, false), (300, true), (301, false), (900, false)] {
            parks.note_key(&CAR, Some(&parked), after(start, seconds));
            let found = parks.lock_reminder(&CAR, Some(&parked), after(start, seconds));
            assert_eq!(found.is_some(), is_found, "after {seconds} s");
        }
    }

    /// The key can be on again before the relay looks at the time.
    #[test]
    fn the_wait_for_the_locks_begins_at_the_first_key_off() {
        let (key_on, parked) = (
            unlocked(VehicleState::DrivingHidden),
            unlocked(VehicleState::Parked),
        );
        let start = Instant::now();
        let mut parks = Parks::default();
        parks.begin(CAR, 0, None, Some(DELAY));
        for (car, seconds) in [(key_on, 0), (key_on, 900), (parked, 1000), (key_on, 1000)] {
            parks.note_key(&CAR, Some(&car), after(start, seconds));
        }
        assert!(parks
            .lock_reminder(&CAR, Some(&parked), after(start, 1299))
            .is_none());
        assert!(parks
            .lock_reminder(&CAR, Some(&parked), after(start, 1300))
            .is_some());
    }

    #[test]
    fn a_car_that_can_not_tell_has_its_own_reminder() {
        let (start, mut car) = (Instant::now(), unlocked(VehicleState::Parked));
        car.lock_state = LockState::Unknown;
        let mut parks = Parks::default();
        parks.begin(CAR, 0, None, Some(DELAY));
        parks.note_key(&CAR, None, after(start, 0));
        let reminder = parks.lock_reminder(&CAR, Some(&car), after(start, 300));
        assert_eq!(reminder, Some(LockReminder::Unknown));
    }

    #[test]
    fn a_car_that_is_locked_open_or_in_use_has_no_reminder() {
        let (start, parked) = (Instant::now(), unlocked(VehicleState::Parked));
        let [mut locked, mut open] = [parked; 2];
        locked.lock_state = LockState::Locked;
        open.doors_ajar_mask = DoorMask::DRIVER;
        let in_use = unlocked(VehicleState::DrivingHidden);
        for car in [Some(locked), Some(open), Some(in_use), None] {
            let mut parks = Parks::default();
            parks.begin(CAR, 0, None, Some(DELAY));
            parks.note_key(&CAR, None, after(start, 0));
            assert!(parks
                .lock_reminder(&CAR, car.as_ref(), after(start, 300))
                .is_none());
            // The locks are looked at once, when the driver has had the time to lock them.
            let later = parks.lock_reminder(&CAR, Some(&parked), after(start, 301));
            assert!(later.is_none(), "{car:?}");
        }
    }

    #[test]
    fn a_later_park_has_its_own_reminder_or_none() {
        let (start, parked) = (Instant::now(), unlocked(VehicleState::Parked));
        for (reminder, is_found) in [(Some(DELAY), true), (None, false)] {
            let mut parks = Parks::default();
            parks.begin(CAR, 0, None, Some(DELAY));
            parks.note_key(&CAR, Some(&parked), after(start, 0));
            parks.begin(CAR, 200, None, reminder);
            parks.note_key(&CAR, Some(&parked), after(start, 200));
            assert!(parks
                .lock_reminder(&CAR, Some(&parked), after(start, 499))
                .is_none());
            let found = parks.lock_reminder(&CAR, Some(&parked), after(start, 500));
            assert_eq!(found.is_some(), is_found, "{reminder:?}");
        }
    }

    /// The first position says whether the car is at home. A later one must not decide again, also
    /// when the first came too late.
    #[test]
    fn a_climate_decision_waits_for_one_position() {
        for (waited_s, is_in_time) in [(0, true), (180, true), (181, false)] {
            let now = Now {
                unix: 1_000 + waited_s,
                mono: tokio::time::Instant::now(),
            };
            let mut parks = Parks::default();
            parks.begin(CAR, 1_000, Some(1_000), None);
            assert_eq!(parks.settle_climate(&CAR, 1_000, now), is_in_time);
            assert!(!parks.settle_climate(&CAR, now.unix, now), "{waited_s} s");
        }
    }

    #[tokio::test]
    async fn climate_reminder_stale_fix_defers_until_parked_fix() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;

        // Stale (120 s old) fix: nothing yet.
        park(&relay, Some(fix(HALIFAX, 120))).await;
        assert_eq!(notifier.pushes().await.len(), 0);
        // An old parked fix in telemetry does not count; a fresh one decides.
        report(&relay, parked_fix_snapshot(HALIFAX, 30)).await;
        assert_eq!(notifier.pushes().await.len(), 0);
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
        // Only once per park.
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;
        assert_eq!(notifier.pushes().await.len(), 1);

        // No fix at all, and the parked fix is outside home: no push.
        park(&relay, None).await;
        report(&relay, parked_fix_snapshot(BRIDGEWATER, 0)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    /// The trip that led to a park at home, with the key off at `key_off`.
    fn trip_home(key_off: i64) -> TripRecord {
        TripRecord {
            end_unix: key_off as u32,
            end_fix: Some(fix(HALIFAX, 20)),
            ..trip(1, 0, None, 500)
        }
    }

    /// The car reports the park at the shift into Park, and its trip after the key-off.
    #[tokio::test]
    async fn the_wait_for_a_climate_fix_counts_from_the_key_off() {
        // Seconds since the alert at which the key went off and the trip arrived.
        for (key_off, arrival, reminders) in [
            (0, 60, 1),
            (150, 210, 1),
            (3600, 3780, 1),
            (3600, 3781, 0),
            // The alert itself came late: the trip still has the whole wait after it.
            (-60, 180, 1),
            (-60, 181, 0),
        ] {
            let notifier = Arc::new(RecordingAlertNotifier::new());
            let clock = test_clock(EVENING);
            let relay = climate_setup_with_clock(notifier.clone(), clock.clone()).await;
            park(&relay, None).await;
            set_clock(&clock, EVENING + arrival);
            drive(&relay, trip_home(EVENING + key_off)).await;
            assert_eq!(
                notifier.pushes().await.len(),
                reminders,
                "key off at {key_off} s, trip at {arrival} s"
            );
        }
    }

    /// The answer to a command can bring the parked fix before the trip does.
    #[tokio::test]
    async fn a_parked_fix_long_after_the_shift_into_park_settles_the_climate_decision() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let clock = test_clock(EVENING);
        let relay = climate_setup_with_clock(notifier.clone(), clock.clone()).await;
        park(&relay, None).await;
        set_clock(&clock, EVENING + 3700);
        report(&relay, parked_fix_snapshot(HALIFAX, 1)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
        drive(&relay, trip_home(EVENING + 3600)).await;
        assert_eq!(notifier.pushes().await.len(), 1, "once per park");
    }

    /// A park reported more than 10 minutes late starts no reminder, so its fix must not
    /// settle the decision of the park before it.
    #[tokio::test]
    async fn a_park_reported_late_ends_the_climate_decision_of_the_park_before_it() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        park(&relay, None).await;
        raise(&relay, 900, parked(None)).await;
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;
        assert!(notifier.pushes().await.is_empty());
    }

    #[tokio::test]
    async fn a_trip_before_its_park_settles_the_climate_decision_once() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        let mut t = trip(1, 0, None, 500);
        t.end_unix = EVENING as u32;
        t.end_fix = Some(fix(HALIFAX, 20));
        drive(&relay, t).await;

        park(&relay, None).await;
        assert_eq!(notifier.pushes().await.len(), 1);
        drive(&relay, t).await;
        assert_eq!(notifier.pushes().await.len(), 1);

        t.trip_id = 2;
        drive(&relay, t).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    #[tokio::test]
    async fn climate_reminder_deferred_decision_uses_trip_end_fix() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;

        // Parked with no fix: the decision waits.
        park(&relay, None).await;
        assert_eq!(notifier.pushes().await.len(), 0);
        // The trip record carries the parked fix as its end fix, which settles it.
        let mut t = trip(1, 0, None, 500);
        t.end_unix = EVENING as u32;
        t.end_fix = Some(fix(HALIFAX, 20));
        drive(&relay, t).await;
        let pushes = notifier.pushes().await;
        assert_eq!(pushes.len(), 1);
        assert_eq!(
            pushes[0].1.category,
            Some("rstart.category.climateReminder")
        );
        assert_eq!(pushes[0].1.kind, "climate", "the app's climate identifier");
        assert_eq!(pushes[0].1.data["need"], "heat");
        assert_eq!(pushes[0].1.data["forecast_c"], -12);
        // A parked-fix snapshot arriving afterwards doesn't push again.
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    /// The fix that came with the park counts, whatever the trip says about its end.
    #[tokio::test]
    async fn a_trip_does_not_decide_again_about_a_park_whose_place_was_known() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        park(&relay, Some(fix(BRIDGEWATER, 5))).await;
        drive(&relay, trip_home(EVENING)).await;
        assert!(notifier.pushes().await.is_empty());
    }

    #[tokio::test]
    async fn a_trip_without_a_place_leaves_the_climate_decision_open() {
        let notifier = Arc::new(RecordingAlertNotifier::new());
        let relay = climate_setup(notifier.clone()).await;
        park(&relay, None).await;
        let without_place = TripRecord {
            end_fix: None,
            ..trip_home(EVENING)
        };
        drive(&relay, without_place).await;
        report(&relay, parked_fix_snapshot(HALIFAX, 0)).await;
        assert_eq!(notifier.pushes().await.len(), 1);
    }

    /// After a time without signal the car sends its trips oldest first, each with the place
    /// where that trip ended.
    #[tokio::test]
    async fn a_trip_from_before_this_park_does_not_settle_the_climate_decision() {
        for (earlier, now_at, reminders) in [(BRIDGEWATER, HALIFAX, 1), (HALIFAX, BRIDGEWATER, 0)] {
            let notifier = Arc::new(RecordingAlertNotifier::new());
            let relay = climate_setup(notifier.clone()).await;
            park(&relay, None).await;
            for (id, minutes_ago) in [(1, 60), (2, 15)] {
                let mut t = trip(id, 0, None, 500);
                t.end_unix = (EVENING - minutes_ago * 60) as u32;
                t.end_fix = Some(fix(earlier, 20));
                drive(&relay, t).await;
            }
            report(&relay, parked_fix_snapshot(now_at, 0)).await;
            assert_eq!(notifier.pushes().await.len(), reminders);
        }
    }
}
