import Foundation

/// Mirrors `rstart_proto::LockState`.
public enum LockState: String, Sendable, Hashable, Codable, CaseIterable {
    case unknown = "Unknown"
    case locked = "Locked"
    case unlocked = "Unlocked"
}

/// Mirrors `rstart_proto::VehicleState`. `remaining_s` is decoded into an absolute `endsAt` date.
public enum VehicleState: Sendable, Hashable, Codable {
    case parked
    /// The key is at START. The firmware makes one crank attempt per start.
    case cranking
    case remoteRunning(endsAt: Date)
    case drivingHidden
    case faultCooldown(endsAt: Date)
    case lowBatteryLockout
    case hibernating

    /// True while the engine is being cranked or is running remotely.
    public var isEngineActive: Bool {
        switch self {
        case .cranking, .remoteRunning: true
        default: false
        }
    }

    public var isParked: Bool {
        if case .parked = self { true } else { false }
    }

    public var isDriving: Bool {
        if case .drivingHidden = self { true } else { false }
    }

    public var isHibernating: Bool {
        if case .hibernating = self { true } else { false }
    }
}
