import Foundation
import Testing
@testable import RemoteStarterKit

/// The mock's rules that the store, Home and scenario tests build on. The car's own rules are tested with the firmware.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct MockVehicleServiceTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let clock = ManualClock()

    /// A car that answers at once, so the clock only counts its own timers.
    private func make() -> (MockVehicleService, EventRecorder) {
        var timings = MockVehicleService.Timings()
        timings.challengeDelay = 0
        timings.carDelay = 0
        let service = MockVehicleService(
            initial: PreviewFixtures.baseSnapshot(now: t0), timings: timings, clock: clock,
            now: { [t0, clock] in t0.addingTimeInterval(clock.now.offset.timeInterval) }
        )
        return (service, EventRecorder.start(on: service))
    }

    private func runEnd(_ service: MockVehicleService) async -> Date? {
        if case .remoteRunning(let endsAt) = await service.currentSnapshot().vehicleState { endsAt } else { nil }
    }

    @Test func aStartCranksOnceAndRunsItsMinutes() async throws {
        let (service, recorder) = make()
        #expect(try await service.send(.start(runMinutes: 3)).snapshot.vehicleState == .cranking)
        #expect(await clock.run { await recorder.alerts.contains(.remoteStartExpired) })
        let states = await recorder.states
        #expect(states.filter { $0 == .cranking }.count == 1)
        #expect(states.last == .parked)
        // The minutes count from when the engine catches: 12 seconds of checks and 1.5 of cranking after the start.
        let ends = states.compactMap { state -> Date? in
            if case .remoteRunning(let endsAt) = state { endsAt } else { nil }
        }
        let end = try #require(ends.first)
        #expect(abs(end.timeIntervalSince(t0) - 193.5) < 0.001)
    }

    @Test func stopParksTheCarAndEndsItsTimers() async throws {
        let (service, _) = make()
        _ = try await service.send(.start())
        #expect(await clock.run { await runEnd(service) != nil })
        let stopped = try await service.send(.stop)
        #expect(stopped.outcome == .confirmed)
        #expect(stopped.snapshot.vehicleState == .parked)
        #expect(await eventually { clock.sleeperCount == 0 })
    }

    @Test func extendingAddsMinutesUpToThirtyInAll() async throws {
        let (service, _) = make()
        _ = try await service.send(.start(runMinutes: 25))
        #expect(await clock.run { await runEnd(service) != nil })
        let end = try #require(await runEnd(service))

        #expect(try await service.send(.extendRun(minutes: 3)).outcome == .confirmed)
        let extended = try #require(await runEnd(service))
        // The car counts its run in steps of 5 seconds.
        #expect(abs(extended.timeIntervalSince(end) - 3 * 60) < 5)
        // Asking for 5 more fits only 2.
        #expect(try await service.send(.extendRun(minutes: 5)).outcome == .confirmed)
        let full = try #require(await runEnd(service))
        #expect(abs(full.timeIntervalSince(end) - 5 * 60) < 5)
        #expect(try await service.send(.extendRun(minutes: 1)).outcome == .refused(.runLimitReached))
    }

    @Test func theEngineSaysOnceThatItIsWarm() async throws {
        let (service, recorder) = make()
        _ = try await service.send(.start())
        #expect(await clock.run { await recorder.alerts.contains(.remoteStartExpired) })
        #expect(await recorder.alerts.filter { $0 == .warmupReady(coolantC: 55) }.count == 1)
        #expect(await service.currentSnapshot().coolantC == nil)
    }

    @Test func theScriptedConnectionDecidesWhatIsAnswered() async throws {
        let (service, _) = make()
        await service.setConnection(.unreachable)
        await #expect(throws: RelayError.unreachable) { try await service.status() }
        await service.setConnection(.unauthorized)
        await #expect(throws: RelayError.unauthorized) { try await service.send(.lock) }
        await service.setConnection(.offline(lastSeen: t0))
        await #expect(throws: RelayError.timeoutUnknown) { try await service.send(.lock) }
        #expect(try await service.status().online == false)
    }
}
