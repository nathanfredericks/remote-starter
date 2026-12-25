import Foundation

/// A word the relay picks from a fixed list. One that this app doesn't know yet reads as `unknown`, because otherwise
/// a single new word would keep a whole answer, or the whole saved cache, from loading.
public protocol RelayWord: RawRepresentable, Codable where RawValue == String {
    static var unknown: Self { get }
}

extension RelayWord {
    public init(from decoder: any Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// How sure the relay is of what is in the tank.
public enum InventoryConfidence: String, Sendable, Hashable, CaseIterable, RelayWord {
    /// Only the first gauge reading so far.
    case initial
    case estimated, uncertain, unknown
}

/// How a remote start ended, or that it is still running.
public enum IdleOutcome: String, Sendable, Hashable, CaseIterable, RelayWord {
    case running, takeover, expired, aborted, stopped, stalled, fault, unknown
}

/// What changed the tank's balance.
public enum FuelEntryKind: String, Sendable, Hashable, CaseIterable, RelayWord {
    case trip, idle, refuel, opening, adjustment, unknown
}

public struct FuelInventory: Codable, Sendable, Hashable {
    public var litres: Double?
    public var valueCAD: Decimal?
    public var averageCentsPerLitre: Double?
    public var currentCentsPerLitre: Double?
    public var confidence: InventoryConfidence
    public var active: IdleSession?
    /// The size the relay is set up for.
    public var tankLitres: Double?
}

extension FuelInventory {
    /// How full the relay's litres make the tank, 0 through 1. nil when it doesn't know them or the tank's size.
    public var fraction: Double? {
        guard let litres, let tankLitres else { return nil }
        return min(1, max(0, litres / tankLitres))
    }

    /// Judged by the car's own reading, like the fuel on Home, so the two screens agree.
    /// The relay's litres decide only when there is no reading.
    public func isLow(gauge: FuelReading?) -> Bool {
        let percent = gauge?.percent ?? fraction.map { $0 * 100 }
        return percent.map(HomePresentation.isFuelLow) ?? false
    }
}

public struct IdleSession: Codable, Sendable, Hashable, Identifiable {
    public var id: UInt64
    public var start: Date
    public var duration: TimeInterval
    public var fuelUsedL: Double?
    public var coveragePct: Int
    public var outcome: IdleOutcome
    public var costCAD: Decimal?
    public var averageCentsPerLitre: Double?
    public var timestampEstimated: Bool?
    public var hasKnownStart: Bool { start.timeIntervalSince1970 != 0 }
    public var end: Date { start.addingTimeInterval(duration) }
    public var isRunning: Bool { outcome == .running }

    /// A running car normally sends a reading once a minute, so after 90 seconds without one the clock can't be trusted.
    public func isStale(at now: Date) -> Bool {
        isRunning && now.timeIntervalSince(end) > 90
    }

    /// The seconds to show. Between two readings only the clock runs on, never the fuel.
    public func elapsed(at now: Date) -> Int {
        Int(isRunning && !isStale(at: now) ? max(duration, now.timeIntervalSince(start)) : duration)
    }
}

public struct FuelHistoryEntry: Codable, Sendable, Hashable, Identifiable {
    public var kind: FuelEntryKind
    public var relayID: UInt64
    public var id: String { "\(kind.rawValue)-\(relayID)" }
    public var date: Date
    public var deltaLitres: Double?
    public var deltaCAD: Decimal?
    public var balanceLitres: Double?
    public var balanceCAD: Decimal?
    public var averageCentsPerLitre: Double?
}
