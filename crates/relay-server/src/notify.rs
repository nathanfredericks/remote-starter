//! Where notifications go, and the ones that the relay itself composes.

use std::sync::Mutex;

use rstart_proto::{AlertEvent, TelemetrySnapshot};

use crate::config::encode_hex;
use crate::notification_copy::{self, NotificationLevel};
use crate::parks::LockReminder;
use crate::records::RefuelEntry;
use crate::{glance_push, run_activity};

/// Pluggable alert notification sink (e.g. APNs notifier or in-memory test recorder).
pub trait AlertNotifier: Send + Sync + 'static {
    /// Called whenever a newly deduplicated [`AlertEvent`] arrives from `device_id`.
    fn on_alert(&self, device_id: [u8; 8], alert: AlertEvent, snapshot: TelemetrySnapshot);

    /// Called for relay-composed notifications (climate reminder, walk-away unlocked, fill-up
    /// with cost). Returns `false` when the push could not be handed to the sender (the relay
    /// then does not count a climate reminder as sent). The default implementation ignores
    /// them and reports `true`.
    fn on_push(&self, _device_id: [u8; 8], _push: PushNotification) -> bool {
        true
    }

    /// Sends a Live Activity push to the activity tokens in `tokens`.
    fn on_live_activity(
        &self,
        _device_id: [u8; 8],
        _tokens: Vec<String>,
        _push: run_activity::LiveActivityPush,
    ) {
    }

    /// Tells the phone's widgets or controls to reload.
    fn on_reload(&self, _device_id: [u8; 8], _surface: glance_push::Surface) {}

    /// Wakes the app silently so it learns where the car has just parked.
    fn on_park_refresh(&self, _device_id: [u8; 8]) {}
}

/// A notification composed by the relay itself (as opposed to a raw vehicle alert).
#[derive(Clone, Debug, PartialEq)]
pub struct PushNotification {
    /// Notification title.
    pub title: String,
    /// Notification body.
    pub body: String,
    /// APNs category identifier; matches the app's `rstart.category.*` notification categories.
    pub category: Option<&'static str>,
    /// Interruption level; also sets the APNs priority (`5` for passive, else `10`).
    pub level: notification_copy::NotificationLevel,
    /// The last part of the app's request identifier for this notification (for example
    /// `walkAwayUnlocked`), sent as `apns-collapse-id` (see [`notification_copy::notification_id`]).
    pub kind: &'static str,
    /// Structured payload delivered under the top-level `alert` key.
    pub data: serde_json::Value,
}

/// APNs category for the walk-away unlocked notification (app offers a Lock action).
pub const CATEGORY_WALK_AWAY_UNLOCKED: &str = "rstart.category.walkAwayUnlocked";
/// APNs category for the fill-up notification.
const CATEGORY_REFUEL_DETECTED: &str = "rstart.category.refuelDetected";
/// APNs category for the park-time climate reminder.
const CATEGORY_CLIMATE_REMINDER: &str = "rstart.category.climateReminder";

/// Default no-op alert notifier.
#[derive(Default)]
pub(crate) struct NoopAlertNotifier;

impl AlertNotifier for NoopAlertNotifier {
    fn on_alert(&self, _device_id: [u8; 8], _alert: AlertEvent, _snapshot: TelemetrySnapshot) {}
}

/// In-memory alert recorder for integration tests and simulator scenarios.
#[derive(Default)]
pub struct RecordingAlertNotifier {
    alerts: Mutex<Vec<([u8; 8], AlertEvent, TelemetrySnapshot)>>,
    pushes: Mutex<Vec<([u8; 8], PushNotification)>>,
    live_activities: Mutex<Vec<RecordedLiveActivity>>,
    reloads: Mutex<Vec<([u8; 8], glance_push::Surface)>>,
    park_refreshes: Mutex<Vec<[u8; 8]>>,
}

/// A recorded Live Activity push: device, tokens, content.
type RecordedLiveActivity = ([u8; 8], Vec<String>, run_activity::LiveActivityPush);

impl RecordingAlertNotifier {
    /// Creates an empty [`RecordingAlertNotifier`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a cloned snapshot of all alerts recorded so far.
    pub async fn snapshot(&self) -> Vec<([u8; 8], AlertEvent, TelemetrySnapshot)> {
        self.alerts.lock().unwrap().clone()
    }

    /// Returns a cloned snapshot of all relay-composed pushes recorded so far.
    pub async fn pushes(&self) -> Vec<([u8; 8], PushNotification)> {
        self.pushes.lock().unwrap().clone()
    }

    /// Returns all Live Activity pushes recorded so far.
    pub async fn live_activities(&self) -> Vec<RecordedLiveActivity> {
        self.live_activities.lock().unwrap().clone()
    }

