import Foundation

public struct DistanceBucket: Identifiable, Sendable {
    public let start: Date
    /// One day, and not a month or a year.
    let isDay: Bool
    public let samples: [DistanceSample]
    public let beforeTracking: Bool
    public let isFuture: Bool
    public let daysDriven: Int
    public var longestKm: Double? {
        samples.filter { $0.quality != .incomplete && $0.quality != .unavailable }
            .map(\.metres).max().map { Double($0) / 1000 }
    }
    public var id: Date { start }
    public var selectable: Bool { !isFuture && !beforeTracking }
    public var incomplete: Bool { samples.contains { $0.quality == .incomplete || $0.quality == .unavailable } }
    public var measured: [Double] { samples.filter { $0.quality != .unavailable }.map { Double($0.metres) / 1000 } }
    public var km: Double { Double(samples.reduce(0) { $0 + ($1.quality == .unavailable ? 0 : $1.metres) }) / 1000 }
    public var countText: String { samples.count == 1 ? tr("1 trip") : tr("\(samples.count) trips") }
    public var qualityText: String? {
        if incomplete { return tr("Some distance is missing") }
        let estimates = samples.filter { $0.quality == .estimated }.count
        if estimates > 0 { return estimates == 1 ? tr("Includes 1 estimated trip") : tr("Includes \(estimates) estimated trips") }
        if samples.contains(where: { $0.quality == .legacy }) { return tr("Includes older trips without accuracy data") }
        return nil
    }
    /// The kilometres without a unit, as shown and as spoken.
    public var kmText: String { Formatting.distanceNumber(km, isTotal: !isDay) }
    public func display() -> String {
        if !selectable || (!samples.isEmpty && measured.isEmpty) { return tr("Unavailable") }
        return Formatting.distanceKm(km, isTotal: !isDay)
    }
}

/// Local calendar periods include their start and exclude their end.
public struct DistancePeriod: Sendable {
    public static var calendar: Calendar { Calendar(identifier: .gregorian) }
    public let yearly: Bool
    public let interval: DateInterval
    public let total: DistanceBucket
    public let buckets: [DistanceBucket]
    public let previous: Date?
    public let next: Date?
    public let comparison: String?
    public let trackingStart: Date?

    public init(_ history: [DistanceSample], date: Date, yearly: Bool, now: Date, timeZone: TimeZone = .current) {
        self.yearly = yearly
        // The results below are force unwrapped because a Gregorian calendar has one for every date.
        var cal = Self.calendar
        cal.timeZone = timeZone
        let unit: Calendar.Component = yearly ? .year : .month
        var seen = Set<UInt32>()
        let observed = history.filter { $0.start <= now && seen.insert($0.id).inserted }
        let range = cal.dateInterval(of: unit, for: date)!
        let prior = cal.date(byAdding: unit, value: -1, to: range.start)!
        let earliest = observed.map(\.start).min().map { cal.startOfDay(for: $0) }
        interval = range
        previous = earliest.map({ $0 < range.start }) == true ? prior : nil
        next = range.end <= now ? range.end : nil
        trackingStart = earliest.flatMap { $0 > range.start && $0 < range.end ? $0 : nil }
        func bucket(_ start: Date, _ end: Date, _ samples: [DistanceSample], isDay: Bool = false) -> DistanceBucket {
            DistanceBucket(
                start: start, isDay: isDay, samples: samples,
                beforeTracking: earliest.map { end <= $0 } ?? true,
                isFuture: start > now,
                daysDriven: Set(samples.map { cal.startOfDay(for: $0.start) }).count
            )
        }
        let current = bucket(range.start, range.end, observed.filter { $0.start >= range.start && $0.start < range.end })
        total = current
        let child: Calendar.Component = yearly ? .month : .day
        let grouped = Dictionary(grouping: current.samples) { cal.dateInterval(of: child, for: $0.start)!.start }
        var parts: [DistanceBucket] = []
        var cursor = range.start
        while cursor < range.end {
            let end = cal.dateInterval(of: child, for: cursor)!.end
            parts.append(bucket(cursor, end, grouped[cursor] ?? [], isDay: !yearly))
            cursor = end
        }
        buckets = parts

        let through = range.end > now ? cal.date(byAdding: unit, value: -1, to: now)! : range.start
        let baseline = bucket(prior, range.start, observed.filter {
            $0.start >= prior && $0.start < range.start && $0.start <= through
        })
        if let earliest, prior >= earliest, current.selectable, baseline.km > 0,
           !current.incomplete, !baseline.incomplete {
            let change = current.km / baseline.km - 1
            let percent = abs(change).formatted(.percent.precision(.fractionLength(0)))
            var format: Date.FormatStyle = yearly ? .dateTime.year() : .dateTime.month(.wide)
            format.calendar = cal
            format.timeZone = timeZone
            let label = prior.formatted(format)
            let period = range.end <= now ? label : tr("at this point in \(label)")
            comparison = abs(change) < 0.005 ? tr("About the same as \(period)")
                : change > 0 ? tr("\(percent) more than \(period)") : tr("\(percent) less than \(period)")
        } else {
            comparison = nil
        }
    }
}
