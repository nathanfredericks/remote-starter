//! The app's notification wording, mirrored so a relay push for a car alert reads, groups and
//! behaves exactly like the local notification the app posts for the same alert.
//!
//! The app's copy (`NotificationContentBuilder` in RemoteStarterKit) is the source. Both sides are pinned
//! to `tests/fixtures/alert_notifications.json`: a Rust test checks [`alert_copy`] against it and
//! a RemoteStarterKit test checks the app against it, so a wording change on either side fails a test
//! until the fixture and the other side follow. The relay's own pushes (walk-away, climate,
//! fill-up) are pinned in the same file: their titles are the app's, and so is the fill-up body.
//!
//! Numbers are formatted as the app formats them in English (Canada): one-decimal volts rounded
//! half to even, whole metres and km/h with a comma every three digits, and whole degrees
//! Celsius with a no-break space before `°C`.

use rstart_proto::{
    AlertEvent, FaultCode, TelemetrySnapshot, ValidityFlags, ValidityFlags2, VehicleState,
    UNKNOWN_FUEL_PCT_X2,
};

use crate::api::FaultCodeName;
use crate::config::encode_hex;

/// How loudly a notification may interrupt (`aps.interruption-level`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationLevel {
    /// Listed quietly, no sound.
    Passive,
    /// A normal banner and sound.
    Active,
    /// Breaks through Focus.
    TimeSensitive,
}

impl NotificationLevel {
    /// The `aps.interruption-level` value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passive => "passive",
            Self::Active => "active",
            Self::TimeSensitive => "time-sensitive",
        }
    }

    /// The `apns-priority` header: `5` (power-considerate) for passive, else `10`.
    pub fn priority(self) -> &'static str {
        match self {
            Self::Passive => "5",
            _ => "10",
        }
    }
}

/// App notification category identifiers (`aps.category`).
pub(crate) mod category {
    /// The run ended in a way where trying again makes sense.
    pub(crate) const RESTARTABLE: &str = "rstart.category.restartable";
    /// The battery is low and a remote start can charge it: Start Car.
    pub(crate) const BATTERY_LOW: &str = "rstart.category.batteryLow";
    /// Everything else.
    pub(crate) const ACTIVITY: &str = "rstart.category.activity";
}

/// What a car-alert notification says and how it behaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertCopy {
    /// Notification title.
    pub title: String,
    /// Notification body.
    pub body: String,
    /// Interruption level.
    pub level: NotificationLevel,
    /// `aps.category`.
    pub category: &'static str,
    /// The last part of the request identifier, for example `fault.midRunStall`. See
    /// [`notification_id`].
    pub kind: String,
}

/// The app's request identifier for a notification of `kind` about `device_id`, for example
/// `rstart.a1b2c3d4e5f60718.engineWarm`. The relay sends it as `apns-collapse-id`, which iOS uses as the
/// remote notification's request identifier, so a push and the app's local notification for the
/// same thing share one identity.
pub fn notification_id(device_id: [u8; 8], kind: &str) -> String {
    format!("rstart.{}.{kind}", encode_hex(&device_id))
}

/// The app's thread identifier for `device_id` (`aps.thread-id`): one thread per vehicle.
pub fn thread_id(device_id: [u8; 8]) -> String {
    format!("vehicle.{}", encode_hex(&device_id))
}