    /// Returns all widget and control reloads recorded so far.
    pub async fn reloads(&self) -> Vec<([u8; 8], glance_push::Surface)> {
        self.reloads.lock().unwrap().clone()
    }

    /// Returns the devices of all park refreshes recorded so far.
    pub async fn park_refreshes(&self) -> Vec<[u8; 8]> {
        self.park_refreshes.lock().unwrap().clone()
    }
}

impl AlertNotifier for RecordingAlertNotifier {
    fn on_alert(&self, device_id: [u8; 8], alert: AlertEvent, snapshot: TelemetrySnapshot) {
        self.alerts
            .lock()
            .unwrap()
            .push((device_id, alert, snapshot));
    }

    fn on_push(&self, device_id: [u8; 8], push: PushNotification) -> bool {
        self.pushes.lock().unwrap().push((device_id, push));
        true
    }

    fn on_live_activity(
        &self,
        device_id: [u8; 8],
        tokens: Vec<String>,
        push: run_activity::LiveActivityPush,
    ) {
        self.live_activities
            .lock()
            .unwrap()
            .push((device_id, tokens, push));
    }

    fn on_reload(&self, device_id: [u8; 8], surface: glance_push::Surface) {
        self.reloads.lock().unwrap().push((device_id, surface));
    }

    fn on_park_refresh(&self, device_id: [u8; 8]) {
        self.park_refreshes.lock().unwrap().push(device_id);
    }
}

/// The climate reminder in the words of [`crate::climate::ClimateDecision::Notify`].
pub(crate) fn climate_push(
    device_id: &[u8; 8],
    title: String,
    body: String,
    need: &str,
    forecast_c: Option<i16>,
) -> PushNotification {
    PushNotification {
        title,
        body,
        category: Some(CATEGORY_CLIMATE_REMINDER),
        level: NotificationLevel::Active,
        kind: "climate",
        data: serde_json::json!({
            "type": "ClimateReminder",
            "device_id": encode_hex(device_id),
            "need": need,
            "forecast_c": forecast_c,
        }),
    }
}

/// "Your car is unlocked" or "Check your car is locked", some minutes after the driver left.
pub(crate) fn lock_push(device_id: &[u8; 8], reminder: LockReminder) -> PushNotification {
    let (title, body) = match reminder {
        LockReminder::Unlocked => (
            notification_copy::WALK_AWAY_TITLE,
            notification_copy::WALK_AWAY_BODY,
        ),
        LockReminder::Unknown => (
            notification_copy::LOCK_UNKNOWN_TITLE,
            notification_copy::LOCK_UNKNOWN_BODY,
        ),
    };
    PushNotification {
        title: title.to_string(),
        body: body.to_string(),
        category: Some(CATEGORY_WALK_AWAY_UNLOCKED),
        level: NotificationLevel::Active,
        // The phone's own walk-away reminder uses this identity too, so whichever
        // arrives second replaces the first instead of adding a second notification.
        kind: "walkAwayUnlocked",
        data: serde_json::json!({
            "type": "WalkAwayUnlocked",
            "device_id": encode_hex(device_id),
        }),
    }
}

/// "Fill-up detected", with its volume and cost.
pub(crate) fn refuel_push(e: &RefuelEntry) -> PushNotification {
    PushNotification {
        title: notification_copy::REFUEL_TITLE.to_string(),
        body: notification_copy::refuel_body(e.est_litres_ml, e.cost.cost_millicents),
        category: Some(CATEGORY_REFUEL_DETECTED),
        level: NotificationLevel::Passive,
        kind: "refuel",
        data: serde_json::json!({
            "type": "RefuelDetected",
            "device_id": e.device_id,
            "refuel_id": e.refuel_id,
            "litres_ml": e.est_litres_ml,
            "cost_millicents": e.cost.cost_millicents,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_recorder_keeps_everything_that_comes_at_once() {
        const CAR: [u8; 8] = [7; 8];
        let recorder = RecordingAlertNotifier::new();
        let record_all = || {
            for _ in 0..1000 {
                let push =
                    run_activity::LiveActivityPush::end(run_activity::RunEndReason::Stopped, 0);
                recorder.on_alert(CAR, AlertEvent::RemoteStartExpired, Default::default());
                assert!(recorder.on_push(CAR, lock_push(&CAR, LockReminder::Unlocked)));
                recorder.on_live_activity(CAR, Vec::new(), push);
                recorder.on_reload(CAR, glance_push::Surface::Widgets);
                recorder.on_park_refresh(CAR);
            }
        };
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(record_all);
            }
        });
        let recorded = [
            recorder.snapshot().await.len(),
            recorder.pushes().await.len(),
            recorder.live_activities().await.len(),
            recorder.reloads().await.len(),
            recorder.park_refreshes().await.len(),
        ];
        assert_eq!(recorded, [4000; 5]);
    }
}
