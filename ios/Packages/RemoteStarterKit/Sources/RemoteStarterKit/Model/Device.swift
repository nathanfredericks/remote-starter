import Foundation

/// Mirrors `DeviceShadowDto`, with `last_seen_ms_ago` decoded into a date.
public struct DeviceStatus: Sendable, Hashable {
    public var online: Bool
    public var lastSeen: Date?
    public var latestSnapshot: Snapshot?
    /// The firmware does not report its version yet. nil renders as "Unknown".
    public var firmwareVersion: FirmwareVersion?

    public init(online: Bool, lastSeen: Date? = nil, latestSnapshot: Snapshot? = nil, firmwareVersion: FirmwareVersion? = nil) {
        self.online = online
        self.lastSeen = lastSeen
        self.latestSnapshot = latestSnapshot
        self.firmwareVersion = firmwareVersion
    }
}

/// What the app knows about its link to the relay and the car.
public enum ConnectionState: Sendable, Hashable {
    case loading
    case connected
    case offline(lastSeen: Date?)
    case unreachable
    case unauthorized
    /// The relay answered 404 for this device ID.
    case deviceNotFound
    /// The relay address, token or device ID is missing or malformed, so nothing is asked of the relay.
    case invalidConfiguration

    /// True when the app cannot talk to the relay at all.
    public var isRelayBlocked: Bool {
        switch self {
        case .unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration: true
        default: false
        }
    }
}

/// Changes pushed by the relay WebSocket (and by the mock).
public enum VehicleEvent: Sendable, Hashable {
    case telemetry(Snapshot)
    /// `raisedAt` is when the car raised the alert, which can be well before now when the car replays alerts it held
    /// during an outage. nil means now.
    case alert(AlertEvent, Snapshot, raisedAt: Date?)
    /// An alert the car replayed without saying how old it is. The store only logs it, at the time it arrives.
    case replayedAlert(AlertEvent)
    case connection(ConnectionState)
    /// The relay's live connection is down. What the car says before it is back never reaches the app.
    case liveConnectionLost
    /// The command on its way now waits for the car to answer.
    case waitingForCar
    case firmware(FirmwareProgress)
    /// A full status the service fetched itself, for example after reconnecting.
    case status(DeviceStatus)
    /// The relay stored a trip, a fill-up or new fuel prices. The store reloads fuel data if it has loaded it.
    case fuelDataChanged
}
