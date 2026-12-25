import Foundation

/// The in-flight state of the command the user just triggered.
public enum CommandPhase: Sendable, Hashable {
    case idle
    case authenticating(VehicleCommand.Kind)
    case sending(VehicleCommand.Kind)
    case waitingForCar(VehicleCommand.Kind)

    public var kind: VehicleCommand.Kind? {
        switch self {
        case .idle: nil
        case .authenticating(let kind), .sending(let kind), .waitingForCar(let kind): kind
        }
    }

    public var isBusy: Bool { self != .idle }

    /// The fob command that was accepted and is on its way, for the tap that answers a press.
    /// nil while Face ID still asks, because the person can cancel it there.
    public var acceptedFobPress: VehicleCommand.Kind? {
        switch self {
        case .idle, .authenticating: nil
        case .sending(let kind), .waitingForCar(let kind):
            switch kind {
            case .lock, .unlock, .panicPress, .trunkRelease: kind
            default: nil
            }
        }
    }
}

/// The last non-success result, for the inline banner, fault alert or timeout message.
public enum CommandFeedback: Sendable, Hashable {
    case refused(RefusalReason, VehicleCommand.Kind)
    case faultAborted(FaultCode)
    case timeoutUnknown
    case authenticationFailed
    case authenticationUnavailable
    case relay(RelayError)
}

/// How one command ended, for whoever sent it. `lastResult` is for Home: it is also nil when nothing was sent, and the next
/// command replaces it.
enum CommandEnd: Sendable, Hashable {
    case confirmed
    /// It wasn't available at that moment, for this reason.
    case notSent(Message)
    /// The person cancelled Face ID.
    case cancelled
    case failed(CommandFeedback)
}

/// What the car has shown since a command was sent, for when its answer never comes.
struct CommandEvidence: Sendable {
    private let kind: VehicleCommand.Kind
    /// The car was already like this. The relay may have held a status since then, so one that says it again proves nothing.
    private let wasSoBefore: Bool
    /// The latest news shows the car as the command leaves it.
    private(set) var isDone = false

    init(for kind: VehicleCommand.Kind, lastKnown: Snapshot?) {
        self.kind = kind
        wasSoBefore = lastKnown.map { kind.isDone(in: $0) } ?? false
    }

    /// `isLive` is false for a status the app asked the relay for.
    mutating func add(_ snapshot: Snapshot, isLive: Bool) {
        isDone = kind.isDone(in: snapshot) && (isDone || isLive || !wasSoBefore)
    }
}

extension VehicleCommand.Kind {
    /// Whether `snapshot` shows the car as this command leaves it. Always false for a command that a snapshot can't show.
    fileprivate func isDone(in snapshot: Snapshot) -> Bool {
        switch self {
        case .start: snapshot.vehicleState.isEngineActive
        case .stop: !snapshot.vehicleState.isEngineActive && !snapshot.vehicleState.isDriving
        case .lock: snapshot.lockState == .locked
        case .unlock: snapshot.lockState == .unlocked
        case .requestStatus, .panicPress, .trunkRelease, .extendRun, .otaBegin, .otaAbort, .enableBleOta: false
        }
    }
}

/// A one-shot signal for haptics. `id` changes on every event so `.sensoryFeedback(trigger:)` fires.
public struct FeedbackEvent: Sendable, Hashable, Identifiable {
    public enum Kind: Sendable, Hashable {
        case confirmed(VehicleCommand.Kind)
        case refused
        case fault
    }

    public var id = UUID()
    public var kind: Kind

    public init(kind: Kind) {
        self.kind = kind
    }
}

/// Why a control can't be used. Each place that shows it has its own words for it.
public enum BlockReason: Sendable, Hashable {
    /// The app can't talk to the relay, or is still connecting to it.
    case relay(ConnectionState)
    /// Another command is running.
    case busy
    case hibernating
    /// Nothing has been heard from the car yet.
    case statusUnknown
    case movingWithoutKey
    case needsRepair
    /// The pause after a failed start.
    case startPaused(endsAt: Date, lastFault: FaultCode?)
    case batteryTooLow
    case fuelTooLow
    case notParked
    case runLimit
    case otaUnsafe
}

public enum Availability: Sendable, Hashable {
    case available
    case hidden
    case disabled(BlockReason)

    public var isAvailable: Bool { self == .available }
    public var isHidden: Bool { self == .hidden }
    public var disabledReason: Message? {
        if case .disabled(let reason) = self { reason.message } else { nil }
    }
}

extension Duration {
    /// The duration in seconds, as a `TimeInterval`.
    var timeInterval: TimeInterval {
        let parts = components
        return TimeInterval(parts.seconds) + TimeInterval(parts.attoseconds) / 1e18
    }
}
