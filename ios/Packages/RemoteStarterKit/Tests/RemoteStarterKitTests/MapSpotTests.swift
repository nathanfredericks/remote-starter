import Foundation
import Testing
@testable import RemoteStarterKit

struct MapSpotTests {
    private let fix = PreviewFixtures.parkedFix(now: Date(timeIntervalSince1970: 1_800_000_000))
    private let departure = Departure(address: nil, coordinate: PreviewFixtures.parkedCoordinate, at: Date(timeIntervalSince1970: 1_800_000_000))

    @Test func aFixIsShownWhereTheCarReportedIt() {
        #expect(MapSpot.make(.parkedFix(fix), nil) == MapSpot(coordinate: fix.coordinate, accuracyMeters: fix.accuracyMeters, observedAt: fix.observedAt, isGrey: false))
    }

    @Test func aStaleFixIsGrey() {
        #expect(MapSpot.make(.staleGarageFix(fix), nil) == MapSpot(coordinate: fix.coordinate, accuracyMeters: fix.accuracyMeters, observedAt: fix.observedAt, isGrey: true))
    }

    @Test func aMovingCarIsShownOnlyWhereItLeft() {
        #expect(MapSpot.make(.movingHidden, departure) == MapSpot(coordinate: departure.coordinate, isGrey: true))
        #expect(MapSpot.make(.movingHidden, nil) == nil)
    }

    @Test func onlyAFreshFixIsLabelledYourCar() {
        #expect(MapSpot.make(.parkedFix(fix), nil)?.title == "Your car")
        #expect(MapSpot.make(.staleGarageFix(fix), nil)?.title == "Last known location")
        #expect(MapSpot.make(.movingHidden, departure)?.title == "Last known location")
    }

    /// The store keeps the departure when the location goes from hidden to unknown.
    @Test func anUnknownLocationShowsNoCarEvenAfterItLeft() {
        #expect(MapSpot.make(.unknown, departure) == nil)
        #expect(MapSpot.make(.unknown, nil) == nil)
    }
}
