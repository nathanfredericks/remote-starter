//! What the relay does once its state is unlocked: effects, answers to the car, and events for the
//! app.

use rstart_proto::{
    AlertEvent, LogAck, LogStream, OtaChunkResp, Packet, TelemetrySnapshot, TripRecord,
};

use crate::alerts::AlertEntry;
use crate::clock::Now;
use crate::device_log::CursorRecord;
use crate::glance_push::Surface;
use crate::records::{RefuelEntry, TripEntry};
use crate::run_activity::LiveActivityPush;
use crate::runs::Run;
use crate::store::Saved;
use crate::PushNotification;

/// Live event emitted by the relay server to WebSocket subscribers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelayEvent {
    /// A new telemetry snapshot arrived from `device_id`.
    Telemetry {
        /// Vehicle controller identifier.
        device_id: [u8; 8],
        /// Latest telemetry snapshot.
        snapshot: TelemetrySnapshot,
    },
    /// A newly deduplicated alert event arrived from `device_id`.
    Alert {
        /// Vehicle controller identifier.
        device_id: [u8; 8],
        /// Alert event payload.
        alert: AlertEvent,
        /// Telemetry snapshot captured when the alert fired.
        snapshot: TelemetrySnapshot,
        /// When the car raised the alert (Unix seconds); `None` when the relay cannot place it.
        raised_unix: Option<u64>,
    },
    /// A trip was received, costed and stored.
    TripRecorded {
        /// Vehicle controller identifier.
        device_id: [u8; 8],
        /// The stored trip.
        trip: TripEntry,
    },
    /// A fill-up was detected and stored.
    RefuelDetected {
        /// Vehicle controller identifier.
        device_id: [u8; 8],
        /// The stored fill-up.
        refuel: RefuelEntry,
    },
    /// New NSERB prices were stored.
    PricesUpdated,
    /// Something the operator should look at (for example the price page changed shape).
    Operator {
        /// Human-readable description.
        message: String,
    },
}

/// Something to do once the state is unlocked. `RelayHandle::perform` does it.
#[allow(clippy::large_enum_variant)] // There are only a few per packet, and they are not kept.
#[derive(Debug)]
pub(crate) enum Effect {
    NotifyAlert(AlertEvent, TelemetrySnapshot),
    Push(PushNotification),
    /// Uses up the climate reminder of this local `day` if the sender takes it.
    ClimatePush {
        push: PushNotification,
        day: i64,
    },
    LiveActivity {
        tokens: Vec<String>,
        push: LiveActivityPush,
    },
    Reload(Surface),
    /// Lets the app learn where the car has parked.
    WakeApp,
    RefreshWeather,
    Event(RelayEvent),
    Answer(Answer),
}

/// An answer that lets the car delete its copy of something can only be made from the stored
/// record.
#[derive(Debug)]
pub(crate) struct Answer(Packet);

impl Answer {
    pub(crate) fn alert(stored: &Saved<AlertEntry>) -> Self {
        let alert_seq = stored.alert_seq;
        Self(Packet::AlertAck { alert_seq })
    }

    /// The trip can be stored under another number. The car waits for its own.
    pub(crate) fn trip(sent: &TripRecord, _stored: &Saved<TripEntry>) -> Self {
        let trip_id = sent.trip_id;
        Self(Packet::TripAck { trip_id })
    }

    pub(crate) fn run(stored: &Saved<Run>) -> Self {
        let session_id = stored.session.session_id;
        Self(Packet::IdleAck { session_id })
    }

    /// `gap`: the car deleted records that the relay does not have.
    pub(crate) fn log(cursor: Option<&Saved<CursorRecord>>, gap: bool) -> Self {
        Self(Packet::LogAck(LogAck {
            stream: LogStream::Records,
            acked_through_seq: cursor.map_or(0, |c| c.records_acked_through),
            gap_hint: gap,
        }))
    }

    /// The car sets its wall clock from this.
    pub(crate) fn time_sync(now: Now) -> Self {
        let unix_s = u32::try_from(now.unix.max(0)).unwrap_or(u32::MAX);
        Self(Packet::TimeSync { unix_s })
    }

    /// Telemetry is kept in memory only, so there is no stored record to show.
    pub(crate) fn batch(batch_seq: u32) -> Self {
        Self(Packet::BatchAck { batch_seq })
    }

    pub(crate) fn distance() -> Self {
        Self(Packet::DistanceSupported)
    }

    pub(crate) fn chunk(chunk: OtaChunkResp) -> Self {
        Self(Packet::OtaChunkResp(chunk))
    }

    pub(crate) fn packet(&self) -> &Packet {
        &self.0
    }
}
