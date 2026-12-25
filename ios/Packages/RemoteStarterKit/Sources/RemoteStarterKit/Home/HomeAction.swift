import Foundation

/// What the Home UI sends back through `VehicleStore.perform(_ action: HomeAction)`.
public enum HomeAction: Sendable, Hashable {
    /// A fob button. The Panic button sends one panic press every time.
    case press(FobControl)
    /// The track's slide to start. Runs even while the car is offline, so the user gets an honest answer.
    case startEngine
    case stopEngine
    /// A tap on a dimmed control: the store puts the reason on the status card for a moment.
    /// A fob control, or nil for the start and stop track.
    case explainDisabled(FobControl?)
    /// Adds minutes to the remote run.
    case extendRun(minutes: Int)
    /// Tries the last failed command again, or refreshes when nothing failed.
    case retry
    /// Asks the relay for the latest status.
    case refresh
    case dismissResult
    /// Handled by the view, which opens Maps. The store ignores it.
    case openDirections
    /// Handled by the view, which presents Settings. The store ignores it.
    case openSettings

    /// True for the actions only the view can carry out.
    public var isHandledByView: Bool {
        switch self {
        case .openDirections, .openSettings: true
        default: false
        }
    }
}

/// The four fob buttons, in their fixed order.
public enum FobControl: Sendable, Hashable, CaseIterable {
    case lock, unlock, horn, trunk

    /// What pressing it sends. The Panic button always sends one panic press.
    public var command: VehicleCommand {
        switch self {
        case .lock: .lock
        case .unlock: .unlock
        case .horn: .panicPress
        case .trunk: .trunkRelease
        }
    }
}