/// The notification the app shows for `alert`, or `None` for kinds the app does not notify
/// (a parking and a fill-up only feed its activity log; the relay composes its own pushes for
/// them).
pub fn alert_copy(alert: AlertEvent, snapshot: &TelemetrySnapshot) -> Option<AlertCopy> {
    use category::{ACTIVITY, BATTERY_LOW, RESTARTABLE};
    use NotificationLevel::{Active, TimeSensitive};

    let copy = |title: &str, body: String, level, category, kind: &str| AlertCopy {
        title: title.to_string(),
        body,
        level,
        category,
        kind: kind.to_string(),
    };
    Some(match alert {
        AlertEvent::Fault(code) => {
            let (title, body, level, category) = fault(code);
            let name = FaultCodeName::from(code).as_str();
            copy(
                title,
                body.to_string(),
                level,
                category,
                &format!("fault.{}", lower_first(name)),
            )
        }
        AlertEvent::LowBatteryWarning { vbat_mv } => {
            let reading = volts(vbat_mv);
            let is_hibernating = snapshot.vehicle_state == VehicleState::Hibernating;
            let is_locked = snapshot.vehicle_state == VehicleState::LowBatteryLockout
                || snapshot.flags & ValidityFlags::START_LOCKOUT != 0;
            let is_critical = vbat_mv < LOCKOUT_BELOW_MV;
            let (title, body, level, category) = if is_hibernating {
                (
                    "Car hibernating",
                    format!("The battery is at {reading}, so the car is sleeping to save power."),
                    TimeSensitive,
                    ACTIVITY,
                )
            } else if is_locked && (is_critical || !is_last_notice(vbat_mv)) {
                let mut body = format!("The battery is at {reading}, so Start is turned off.");
                // A broken sense wire reads 0 and switches nothing off.
                if is_critical && vbat_mv > 0 {
                    // The lockout comes up to five hours before that, the last notice one hour.
                    body += " Drive the car to charge it, or the module switches off within a few hours.";
                }
                ("Start locked", body, TimeSensitive, ACTIVITY)
            } else {
                let offers_start = !is_locked && can_start(snapshot);
                let (news, now) = if is_last_notice(vbat_mv) {
                    let news =
                        " The module switches off in about an hour so the car can still start.";
                    (news, " now")
                } else {
                    ("", "")
                };
                let advice = if offers_start {
                    format!(
                        "Start the car{now} to charge it. Make sure it’s out in the open first."
                    )
                } else {
                    "Drive the car to charge it.".into()
                };
                (
                    "Battery low",
                    format!("The battery is at {reading}.{news} {advice}"),
                    Active,
                    if offers_start { BATTERY_LOW } else { ACTIVITY },
                )
            };
            copy(title, body, level, category, "lowBattery")
        }
        AlertEvent::RemoteStartExpired => copy(
            "Run ended",
            "The engine turned off when the run time was up.".into(),
            Active,
            RESTARTABLE,
            "runEnded",
        ),
        AlertEvent::OtaCompleted {
            firmware_version: v,
        } => copy(
            "Firmware updated",
            format!(
                "The car is now running firmware {}.{}.{}.",
                v >> 16,
                (v >> 8) & 0xFF,
                v & 0xFF
            ),
            Active,
            ACTIVITY,
            "firmwareUpdated",
        ),
        AlertEvent::WarmupReady { coolant_c } => copy(
            "Ready to go",
            format!("The engine is warm at {}.", celsius(coolant_c)),
            Active,
            ACTIVITY,
            "engineWarm",
        ),
        AlertEvent::Parked { .. } | AlertEvent::RefuelDetected { .. } => return None,
    })
}

/// Below this a parked car gives one last notice before its module switches off (its
/// `vbat_hibernate_mv`, and `BatteryStatus.hibernateThreshold` in the app).
const LAST_NOTICE_BELOW_MV: u16 = 12_200;
/// Below this the car locks starts out (its `vbat_critical_lockout_mv`).
const LOCKOUT_BELOW_MV: u16 = 11_850;

/// Whether a low battery alert says that the module switches off in about an hour.
pub(crate) fn is_last_notice(vbat_mv: u16) -> bool {
    vbat_mv < LAST_NOTICE_BELOW_MV
}

/// The car refuses a start below this fuel level (its `low_fuel_threshold_x2`).
const START_MIN_FUEL_PCT_X2: u8 = 20;

/// Whether the car would take a start now, as far as `snapshot` tells. The battery is judged apart.
fn can_start(snapshot: &TelemetrySnapshot) -> bool {
    let fuel_known = snapshot.flags & ValidityFlags::FUEL_VALID != 0
        && snapshot.fuel_pct_x2 != UNKNOWN_FUEL_PCT_X2;
    let needs_repair = snapshot.flags2 & ValidityFlags2::FAULT_LATCHED != 0;
    snapshot.vehicle_state == VehicleState::Parked
        && fuel_known
        && snapshot.fuel_pct_x2 >= START_MIN_FUEL_PCT_X2
        && !needs_repair
}

/// Title of the relay's walk-away push: the app's walk-away reminder title. The app's body ("You
/// walked away from it.") is not used: the relay fires on a timer after parking, not when the
/// phone leaves.
pub const WALK_AWAY_TITLE: &str = "Your car is unlocked";
/// Body of the relay's walk-away push (relay-only wording, see [`WALK_AWAY_TITLE`]).
pub const WALK_AWAY_BODY: &str = "The car is parked and unlocked. Lock it from here.";
/// Title of the same reminder when the car can't tell if it is locked, as the app words it.
pub const LOCK_UNKNOWN_TITLE: &str = "Check your car is locked";
/// Its body in the relay's push (relay-only wording, see [`WALK_AWAY_TITLE`]).
pub const LOCK_UNKNOWN_BODY: &str = "The car is parked. Lock it from here.";
/// Title of the fill-up push, as the app words it.
pub const REFUEL_TITLE: &str = "Fill-up detected";

/// The app's climate reminder title for `need` (`"heat"`, `"cool"` or `"none"`).
pub(crate) fn climate_title(need: &str) -> &'static str {
    match need {
        "heat" => "It’s cold out",
        "cool" => "It’s hot out",
        _ => "It’s mild out",
    }
}

/// The app's fill-up body: litres with one decimal, and the cost when it is known.
pub fn refuel_body(litres_ml: u32, cost_millicents: Option<i64>) -> String {
    let litres = litres(litres_ml);
    match cost_millicents {
        Some(mc) => format!("About {litres} for {}.", crate::prices::format_dollars(mc)),
        None => format!("About {litres}."),
    }
}

const RESET_BODY: &str = "The car’s controller had a hardware problem and reset.";
const CAR_FAULT_BODY: &str =
    "The car found a hardware fault. Start stays off until it is repaired.";

