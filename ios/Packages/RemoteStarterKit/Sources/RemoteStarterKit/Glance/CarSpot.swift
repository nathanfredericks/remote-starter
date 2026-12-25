import Foundation

/// One thing a Lock Screen spot can hold: a button that sends a command, or a gauge.
public enum CarSpot: Sendable, Hashable, CaseIterable, Identifiable {
    case lock, unlock, start, panic, trunk
    case fuel, range, battery, cabin

    public var id: Self { self }

    /// The spots a new wide widget starts with.
    public static let defaultPanel: [CarSpot] = [.lock, .start, .fuel]

    /// The command a tap sends. nil for a gauge, where a tap opens the app.
    /// Start turns into Stop while the engine is on; see `GlanceState.command(for:)`.
    public var command: VehicleCommand.Kind? {
        switch self {
        case .lock: .lock
        case .unlock: .unlock
        case .start: .start
        case .panic: .panicPress
        case .trunk: .trunkRelease
        case .fuel, .range, .battery, .cabin: nil
        }
    }

    public var isButton: Bool { command != nil }

    var symbolName: String {
        switch self {
        case .lock, .unlock, .start, .panic, .trunk: command?.glanceSymbolName ?? ""
        case .fuel: "fuelpump.fill"
        case .range: "gauge.with.dots.needle.33percent"
        case .battery: "minus.plus.batteryblock.fill"
        case .cabin: "thermometer.medium"
        }
    }
}

/// What the wide Lock Screen widget looks like.
public enum CarPanelLayout: Sendable, Hashable {
    /// Three round spots side by side.
    case threeSpots
    /// The car's status in words, with one round spot beside it.
    case statusAndSpot
}

/// What the line above the clock shows.
public enum CarLine: Sendable, Hashable, CaseIterable {
    case lockState, fuel, range
}

extension VehicleCommand.Kind {
    /// The symbol in a Lock Screen or Control Center circle. Trunk shows only the back of the car there, because the open
    /// lid is too small to see on the whole car.
    public var glanceSymbolName: String { self == .trunkRelease ? "car.side.rear.open.crop" : symbolName }
}
