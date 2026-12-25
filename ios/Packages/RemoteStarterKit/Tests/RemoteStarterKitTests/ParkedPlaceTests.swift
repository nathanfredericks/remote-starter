import Foundation
import Testing
@testable import RemoteStarterKit

/// The parked place Home may show, whatever the car reports.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ParkedPlaceTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let home = Coordinate(latitude: 44.6488, longitude: -63.5752)
    private let shop = Coordinate(latitude: 44.6700, longitude: -63.6000)

    private func snapshot(_ location: LocationReport, state: VehicleState = .parked) -> Snapshot {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.location = location
        snapshot.vehicleState = state
        return snapshot
    }

    private func fix(_ coordinate: Coordinate, at date: Date) -> Fix {
        Fix(coordinate: coordinate, accuracyMeters: 8, observedAt: date)
    }

    private func report(_ snapshot: Snapshot, to h: Harness) async {
        await h.service.inject(snapshot: snapshot)
        await h.store.refresh()
    }

    @Test func aFixFromBeforeADriveIsOnlyTheLastKnownPlace() async {
        let now = WallClock(t0)
        let before = fix(home, at: t0.addingTimeInterval(-3600))
        let h = Harness(initial: snapshot(.parkedFix(before)), now: { now.date })
        await h.boot()
        #expect(h.store.snapshot?.location == .parkedFix(before))
        now.advance(by: 60)
        await report(snapshot(.movingHidden, state: .drivingHidden), to: h)
        now.advance(by: 600)
        // The car is parked again and has no new fix yet.
        await report(snapshot(.parkedFix(before)), to: h)
        #expect(h.store.snapshot?.location == .staleGarageFix(before))
        now.advance(by: 60)
        let after = fix(shop, at: now.date)
        await report(snapshot(.parkedFix(after)), to: h)
        #expect(h.store.snapshot?.location == .parkedFix(after))
    }

    /// The relay sends a fix's age in whole minutes, so its time seems to move.
    @Test func theTimeOfAFixDoesNotJump() async {
        let parked = fix(home, at: t0.addingTimeInterval(-120))
        let h = Harness(initial: snapshot(.parkedFix(parked)), now: { t0 })
        await h.boot()
        await report(snapshot(.parkedFix(fix(home, at: t0.addingTimeInterval(-70)))), to: h)
        #expect(h.store.snapshot?.location == .parkedFix(parked))
        let later = fix(home, at: t0.addingTimeInterval(-10))
        await report(snapshot(.parkedFix(later)), to: h)
        #expect(h.store.snapshot?.location == .parkedFix(later))
    }
}
