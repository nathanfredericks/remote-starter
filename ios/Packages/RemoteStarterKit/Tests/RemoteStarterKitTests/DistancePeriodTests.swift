import Foundation
import RemoteStarterKit
import Testing

struct DistancePeriodTests {
    private let zone = TimeZone(identifier: "America/Halifax")!

    private func date(_ value: String) -> Date {
        ISO8601DateFormatter().date(from: value)!
    }

    private func trip(_ id: UInt32, _ timestamp: String, _ metres: Int, _ quality: DistanceQuality = .odometer) -> DistanceSample {
        DistanceSample(id: id, start: date(timestamp), metres: metres, quality: quality)
    }

    @Test func localDaysAndQuality() {
        let now = date("2024-03-11T03:00:00Z")
        let history = [
            trip(1, "2024-03-11T03:00:00Z", 999, .unavailable),
            trip(2, "2024-03-10T04:00:00Z", 500, .estimated),
            trip(3, "2024-03-11T02:59:59Z", 751, .incomplete),
            trip(4, "2024-03-11T03:00:01Z", 4000)
        ]
        let period = DistancePeriod(history, date: now, yearly: false, now: now, timeZone: zone)
        #expect(period.buckets.count == 31)
        #expect(period.buckets.filter(\.selectable).count == 2)
        #expect(period.buckets[8].display() == "Unavailable")
        #expect(period.buckets[9].samples.count == 2)
        #expect(period.buckets[10].display() == "Unavailable")
        #expect(period.buckets[11].isFuture)
        #expect(period.total.km == 1.251)
        #expect(period.total.measured == [0.5, 0.751])
        #expect(period.total.longestKm == 0.5)
        #expect(period.total.daysDriven == 2)
        #expect(period.total.qualityText == "Some distance is missing")
        #expect(period.previous == nil)
        #expect(period.next == nil)
    }

    @Test func leapMonthAndYear() {
        let now = date("2024-03-01T04:00:00Z")
        let history = [
            trip(1, "2024-02-29T04:00:00Z", 100, .legacy),
            trip(2, "2024-03-01T04:00:00Z", 200, .estimated)
        ]
        let month = DistancePeriod(history, date: history[0].start, yearly: false, now: now, timeZone: zone)
        #expect(month.next == now)
        #expect(month.buckets.count == 29)
        #expect(month.total.countText == "1 trip")
        #expect(month.total.qualityText == "Includes older trips without accuracy data")
        let year = DistancePeriod(history, date: now, yearly: true, now: now, timeZone: zone)
        #expect(year.buckets.count == 12)
        #expect(year.buckets.filter(\.selectable).count == 2)
        #expect(year.total.countText == "2 trips")
        #expect(year.total.qualityText == "Includes 1 estimated trip")
        #expect(year.total.km == 0.3)
    }

    @Test func comparisonThroughSameLocalTime() {
        let now = date("2024-03-15T15:00:00Z")
        var history = [
            trip(1, "2024-02-01T04:00:00Z", 500),
            trip(2, "2024-02-15T16:00:01Z", 500),
            trip(3, "2024-03-15T15:00:00Z", 500)
        ]
        func period() -> DistancePeriod {
            DistancePeriod(history, date: now, yearly: false, now: now, timeZone: zone)
        }
        #expect(period().comparison?.hasPrefix("About the same") == true)
        history.append(trip(4, "2024-02-15T16:00:00Z", 0, .unavailable))
        #expect(period().comparison == nil)
        history.removeAll()
        #expect(period().buckets.allSatisfy { !$0.selectable })
        #expect(period().total.display() == "Unavailable")
    }

    /// A month or year that isn't over is compared with the same days of the one before, and the text says which.
    @Test func comparisonSaysWithWhat() {
        let history = [
            trip(1, "2022-12-10T15:00:00Z", 1000),
            trip(2, "2023-01-10T15:00:00Z", 1000),
            trip(3, "2024-01-10T15:00:00Z", 1000, .estimated),
            trip(4, "2024-02-10T15:00:00Z", 1500, .estimated)
        ]
        let february = "2024-02-15T15:00:00Z"
        let march = "2024-03-15T15:00:00Z"
        func period(_ shown: String, yearly: Bool = false, now: String) -> DistancePeriod {
            DistancePeriod(history, date: date(shown), yearly: yearly, now: date(now), timeZone: zone)
        }
        func month(_ timestamp: String) -> String {
            var format = Date.FormatStyle.dateTime.month(.wide)
            format.timeZone = zone
            return date(timestamp).formatted(format)
        }
        let january = month("2024-01-10T15:00:00Z")
        let more = 0.5.formatted(.percent)
        #expect(period(february, now: february).comparison == "\(more) more than at this point in \(january)")
        #expect(period(february, now: march).comparison == "\(more) more than \(january)")
        #expect(period(march, now: march).comparison == "\(1.0.formatted(.percent)) less than at this point in \(month(february))")
        let year = period(february, yearly: true, now: february)
        #expect(year.comparison == "\(1.5.formatted(.percent)) more than at this point in 2023")
        #expect(year.total.qualityText == "Includes 2 estimated trips")
    }

    @Test func calendarYearIncludesOldTripsOnceAndChangesWithPhoneZone() {
        let now = date("2026-12-18T12:00:00Z")
        let first = trip(1, "2026-01-01T01:00:00Z", 4200)
        let history = [first, first, trip(2, "2026-03-01T17:30:00Z", 200),
                       trip(3, "2026-12-01T17:30:00Z", 325, .estimated)]
        let local = DistancePeriod(history, date: now, yearly: true, now: now, timeZone: zone)
        let utc = DistancePeriod(history, date: now, yearly: true, now: now, timeZone: .gmt)
        #expect(local.total.km == 0.525)
        #expect(utc.total.km == 4.725)
        #expect(utc.total.samples.count == 3)
        #expect(utc.buckets.flatMap(\.samples).map(\.metres).reduce(0, +) == 4725)
        #expect(local.buckets[1].km == 0)
        #expect(local.buckets[1].selectable)
    }

    /// A day has one decimal, as a trip has. A month and a year have none, on their own and as a bar of the year.
    @Test func onlyADayHasADecimal() throws {
        let now = date("2026-12-18T12:00:00Z")
        func period(_ metres: Int, yearly: Bool) -> DistancePeriod {
            DistancePeriod([trip(1, "2026-12-18T11:00:00Z", metres)], date: now, yearly: yearly, now: now, timeZone: zone)
        }
        let month = period(1_919_900, yearly: false)
        let day = try #require(month.buckets.first { !$0.samples.isEmpty })
        #expect(day.display() == "\(1919.9.formatted()) km")
        #expect(month.total.display() == "\(1920.formatted()) km")
        // VoiceOver reads this number with its own unit.
        #expect(month.total.kmText == 1920.formatted())
        let year = period(12_400, yearly: true)
        #expect(year.total.display() == "12 km")
        #expect(year.buckets.last?.display() == "12 km")
        #expect(period(0, yearly: false).buckets.last(where: \.selectable)?.display() == "0 km")
    }
}
