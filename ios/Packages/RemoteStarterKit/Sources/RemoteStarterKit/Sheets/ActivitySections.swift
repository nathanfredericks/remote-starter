import Foundation

public struct ActivitySection: Sendable, Hashable, Identifiable {
    /// The start of the day.
    public var id: Date
    public var title: String
    public var entries: [ActivityEntry]
}

public enum ActivitySections {
    /// Groups entries by day, newest day first and newest entry first within a day.
    /// The title is "Today", "Yesterday" or the weekday and date.
    public static func make(_ entries: [ActivityEntry], now: Date, calendar: Calendar = .current) -> [ActivitySection] {
        let grouped = Dictionary(grouping: entries) { calendar.startOfDay(for: $0.date) }
        return grouped.keys.sorted(by: >).map { day in
            ActivitySection(
                id: day,
                title: title(for: day, now: now, calendar: calendar),
                entries: (grouped[day] ?? []).sorted { $0.date > $1.date }
            )
        }
    }

    static func title(for day: Date, now: Date, calendar: Calendar) -> String {
        if calendar.isDate(day, inSameDayAs: now) { return ActivityCopy.today }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(day, inSameDayAs: yesterday) {
            return ActivityCopy.yesterday
        }
        var style = Date.FormatStyle(calendar: calendar).weekday(.wide).month(.wide).day()
        style.timeZone = calendar.timeZone
        return day.formatted(style)
    }
}

extension ActivityKind {
    /// Rows the user may want to act on. The Activity sheet shows their symbol in orange.
    public var isWarning: Bool {
        switch self {
        case .fault, .lowBattery, .unconfirmed: true
        default: false
        }
    }
}
