import Foundation
import Testing
@testable import RemoteStarterKit

/// The slide track must never show ready for something the store will then refuse.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct TrackAgreementTests {
    @Test func readyStartTrackIsAcceptedByTheStore() async {
        let h = Harness()
        await h.boot()
        let track = h.store.home.track
        guard track.state == .ready else { Issue.record("Expected a ready track for the mock's initial state, got \(track.state)"); return }
        #expect(track.mode == .start)
        await h.store.perform(.startEngine).value
        #expect(await h.service.commandLog().contains(.start()))
    }

    @Test func readyStopTrackIsAcceptedByTheStore() async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: .running))
        await h.boot()
        let track = h.store.home.track
        #expect(track.mode == .stop)
        guard track.state == .ready else { Issue.record("Expected a ready stop track, got \(track.state)"); return }
        #expect(h.store.availability(for: .stop).isAvailable)
        await h.store.perform(.stopEngine).value
        #expect(await h.service.commandLog().contains(.stop))
    }

    @Test func offlineNeverShowsAReadyStopTrack() async {
        // The store lets Start through while the car is offline, but not Stop. The track must say the same.
        var running = PreviewFixtures.baseSnapshot()
        running.vehicleState = .remoteRunning(endsAt: Date().addingTimeInterval(1800))
        let h = Harness(initial: running)
        await h.boot()
        let input = HomePresentation.Input(
            status: h.store.status, connection: .offline(lastSeen: Date()), phase: .idle, lastResult: nil, lastFault: nil,
            address: nil, completed: nil, departure: nil, cabinWarm: false, walkingMinutes: nil, now: Date()
        )
        let track = HomePresentation.make(input).track
        let stopAvailable = VehicleAvailability.evaluate(.stop, snapshot: running, connection: input.connection, phase: .idle, lastFault: nil).isAvailable
        #expect((track.state == HomePresentation.Track.State.ready) == stopAvailable)
    }
}
