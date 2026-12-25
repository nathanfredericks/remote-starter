import Foundation

/// Mirrors the relay's `MaintenanceRecord`: the odometer at the last oil change and the service interval.
public struct Maintenance: Sendable, Hashable, Codable {
    public static let defaultIntervalKm = 8_000

    /// nil until an oil change has been logged.
    public var lastOilChangeKm: Int?
    public var oilIntervalKm: Int

    public init(lastOilChangeKm: Int? = nil, oilIntervalKm: Int = Maintenance.defaultIntervalKm) {
        self.lastOilChangeKm = lastOilChangeKm
        self.oilIntervalKm = oilIntervalKm
    }
}

public enum OilStatus: Sendable, Hashable {
    /// No oil change has been logged yet.
    case neverLogged
    /// An oil change is logged, but the car has not reported its odometer.
    case odometerUnknown
    case ok
    /// Within a tenth of the interval of the next change.
    case dueSoon
    /// At or past the next change.
    case overdue
}

/// Everything the Service sheet shows, worked out from the record and the odometer.
public struct MaintenancePresentation: Sendable, Hashable {
    public var status: OilStatus
    public var odometerKm: Int?
    public var lastOilChangeKm: Int?
    public var intervalKm: Int
    /// Kilometres driven since the last change.
    public var kmSinceChange: Int?
    /// Kilometres left until the next change. Zero or negative once it is due.
    public var kmUntilNext: Int?

    /// How much of the interval is used, from 0 to 1, for the gauge.
    public var fraction: Double {
        guard let since = kmSinceChange, intervalKm > 0 else { return 0 }
        return min(1, max(0, Double(since) / Double(intervalKm)))
    }

    public var isWarning: Bool { status == .dueSoon || status == .overdue }

    /// How close to the next change counts as due soon.
    public static func dueSoonThreshold(intervalKm: Int) -> Int { max(1, intervalKm / 10) }

    public static func make(_ maintenance: Maintenance, odometerKm: Int?) -> MaintenancePresentation {
        let interval = max(1, maintenance.oilIntervalKm)
        guard let last = maintenance.lastOilChangeKm else {
            return MaintenancePresentation(status: .neverLogged, odometerKm: odometerKm, lastOilChangeKm: nil, intervalKm: interval)
        }
        guard let odometer = odometerKm else {
            return MaintenancePresentation(status: .odometerUnknown, odometerKm: nil, lastOilChangeKm: last, intervalKm: interval)
        }
        let since = max(0, odometer - last)
        let until = interval - since
        let status: OilStatus = until <= 0 ? .overdue : (until <= dueSoonThreshold(intervalKm: interval) ? .dueSoon : .ok)
        return MaintenancePresentation(
            status: status, odometerKm: odometer, lastOilChangeKm: last, intervalKm: interval, kmSinceChange: since, kmUntilNext: until
        )
    }
}

/// The Log oil change form. The odometer starts at the car's reading and the interval is optional.
public struct OilChangeDraft: Sendable, Hashable {
    public var odometerKm: Int?
    /// nil keeps the interval the relay already has.
    public var intervalKm: Int?

    public init(odometerKm: Int?, intervalKm: Int? = nil) {
        self.odometerKm = odometerKm
        self.intervalKm = intervalKm
    }

    public static let maximumKm = 2_000_000

    public var isValid: Bool {
        guard let odometerKm, (0...Self.maximumKm).contains(odometerKm) else { return false }
        if let intervalKm { return (1...100_000).contains(intervalKm) }
        return true
    }
}
