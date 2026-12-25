import Foundation

/// The bucket size of the Fuel chart.
public enum FuelPeriod: String, Sendable, Hashable, CaseIterable, Identifiable {
    case day, week, month

    public var id: String { rawValue }

    public var component: Calendar.Component {
        switch self {
        case .day: .day
        case .week: .weekOfYear
        case .month: .month
        }
    }

    /// How many buckets the chart shows, ending with the current one.
    public var visibleCount: Int {
        switch self {
        case .day: 14
        case .week: 8
        case .month: 6
        }
    }

    public var title: String {
        switch self {
        case .day: tr("Day")
        case .week: tr("Week")
        case .month: tr("Month")
        }
    }

    /// What the whole chart covers, for example "Last 8 weeks".
    public var spanTitle: String {
        switch self {
        case .day: tr("Last \(visibleCount) days")
        case .week: tr("Last \(visibleCount) weeks")
        case .month: tr("Last \(visibleCount) months")
        }
    }
}

/// What the Fuel chart adds up.
public enum FuelSeries: String, Sendable, Hashable, CaseIterable, Identifiable {
    case totalUsed, drivingCost, idling, fillUps

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .totalUsed: tr("Total used")
        case .idling: tr("Idling")
        case .drivingCost: tr("Driving")
        case .fillUps: tr("Fill-ups")
        }
    }
}

public struct FuelBucket: Sendable, Hashable, Identifiable {
    /// The first instant of the day, week or month.
    public var start: Date
    public var end: Date
    public var totalCAD: Decimal
    public var litres: Double
    public var count: Int
    /// How many of the `count` items have a known cost.
    public var pricedCount: Int = 0

    public var id: Date { start }
    /// Where its bar has its centre.
    public var middle: Date { start.addingTimeInterval(end.timeIntervalSince(start) / 2) }
    /// The total, or nil when the bucket has items and none of them has a known cost, so it shows "No price" rather than zero.
    public var knownTotalCAD: Decimal? { count > 0 && pricedCount == 0 ? nil : totalCAD }
    public var totalDouble: Double { NSDecimalNumber(decimal: totalCAD).doubleValue }

    public func contains(_ date: Date) -> Bool { date >= start && date < end }
}

/// Adds trips and refuels into calendar buckets.
public enum FuelRollup {
    /// The days, weeks or months the chart shows, oldest first, ending with the one that holds `now`.
    static func intervals(_ period: FuelPeriod, now: Date, calendar: Calendar = .current) -> [DateInterval] {
        guard let current = calendar.dateInterval(of: period.component, for: now) else { return [] }
        var intervals: [DateInterval] = [current]
        var cursor = current.start
        for _ in 1..<period.visibleCount {
            guard let previous = calendar.date(byAdding: period.component, value: -1, to: cursor),
                  let interval = calendar.dateInterval(of: period.component, for: previous) else { break }
            intervals.insert(interval, at: 0)
            cursor = interval.start
        }
        return intervals
    }

    /// One bucket for each of the chart's `intervals`. Empty buckets are kept so the chart has no gaps.
    public static func buckets(
        trips: [Trip], refuels: [Refuel], idleSessions: [IdleSession] = [], series: FuelSeries, period: FuelPeriod, now: Date, calendar: Calendar = .current
    ) -> [FuelBucket] {
        let idle = idleSessions.map { ($0.start, $0.costCAD, $0.fuelUsedL) }
        let items: [(Date, Decimal?, Double?)] = switch series {
        case .idling: idle
        case .totalUsed: trips.map { ($0.start, $0.costCAD, Optional($0.fuelUsedL)) } + idle
        case .drivingCost: trips.map { ($0.start, $0.costCAD, $0.fuelUsedL) }
        case .fillUps: refuels.map { ($0.date, $0.displayedCostCAD, $0.displayedLitres) }
        }
        return intervals(period, now: now, calendar: calendar).map { interval in
            var total = Decimal(0)
            var litres = 0.0
            var count = 0
            var priced = 0
            for (date, cost, used) in items where date >= interval.start && date < interval.end {
                total += cost ?? 0
                litres += used ?? 0
                count += 1
                if cost != nil { priced += 1 }
            }
            return FuelBucket(start: interval.start, end: interval.end, totalCAD: total, litres: litres, count: count, pricedCount: priced)
        }
    }

    public static func total(_ buckets: [FuelBucket]) -> Decimal {
        buckets.reduce(Decimal(0)) { $0 + $1.totalCAD }
    }

    /// The sum of the known costs, or nil when the buckets hold items and none has a known cost.
    /// With no items at all the total is zero.
    public static func knownTotal(_ buckets: [FuelBucket]) -> Decimal? {
        let count = buckets.reduce(0) { $0 + $1.count }
        let priced = buckets.reduce(0) { $0 + $1.pricedCount }
        return count > 0 && priced == 0 ? nil : total(buckets)
    }

    /// Up to `count` buckets for the chart's axis labels, evenly spaced and ending with the newest.
    /// Left to the automatic marks, Charts labels dates that aren't under the middle of a bar.
    public static func labelled(_ buckets: [FuelBucket], count: Int = 3) -> [FuelBucket] {
        guard !buckets.isEmpty, count > 0 else { return [] }
        let step = max(1, Int((Double(buckets.count) / Double(count)).rounded(.up)))
        return stride(from: buckets.count - 1, through: 0, by: -step).prefix(count).map { buckets[$0] }.reversed()
    }

    /// The bucket that holds `date`, for chart selection.
    public static func bucket(containing date: Date, in buckets: [FuelBucket]) -> FuelBucket? {
        buckets.first { $0.contains(date) }
    }

}

/// Trips grouped by day, newest first.
public struct TripDay: Sendable, Hashable, Identifiable {
    public var day: Date
    public var trips: [Trip]
    public var id: Date { day }
}

public enum TripGrouping {
    public static func days(_ trips: [Trip], calendar: Calendar = .current) -> [TripDay] {
        Dictionary(grouping: trips) { calendar.startOfDay(for: $0.start) }
            .map { TripDay(day: $0.key, trips: $0.value.sorted { $0.start > $1.start }) }
            .sorted { $0.day > $1.day }
    }
}
