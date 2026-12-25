import Foundation
import Testing
@testable import RemoteStarterKit

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct LiveActivityTests {
    private func calls(_ h: Harness) async -> [RecordingLiveActivityController.Call] {
        await h.store.drainSideEffects()
        return await h.live.calls
    }

    // MARK: Stale date

    @Test func staleDateIsTheNextExpectedUpdate() {
        let now = Date(timeIntervalSinceReferenceDate: 1_000)
        let endsAt = now.addingTimeInterval(1_500)
        #expect(RunActivityState(phase: .starting).staleDate(now: now) == now.addingTimeInterval(RunActivityState.startingStaleInterval))
        #expect(RunActivityState(phase: .running, endsAt: endsAt).staleDate(now: now) == endsAt.addingTimeInterval(RunActivityState.runningStaleGrace))
        #expect(RunActivityState(phase: .ended(.stopped)).staleDate(now: now) == nil)
        #expect(RunActivityState(phase: .running).staleDate(now: now) == nil)
    }

    /// The content is out of date a minute after the run's end, but the tap on Stop is new.
    @Test(arguments: [RunStopStatus.stopping, .failed])
    func stopShowsHowItGoesAfterTheRunsEnd(_ status: RunStopStatus) {
        let now = Date(timeIntervalSinceReferenceDate: 1_000)
        let over = RunActivityState(phase: .running, endsAt: now.addingTimeInterval(-600), stopStatus: status)
        #expect(over.staleDate(now: now) == now.addingTimeInterval(RunActivityState.runningStaleGrace))
        let going = RunActivityState(phase: .running, endsAt: now.addingTimeInterval(600), stopStatus: status)
        #expect(going.staleDate(now: now) == going.endsAt?.addingTimeInterval(RunActivityState.runningStaleGrace))
    }

    @Test func onlyStartingAndRunningCanBeStopped() {
        #expect(RunActivityState(phase: .starting).isActive)
        #expect(RunActivityState(phase: .running, endsAt: .now).isActive)
        for reason in RunEndReason.allCases { #expect(!RunActivityState(phase: .ended(reason)).isActive) }
    }

    // MARK: Content state

    @Test func contentStateIsSmallAndRoundTrips() throws {
        let state = RunActivityState(phase: .running, endsAt: Date(timeIntervalSinceReferenceDate: 5_000))
        let data = try JSONEncoder().encode(state)
        #expect(data.count < 4_096)
        #expect(try JSONDecoder().decode(RunActivityState.self, from: data) == state)
        for reason in RunEndReason.allCases {
            let ended = RunActivityState(phase: .ended(reason))
            #expect(try JSONDecoder().decode(RunActivityState.self, from: JSONEncoder().encode(ended)) == ended)
        }
    }

    @Test func warmUpBarFillsFromTheFirstReading() {
        #expect(RunActivityState(phase: .running).warmUpFraction == nil)
        #expect(RunActivityState(phase: .running, coolantC: -5, startCoolantC: -5).warmUpFraction == 0)
        #expect(RunActivityState(phase: .running, coolantC: 25, startCoolantC: -5).warmUpFraction == 0.5)
        #expect(RunActivityState(phase: .running, coolantC: 60, startCoolantC: -5).warmUpFraction == 1)
        #expect(RunActivityState(phase: .running, coolantC: 55).isEngineWarm)
        #expect(!RunActivityState(phase: .running).isEngineWarm)
    }

    @Test func extendStopsAtTheLimit() {
        #expect(RunActivityState(phase: .running, totalDuration: 15 * 60).canExtend)
        #expect(!RunActivityState(phase: .running, totalDuration: 30 * 60).canExtend)
        #expect(RunActivityState(phase: .running, totalDuration: 25 * 60).extendMinutes == 5)
        #expect(RunActivityState(phase: .running, totalDuration: 28 * 60).extendMinutes == 2)
        #expect(!RunActivityState(phase: .running, totalDuration: 29.5 * 60).canExtend)
        #expect(!RunActivityState(phase: .running, totalDuration: 15 * 60, stopStatus: .stopping).canExtend)
        #expect(!RunActivityState(phase: .starting, totalDuration: 15 * 60).canExtend)
    }

    // MARK: Copy

    @Test func lockScreenCopy() {
        let starting = RunActivityState(phase: .starting).message
        #expect(starting.title == "Starting" && starting.detail == nil)
        let running = RunActivityState(phase: .running, endsAt: .now).message
        #expect(running.title == "Running" && running.detail == "left")
        let titles = RunEndReason.allCases.map { RunActivityState(phase: .ended($0)).message.title }
        #expect(titles == ["Engine turned off", "Stopped", "Car didn’t start", "Engine stalled", "Now driving with the key"])
        for reason in RunEndReason.allCases {
            #expect(RunActivityState(phase: .ended(reason)).message.detail?.hasSuffix(".") == true)
        }
    }

    @Test func stopStatusShowsOnTheLockScreen() {
        var state = RunActivityState(phase: .running, endsAt: .now)
        state.stopStatus = .stopping
        #expect(state.message.title == "Stopping")
        state.stopStatus = .failed
        #expect(state.message.title == "Couldn’t stop")
        #expect(state.message.footnote == "Open the app to try again.")
        #expect(state.isActive)
    }

    /// The car never answered, so the button may have worked. "Couldn't stop" would claim it didn't.
    @Test func aButtonTheCarNeverAnsweredIsNotAFailure() {
        for state in [
            RunActivityState(phase: .running, endsAt: .now, stopStatus: .unconfirmed),
            RunActivityState(phase: .starting, stopStatus: .unconfirmed),
            RunActivityState(phase: .running, endsAt: .now, extendStatus: .unconfirmed),
        ] {
            #expect(state.message.title == "Couldn’t confirm")
            #expect(state.message.footnote == "Open the app to check.")
        }
    }

    @Test func failedStartShowsTheFailureOnceAndNoAttempts() {
        let failed = RunActivityState(phase: .ended(.failedToStart)).message
        #expect(failed.detail == "Open the app to see why.")
        #expect(RunActivityState(phase: .starting).message.detail == nil)
    }

    // MARK: Store to run state

    @Test func startingThenRunningUsesTheEndTime() async {
        var timings = MockVehicleService.Timings()
        timings.runCap = 24 * 3600
        let h = Harness(timings: timings)
        await h.boot()
        await h.store.perform(.start()).value
        #expect(await eventually { if case .remoteRunning = h.store.vehicleState { true } else { false } })
        let recorded = await calls(h)
        #expect(recorded.first == .endLeftovers)
        #expect(recorded.dropFirst().first == .start(RunActivityState(phase: .starting)))
        guard case .update(let running)? = recorded.last(where: { if case .update = $0 { true } else { false } }) else {
            Issue.record("no running update")
            return
        }
        #expect(running.phase == .running)
        #expect(running.endsAt != nil)
        #expect(running.staleDate(now: .now) == running.endsAt?.addingTimeInterval(RunActivityState.runningStaleGrace))
    }

    /// The car says "parked" for a few seconds after a failed crank, before its pause.
    @Test func aFailedCrankEndsWithFailedToStart() async {
        let live = RecordingLiveActivityController()
        let (store, service) = await relayed(.cranking, live: live)
        var parked = PreviewFixtures.baseSnapshot()
        parked.vehicleState = .parked
        service.hub.yield(.alert(.fault(.crankFailedNoRpm), parked, raisedAt: nil))
        #expect(await eventually { store.vehicleState == .parked })
        await store.drainLiveActivity()
        #expect(await live.calls.last == .end(RunActivityState(phase: .ended(.failedToStart))))
        #expect(store.lastFault == .crankFailedNoRpm)
    }

    /// The app was closed, and is opened again with 5 of the 30 minutes left.
    @Test func aRelaunchKeepsTheRunOnTheLockScreen() async {
        let end = Date.now.addingTimeInterval(300)
        let live = RecordingLiveActivityController(
            shownRun: RunActivityState(phase: .running, endsAt: end, totalDuration: 1800, coolantC: 40, startCoolantC: -9)
        )
        let (store, _) = await relayed(.remoteRunning(endsAt: end), live: live)
        await store.drainLiveActivity()
        guard case .start(let state)? = await live.calls.last else {
            Issue.record("not on the Lock Screen")
            return
        }
        #expect(state.totalDuration == 1800)
        #expect(state.startCoolantC == -9)
        #expect(!state.canExtend)
        #expect(!store.availability(for: .extendRun).isAvailable)
    }

    /// The button on the Lock Screen hides at the limit, so the news of the longer run has to carry its length.
    @Test(arguments: [CommandOutcome.confirmed, .refused(.runLimitReached)])
    func theLastPlusFiveHidesItsButton(outcome: CommandOutcome) async {
        let live = RecordingLiveActivityController()
        let end = Date.now.addingTimeInterval(25 * 60)
        let (store, service) = await relayed(.remoteRunning(endsAt: end), live: live)
        var extended = PreviewFixtures.baseSnapshot()
        extended.vehicleState = .remoteRunning(endsAt: outcome == .confirmed ? end.addingTimeInterval(300) : end)
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: .now, latestSnapshot: extended)))
        await service.setSendOutcome(outcome)
        _ = await store.performAuthenticated(.extendRun(minutes: 5)).value
        await store.drainLiveActivity()
        guard case .update(let state)? = await live.calls.last else {
            Issue.record("the Lock Screen wasn't told")
            return
        }
        #expect(state.totalDuration == 1800)
        #expect(!state.canExtend)
    }

    @Test func aRunFromBeforeIsNotThisOne() {
        let shown = RunActivityState(phase: .running, endsAt: Date(timeIntervalSinceReferenceDate: 900), totalDuration: 900)
        #expect(shown.minutes(endingAt: Date(timeIntervalSinceReferenceDate: 1200)) == 20)
        #expect(shown.minutes(endingAt: Date(timeIntervalSinceReferenceDate: 7200)) == nil)
        #expect(RunActivityState(phase: .starting).minutes(endingAt: .now) == nil)
    }

    private func relayed(_ state: VehicleState, live: RecordingLiveActivityController) async -> (VehicleStore, StubVehicleService) {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.vehicleState = state
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: .now, latestSnapshot: snapshot))
        let store = VehicleStore.test(service: service, liveActivity: live)
        store.start()
        _ = await eventually { store.status != nil }
        return (store, service)
    }

    @Test func stoppingEndsWithStopped() async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: .running))
        await h.boot()
        await h.outside.send(.stop, from: .liveActivity)
        // The stop event arrives after the command returns, so wait for the end call.
        #expect(await eventually { await calls(h).last == .end(RunActivityState(phase: .ended(.stopped))) })
    }

    @Test func stallEndsWithStalled() async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: .running))
        await h.boot()
        await h.service.simulateStall()
        _ = await eventually { h.store.vehicleState != nil && !(h.store.vehicleState?.isEngineActive ?? true) }
        #expect(await eventually { await calls(h).last == .end(RunActivityState(phase: .ended(.stalled))) })
    }

    @Test func keyTakeoverEndsWithDrivingWithKey() async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: .running))
        await h.boot()
        await h.service.simulateKeyTakeover()
        _ = await eventually { !(h.store.vehicleState?.isEngineActive ?? true) }
        #expect(await eventually { await calls(h).last == .end(RunActivityState(phase: .ended(.drivingWithKey))) })
    }

    @Test func runningOutTheClockEndsWithExpired() async {
        let clock = ManualClock()
        let h = Harness.driven(by: clock)
        await h.boot()
        h.store.perform(.start())
        #expect(await clock.run { await h.live.calls.contains { if case .end = $0 { true } else { false } } })
        let recorded = await calls(h)
        #expect(recorded.last == .end(RunActivityState(phase: .ended(.expired))))
    }
}