/// `(title, body, level, category)` for a fault, as the app words it.
fn fault(code: FaultCode) -> (&'static str, &'static str, NotificationLevel, &'static str) {
    use category::{ACTIVITY, RESTARTABLE};
    use FaultCode::*;
    use NotificationLevel::{Active, Passive};
    match code {
        UnauthorizedBrakeAbort => ("Engine stopped", "The brake was pressed.", Active, ACTIVITY),
        MidRunStall => (
            "Engine stalled",
            "The engine stalled and was turned off.",
            Active,
            RESTARTABLE,
        ),
        // One crank attempt per start command, so the copy names no attempt count.
        CrankFailedNoRpm => (
            "Car didn’t start",
            "The car tried to start, but the engine didn’t run.",
            Active,
            RESTARTABLE,
        ),
        LowFuelCutoff => (
            "Fuel too low",
            "The engine stopped because the fuel is too low.",
            Active,
            ACTIVITY,
        ),
        ExpanderBusFault => ("Controller reset", RESET_BODY, Passive, ACTIVITY),
        CanBusFault => (
            "Engine computer silent",
            "The engine computer didn’t respond.",
            Passive,
            ACTIVITY,
        ),
        OtaVerifyFailed => (
            "Firmware update failed",
            "The update couldn’t be verified.",
            Active,
            ACTIVITY,
        ),
        OtaRolledBack => (
            "Firmware rolled back",
            "The update failed and the car went back to its old firmware.",
            Active,
            ACTIVITY,
        ),
        StartStuck | StartSenseFault | FailSafeSelfTestFailed | BrakeSenseFault => {
            ("Car fault", CAR_FAULT_BODY, Active, ACTIVITY)
        }
        EngineStillRunning => (
            "Engine still running",
            "The engine is still running. Unplug the OBD connector, then pull F1.",
            Active,
            ACTIVITY,
        ),
        StartAbandonedCarAwake => (
            "Start cancelled",
            "The car wasn’t ready, so the start was cancelled. Try again in a minute.",
            Active,
            RESTARTABLE,
        ),
    }
}

/// `MidRunStall` to `midRunStall`, the app's Swift case name.
fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_ascii_lowercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

/// Millivolts as volts with one decimal, rounded half to even like Foundation: `12150` is "12.2 V".
fn volts(mv: u16) -> String {
    let mut tenths = mv / 100;
    let rest = mv % 100;
    if rest > 50 || (rest == 50 && !tenths.is_multiple_of(2)) {
        tenths += 1;
    }
    format!("{}.{} V", tenths / 10, tenths % 10)
}

/// Millilitres as litres with one decimal, rounded half to even like Foundation: `38_250` is
/// "38.2 L".
fn litres(ml: u32) -> String {
    let mut tenths = ml / 100;
    let rest = ml % 100;
    if rest > 50 || (rest == 50 && !tenths.is_multiple_of(2)) {
        tenths += 1;
    }
    format!("{}.{} L", grouped(u64::from(tenths / 10)), tenths % 10)
}

/// Whole degrees Celsius with a no-break space, as Foundation writes it: "72\u{a0}°C".
fn celsius(c: i16) -> String {
    format!("{c}\u{a0}°C")
}

/// A whole number with a comma every three digits: 1500 is "1,500".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_is_offered_from_the_fuel_level_at_which_the_car_takes_one() {
        let car = rstart_core::IgnitionConfig::default_config();
        assert_eq!(START_MIN_FUEL_PCT_X2, car.low_fuel_threshold_x2);
    }

    #[test]
    fn the_battery_levels_are_those_of_the_car() {
        let car = rstart_core::PowerGpsConfig::default_config();
        assert_eq!(LAST_NOTICE_BELOW_MV, car.vbat_hibernate_mv);
        assert_eq!(LOCKOUT_BELOW_MV, car.vbat_critical_lockout_mv);
        // The daily reminder is a different one.
        assert!(!is_last_notice(car.vbat_hibernate_mv));
        assert!(car.vbat_remind_mild_mv > car.vbat_hibernate_mv);
    }

    #[test]
    fn number_formats_match_foundation_in_english_canada() {
        assert_eq!(volts(12_100), "12.1 V");
        assert_eq!(volts(12_150), "12.2 V");
        assert_eq!(volts(12_250), "12.2 V");
        assert_eq!(volts(12_050), "12.0 V");
        assert_eq!(volts(9_950), "10.0 V");
        assert_eq!(volts(0), "0.0 V");
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_500), "1,500");
        assert_eq!(grouped(65_535), "65,535");
        assert_eq!(celsius(-8), "-8\u{a0}°C");
        assert_eq!(litres(31_440), "31.4 L");
        assert_eq!(litres(38_250), "38.2 L");
        assert_eq!(litres(38_350), "38.4 L");
        assert_eq!(litres(1_234_560), "1,234.6 L");
    }

    #[test]
    fn identifiers_fit_the_collapse_id_limit() {
        // APNs rejects an `apns-collapse-id` longer than 64 bytes.
        let longest = notification_id([0xff; 8], "fault.startAbandonedCarAwake");
        assert!(longest.len() <= 64, "{longest}");
    }
}
