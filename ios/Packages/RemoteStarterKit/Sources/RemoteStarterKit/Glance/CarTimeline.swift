import Foundation

/// When a drawing goes wrong by itself, with no news from the car: a run ends, a reading gets old, "3 hours ago" becomes 4.
public enum CarTimeline {
    public static func dates(for state: GlanceState, from now: Date) -> [Date] {
        var dates = [now]
        if let end = state.runEnd(at: now) { dates.append(end) }
        if let press = state.press, press.expiresAt > now { dates.append(press.expiresAt) }
        guard let seenAt = state.seenAt else { return dates.sorted() }
        if state.isCranking(at: now) { dates.append(seenAt.addingTimeInterval(GlanceState.crankingWindow + 1)) }
        // A second past each step, so the words have changed by then.
        var age: TimeInterval = state.isFresh(at: now) ? GlanceState.freshWindow : 0
        while age < 7 * day {
            let date = seenAt.addingTimeInterval(age + 1)
            if date > now { dates.append(date) }
            age += age < hour ? 5 * 60 : age < day ? hour : day
        }
        return dates.sorted()
    }

    /// Ask for the state again every hour, and just after a run ends. The entries above cover a reload that comes late.
    public static func reload(for state: GlanceState, from now: Date) -> Date {
        let next = now.addingTimeInterval(hour)
        guard let end = state.runEnd(at: now) else { return next }
        return min(next, end.addingTimeInterval(60))
    }

    private static let hour: TimeInterval = 60 * 60
    private static let day: TimeInterval = 24 * hour
}
