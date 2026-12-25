import Foundation
import Testing
@testable import RemoteStarterKit

/// When the widgets are drawn again without news from the car.
struct CarTimelineTests {
    private let now = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let hour: TimeInterval = 60 * 60

    private func state(_ vehicleState: VehicleState = .parked, heard age: TimeInterval = 0, isOnline: Bool = true) -> GlanceState {
        GlanceState(lockState: .locked, vehicleState: vehicleState, seenAt: now.addingTimeInterval(-age), isOnline: isOnline)
    }

    private func dates(_ state: GlanceState) -> [Date] { CarTimeline.dates(for: state, from: now) }

    @Test func aRunIsDrawnAgainWhenItEnds() {
        let end = now.addingTimeInterval(10 * 60)
        let running = state(.remoteRunning(endsAt: end))
        #expect(Array(dates(running).prefix(2)) == [now, end])
        #expect(CarTimeline.reload(for: running, from: now) == end.addingTimeInterval(60))
    }

    @Test func aRunThatIsOverAddsNothing() {
        let over = state(.remoteRunning(endsAt: now.addingTimeInterval(-60)))
        #expect(dates(over) == dates(state()))
        #expect(CarTimeline.reload(for: over, from: now) == now.addingTimeInterval(hour))
    }

    @Test func startingIsDrawnAgainOnceItIsTooOldToBelieve() {
        let cranking = state(.cranking, heard: 30)
        let next = dates(cranking)[1]
        #expect(cranking.headline(at: now).title == "Starting")
        #expect(cranking.headline(at: next).title == "Locked")
        #expect(next.timeIntervalSince(now) < GlanceState.crankingWindow)
    }

    @Test func aPressIsDrawnAgainWhenItExpires() {
        var pressed = state()
        let press = GlancePress(kind: .panicPress, status: .done, at: now)
        pressed.press = press
        #expect(Array(dates(pressed).prefix(2)) == [now, press.expiresAt])
        pressed.press = GlancePress(kind: .panicPress, status: .done, at: now.addingTimeInterval(-60))
        #expect(dates(pressed) == dates(state()), "it is over already")
    }

    @Test func aFreshReadingIsDrawnAgainWhenItGetsOld() {
        let fresh = state(heard: hour)
        let next = dates(fresh)[1]
        #expect(fresh.isFresh(at: now))
        #expect(!fresh.isFresh(at: next))
        #expect(next.timeIntervalSince(now) == hour + 1, "two hours after the car reported")
    }

    @Test func anOldReadingIsDrawnAgainAsItsAgeChanges() {
        let old = state(heard: 3 * hour + 60, isOnline: false)
        let next = dates(old)[1]
        #expect(old.ageText(at: now) == "Updated 3 hours ago")
        #expect(old.ageText(at: next) == "Updated 4 hours ago")
        #expect(CarTimeline.reload(for: old, from: now) == now.addingTimeInterval(hour))
    }

    @Test func beforeTheFirstStatusThereIsOneDrawing() {
        #expect(dates(.unknown) == [now])
        #expect(CarTimeline.reload(for: .unknown, from: now) == now.addingTimeInterval(hour))
    }
}
