import Foundation
import Testing
@testable import RemoteStarterKit

/// Commands from the Lock Screen, Control Center, notifications, the Live Activity and Siri.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct OutsideCommandsTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let defaults = TemporaryDefaults()
    private var storage: GlanceStorage { GlanceStorage(suiteName: defaults.suiteName) }

    private func status(_ state: VehicleState = .parked) -> DeviceStatus {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.vehicleState = state
        return DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot)
    }

    private var running: DeviceStatus { status(.remoteRunning(endsAt: t0.addingTimeInterval(600))) }

    private struct Rig {
        let outside: OutsideCommands
        let store: VehicleStore
        let service: StubVehicleService
        let authenticator: MockAuthenticator
        let poster: RecordingNotificationPoster
        let live: RecordingLiveActivityController
        let background: RecordingBackgroundTime
    }

    private func make(
        _ status: DeviceStatus? = nil, phone: PhoneLockState = .unlocked, now: WallClock? = nil,
        clock: any Clock<Duration> = ContinuousClock()
    ) -> Rig {
        let now = now ?? WallClock(t0)
        let service = StubVehicleService(status: status ?? self.status())
        let authenticator = MockAuthenticator(result: .failed)
        let poster = RecordingNotificationPoster()
        let live = RecordingLiveActivityController()
        let background = RecordingBackgroundTime()
        let store = VehicleStore.test(
            service: service, authenticator: authenticator, liveActivity: live, notifications: poster,
            now: { now.date }, holdBackgroundTime: background.hold
        )
        let glance = GlancePublisher(storage: storage, now: { now.date }, reload: {})
        let outside = OutsideCommands(
            store: store, notifications: poster, glance: glance, phoneLock: { phone }, holdBackgroundTime: background.hold,
            now: { now.date }, clock: clock
        )
        return Rig(
            outside: outside, store: store, service: service, authenticator: authenticator, poster: poster, live: live, background: background
        )
    }

    // MARK: The phone's lock

    @Test("A locked phone sends nothing that opens or starts the car", arguments: [VehicleCommand.Kind.unlock, .start, .panicPress, .trunkRelease])
    func aLockedPhoneRefuses(_ kind: VehicleCommand.Kind) async {
        for phone in [PhoneLockState.locked, .noPasscode] {
            let rig = make(phone: phone)
            let failure = await rig.outside.send(kind, from: .button)
            #expect(failure != nil)
            #expect(await rig.service.sent.isEmpty)
            #expect(storage.load()?.state.press?.status == .failed)
            #expect(await rig.poster.notifications == [.commandFailed(kind, reason: failure?.reason.title ?? "")])
        }
    }

    @Test func lockWorksOnALockedPhone() async {
        let rig = make(phone: .locked)
        #expect(await rig.outside.send(.lock, from: .button) == nil)
        #expect(await rig.service.sent == [.lock])
    }

    @Test func stopAndMoreTimeWorkOnALockedPhone() async {
        let rig = make(running, phone: .locked)
        #expect(await rig.outside.send(.extendRun, from: .liveActivity) == nil)
        #expect(await rig.outside.send(.stop, from: .liveActivity) == nil)
        #expect(await rig.service.sent == [.extendRun(minutes: 5), .stop])
    }

    /// The app can't show Face ID in the background, so an unlocked phone is enough and the prompt is never asked for.
    @Test func anUnlockedPhoneNeedsNoSecondFaceID() async {
        let rig = make()
        #expect(await rig.outside.send(.unlock, from: .button) == nil)
        #expect(await rig.service.sent == [.unlock])
        #expect(rig.authenticator.reasons.isEmpty)
    }

    // MARK: Results

    @Test func aPressEndsAsDone() async {
        let rig = make()
        await rig.outside.send(.panicPress, from: .button)
        #expect(storage.load()?.state.press == GlancePress(kind: .panicPress, status: .done, at: t0))
        #expect(await rig.poster.notifications.isEmpty)
    }

    @Test("Siri and the Live Activity say a failure themselves", arguments: [CommandSource.siri, .liveActivity])
    func onlyButtonsNotify(_ source: CommandSource) async {
        let rig = make()
        await rig.service.setSendOutcome(.refused(.busy))
        #expect(await rig.outside.send(.lock, from: source)?.reason == RefusalReason.busy.message)
        #expect(await rig.poster.notifications.isEmpty)
        #expect(storage.load()?.state.press == nil)
    }

    @Test func stopWithoutARunSaysWhy() async {
        let rig = make()
        #expect(await rig.outside.send(.stop, from: .siri)?.reason == RefusalReason.notRunning.message)
        #expect(await rig.service.sent.isEmpty)
    }

    @Test func startDuringARunChangesNothing() async {
        let rig = make(running)
        #expect(await rig.outside.send(.start, from: .button)?.reason == RefusalReason.alreadyRemoteRunning.message)
        #expect(await rig.service.sent.isEmpty)
        #expect(await rig.poster.notifications.isEmpty)
    }

    /// The engine may have been turned off since the app last heard from the car.
    @Test func startThatCannotBeCheckedStillNotifies() async {
        let rig = make(running)
        await rig.store.refresh()
        await rig.service.setStatus(.failure(.unreachable))
        await rig.store.refresh()
        await rig.outside.send(.start, from: .button)
        #expect(await rig.poster.notifications == [.commandFailed(.start, reason: RelayError.unreachable.message.sentences)])
    }

    @Test func aCarThatNeverAnswersEndsInTime() async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        await rig.service.setNeverAnswers()
        let sending = Task { await rig.outside.send(.lock, from: .button) }
        try #require(await eventually { await rig.service.sent == [.lock] && clock.sleeperCount == 1 })
        clock.advance(by: OutsideCommands.timeLimit)
        let failure = await sending.value
        #expect(failure?.mayHaveWorked == true)
        #expect(await rig.service.sent == [.lock], "never sent twice")
        #expect(rig.store.phase == .idle)
        #expect(storage.load()?.state.press?.status == .unconfirmed)
        #expect(await rig.poster.notifications == [.commandNotConfirmed(.lock)])
    }

    @Test func aCarThatAnswersAfterTwentySecondsIsDone() async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        let sending = Task { await rig.outside.send(.lock, from: .button) }
        try #require(await eventually { await rig.service.sent == [.lock] && clock.sleeperCount == 1 })
        clock.advance(by: .seconds(20))
        #expect(clock.sleeperCount == 1, "still waiting")
        gate.open()
        #expect(await sending.value == nil)
        #expect(storage.load()?.state.press?.status == .done)
        #expect(await rig.poster.notifications.isEmpty)
    }

    /// Two presses of Panic would sound the alarm and switch it off again, and "didn't work" would invite a third.
    @Test func aSecondPressWaitsForTheFirst() async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        await rig.service.setNeverAnswers()
        let first = Task { await rig.outside.send(.panicPress, from: .button) }
        try #require(await eventually { await rig.service.sent == [.panicPress] && clock.sleeperCount == 1 })
        #expect(await rig.outside.send(.panicPress, from: .button)?.reason == DisabledReason.busy)
        #expect(storage.load()?.state.press?.status == .sending)
        #expect(await rig.poster.notifications.isEmpty)
        clock.advance(by: OutsideCommands.timeLimit)
        _ = await first.value
        #expect(await rig.service.sent == [.panicPress])
        #expect(await rig.poster.notifications == [.commandNotConfirmed(.panicPress)])
    }

    // MARK: Stop while another command is on its way

    @Test("Stop is sent once the other command has ended, however that one went", arguments: [nil, .timeoutUnknown, .unreachable] as [RelayError?])
    func stopWaitsForTheOtherCommand(_ error: RelayError?) async throws {
        let clock = ManualClock()
        let rig = make(running, clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        if let error { await rig.service.setSendError(error, for: .extendRun) }
        await rig.store.refresh()
        let extending = rig.store.perform(VehicleCommand.extendRun(minutes: 5))
        try #require(await eventually { await rig.service.sent == [.extendRun(minutes: 5)] })
        let stopping = Task { await rig.outside.send(.stop, from: .liveActivity) }
        try #require(await eventually { clock.sleeperCount == 1 })
        gate.open()
        await extending.value
        #expect(await stopping.value == nil)
        #expect(await rig.service.sent == [.extendRun(minutes: 5), .stop])
    }

    /// The engine may be running, although the last status says the car is parked.
    @Test("Stop asks how the car is after a Start that went unanswered", arguments: [true, false])
    func stopAfterAnUnansweredStart(_ pressedMeanwhile: Bool) async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.service.setSendError(.timeoutUnknown, for: .start)
        await rig.store.refresh()
        let starting = rig.store.performAuthenticated(.start(runMinutes: 15))
        try #require(await eventually { await rig.service.sent == [.start(runMinutes: 15)] })
        await rig.service.setStatus(.success(running))
        if !pressedMeanwhile {
            gate.open()
            #expect(await starting.value == .failed(.timeoutUnknown))
        }
        let stopping = Task { await rig.outside.send(.stop, from: .siri) }
        if pressedMeanwhile {
            try #require(await eventually { clock.sleeperCount == 1 })
            gate.open()
        }
        #expect(await stopping.value == nil)
        #expect(await rig.service.sent == [.start(runMinutes: 15), .stop])
    }

    /// The other command is Home's, so it carries on.
    @Test func stopSaysWhyWhenTheOtherCommandTakesTooLong() async throws {
        let clock = ManualClock()
        let rig = make(running, clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.store.refresh()
        let locking = rig.store.perform(.lock)
        let stopping = Task { await rig.outside.send(.stop, from: .liveActivity) }
        try #require(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: OutsideCommands.timeLimit)
        #expect(await stopping.value == CommandFailure(reason: DisabledReason.busy))
        #expect(rig.store.phase.kind == .lock)
        gate.open()
        await locking.value
        #expect(await rig.service.sent == [.lock])
    }

    @Test func stopHasWorkedWhenTheRunEndedMeanwhile() async throws {
        let clock = ManualClock()
        let rig = make(running, clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.store.refresh()
        let locking = rig.store.perform(.lock)
        let stopping = Task { await rig.outside.send(.stop, from: .liveActivity) }
        try #require(await eventually { clock.sleeperCount == 1 })
        await rig.service.setStatus(.success(status()))
        gate.open()
        await locking.value
        #expect(await stopping.value == nil)
        #expect(await rig.service.sent == [.lock])
    }

    @Test("A second tap shares the first one's answer and is not sent", arguments: [VehicleCommand.stop, .extendRun(minutes: 5)])
    func aSecondTapSharesTheFirstOnesAnswer(_ command: VehicleCommand) async throws {
        let rig = make(running)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        let first = Task { await rig.outside.send(command.kind, from: .liveActivity) }
        try #require(await eventually { await rig.service.sent == [command] })
        // Runs only once this test waits for the second tap.
        Task { gate.open() }
        let second = await rig.outside.send(command.kind, from: .liveActivity)
        #expect(second == nil)
        #expect(await first.value == nil)
        #expect(await rig.service.sent == [command])
    }

    @Test("Two taps in the same place show one failure", arguments: [CommandSource.liveActivity, .siri])
    func aSharedFailureIsShownOnce(_ second: CommandSource) async throws {
        let rig = make(running)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.service.setSendOutcome(.refused(.busy))
        let first = Task { await rig.outside.send(.stop, from: .liveActivity) }
        try #require(await eventually { await rig.service.sent == [.stop] })
        // Runs only once this test waits for the second Stop.
        Task { gate.open() }
        let shared = await rig.outside.send(.stop, from: second)
        #expect(shared?.reason == RefusalReason.busy.message)
        #expect(shared?.isShownByFirstPress == (second == .liveActivity))
        #expect(await first.value == CommandFailure(reason: RefusalReason.busy.message))
    }

    @Test func aStopFromHomeIsNotSentAgain() async throws {
        let clock = ManualClock()
        let rig = make(running, clock: clock)
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.store.refresh()
        let home = rig.store.perform(.stop)
        let stopping = Task { await rig.outside.send(.stop, from: .liveActivity) }
        try #require(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: OutsideCommands.timeLimit)
        #expect(await stopping.value?.mayHaveWorked == true)
        #expect(rig.store.phase.kind == .stop)
        gate.open()
        await home.value
        #expect(await rig.service.sent == [.stop])
    }

    // MARK: Background time

    /// Sliding to start and putting the phone away must not keep the start from being sent.
    @Test func aCommandFromHomeKeepsItsBackgroundTimeUntilItEnds() async throws {
        let rig = make()
        let gate = AsyncGate()
        await rig.service.setSendGate(gate)
        await rig.store.refresh()
        let sending = rig.store.perform(.lock)
        #expect(rig.background.taken == 1)
        try #require(await eventually { await rig.service.sent == [.lock] })
        #expect(rig.background.released == 0)
        gate.open()
        await sending.value
        #expect(rig.background.taken == 1)
        #expect(rig.background.released == 1)
    }

    @Test func aCommandFromOutsideTakesBackgroundTimeOnce() async {
        let rig = make()
        #expect(await rig.outside.send(.lock, from: .button) == nil)
        #expect(rig.background.taken == 1)
        #expect(rig.background.released == 1)
    }

    // MARK: Start

    @Test func startUsesTheRunTimeFromSettingsUnlessAskedOtherwise() async {
        let rig = make()
        await rig.service.setStatusAfterSending(running)
        #expect(await rig.outside.send(.start, from: .button) == nil)
        #expect(await rig.service.sent == [.start(runMinutes: rig.outside.runMinutes())])
        let other = make()
        await other.service.setStatusAfterSending(running)
        #expect(await other.outside.send(.start, minutes: 90, from: .siri) == nil)
        #expect(await other.service.sent == [.start(runMinutes: 30)])
    }

    @Test func startIsTriedWhenTheCarIsOffline() async {
        var offline = status()
        offline.online = false
        let rig = make(offline)
        // A refusal ends the test at once: a start that worked waits for the engine.
        await rig.service.setSendOutcome(.refused(.busy))
        #expect(await rig.outside.send(.start, minutes: 10, from: .button)?.reason == RefusalReason.busy.message)
        #expect(await rig.service.sent == [.start(runMinutes: 10)])
    }

    /// Being offline is not why this Start can't be sent.
    @Test func startOnAnOfflineCarStillSaysWhatBlocksIt() async {
        var offline = status(.lowBatteryLockout)
        offline.online = false
        let rig = make(offline)
        #expect(await rig.outside.send(.start, from: .siri)?.reason == DisabledReason.startLocked)
        #expect(await rig.service.sent.isEmpty)
    }

    /// The battery and a fault both start with "Start is locked."
    @Test func aRefusalSaysTheWholeReason() async {
        let rig = make(status(.lowBatteryLockout))
        await rig.outside.send(.start, from: .button)
        #expect(await rig.poster.notifications == [.commandFailed(.start, reason: "Start is locked. The battery is low.")])
    }

    /// iOS lets the app put a run on the Lock Screen only while the intent is running.
    @Test func startWaitsUntilTheRunIsOnTheLockScreen() async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        await rig.service.setStatusAfterSending(running)
        let starting = Task { await rig.outside.send(.start, from: .button) }
        // The time limit and the wait for the engine.
        try #require(await eventually { clock.sleeperCount == 2 })
        #expect(await rig.live.calls.contains { if case .start = $0 { true } else { false } } == false)
        clock.advance(by: .seconds(2))
        #expect(await starting.value == nil)
        #expect(await rig.live.calls.contains { if case .start = $0 { true } else { false } })
    }

    /// The app can send another command while Start waits for the engine. How that one ends is not Start's result.
    @Test func startReportsItsOwnResult() async throws {
        let clock = ManualClock()
        let rig = make(clock: clock)
        let starting = Task { await rig.outside.send(.start, from: .button) }
        // The time limit and the wait for the engine.
        try #require(await eventually { clock.sleeperCount == 2 })
        await rig.service.setSendOutcome(.refused(.busy))
        await rig.store.perform(.lock).value
        #expect(rig.store.lastResult == .refused(.busy, .lock))
        await rig.service.setStatus(.success(running))
        clock.advance(by: .seconds(2))
        #expect(await starting.value == nil)
        #expect(await rig.poster.notifications.isEmpty)
        #expect(storage.load()?.state.press == GlancePress(kind: .start, status: .done, at: t0))
    }

    @Test func moreTimeStopsAtTheLimit() async {
        let rig = make(status(.remoteRunning(endsAt: t0.addingTimeInterval(27 * 60))))
        await rig.outside.send(.extendRun, from: .liveActivity)
        #expect(await rig.service.sent == [.extendRun(minutes: 3)])
    }

    /// Siri reads what is left from it.
    @Test func theStateAfterAddingTimeHasTheNewEnd() async {
        let now = WallClock(t0)
        let rig = make(running, now: now)
        await rig.store.refresh()
        let later = t0.addingTimeInterval(900)
        await rig.service.setStatus(.success(status(.remoteRunning(endsAt: later))))
        // In a run this old, a later end is believed only from the car's answer to more time.
        now.advance(by: 61)
        #expect(await rig.outside.send(.extendRun, from: .siri) == nil)
        #expect(await rig.outside.currentState().runEnd(at: now.date) == later)
    }

    // MARK: Freshness

    @Test func anOldStatusIsLoadedAgain() async {
        let now = WallClock(t0)
        let service = StubVehicleService(status: status())
        let store = VehicleStore.test(service: service, now: { now.date })
        await store.refresh()
        await service.setStatus(.success(running))
        await store.loadStatusIfNeeded()
        #expect(store.vehicleState == .parked)
        now.advance(by: 61)
        await store.loadStatusIfNeeded()
        #expect(store.vehicleState?.isEngineActive == true)
    }

    /// While the app is in the background nothing tells it that the relay is back, so the press has to find out.
    @Test func aRelayThatWasDownIsAskedAgain() async {
        let rig = make(running)
        await rig.store.refresh()
        await rig.service.setStatus(.failure(.unreachable))
        await rig.store.refresh()
        #expect(await rig.outside.send(.stop, from: .liveActivity)?.reason == RelayError.unreachable.message)
        #expect(await rig.service.sent.isEmpty)
        await rig.service.setStatus(.success(running))
        #expect(await rig.outside.send(.stop, from: .liveActivity) == nil)
        #expect(await rig.service.sent == [.stop])
    }

    /// The relay answered, but not with a status. The engine may have started since the last one.
    @Test("An old status is no reason", arguments: [RelayError.rejected, .invalidResponse])
    func anOldStatusIsNoReason(_ error: RelayError) async {
        let now = WallClock(t0)
        let rig = make(now: now)
        await rig.store.refresh()
        now.advance(by: 61)
        await rig.service.setStatus(.failure(error))
        #expect(await rig.outside.send(.stop, from: .siri)?.reason == DisabledReason.statusUnknown)
        #expect(await rig.service.sent.isEmpty)
    }

    // MARK: Siri's questions

    @Test func aCheckedStateIsCurrent() async {
        let rig = make()
        #expect(await rig.outside.currentState() == GlanceState(status: status()))
    }

    /// The last status the app loaded, or what an earlier launch saved.
    @Test("Without the relay the answer is the last known state, as an old one", arguments: [true, false])
    func anUncheckedStateIsOld(_ hasStatus: Bool) async {
        let rig = make()
        if hasStatus { await rig.store.refresh() } else { storage.save(GlanceState(status: status()), at: t0) }
        await rig.service.setStatus(.failure(.unreachable))
        await rig.store.refresh()
        let state = await rig.outside.currentState()
        #expect(state.lockState == .locked)
        #expect(!state.isFresh(at: t0))
        #expect(state.spokenLock(at: t0).hasPrefix("The car was locked. Updated "))
        #expect(state.spokenFuel(at: t0).hasPrefix("The tank was at 62%. Updated "))
    }

    /// The widgets asked the relay themselves while iOS had the app suspended.
    @Test func whatTheWidgetsLoadedSinceIsKept() async {
        let now = WallClock(t0)
        let rig = make(now: now)
        await rig.store.refresh()
        now.advance(by: 3600)
        var unlocked = status()
        unlocked.latestSnapshot?.lockState = .unlocked
        unlocked.lastSeen = now.date
        let news = GlanceState(status: unlocked)
        storage.save(news, at: now.date)
        await rig.service.setStatus(.failure(.unreachable))
        let state = await rig.outside.currentState()
        #expect(state.lockState == .unlocked)
        #expect(!state.isFresh(at: now.date))
        await rig.outside.send(.lock, from: .siri)
        #expect(storage.load()?.state == news)
    }

    /// iOS launched the app for Siri just after the relay restarted.
    @Test func aRelayWithoutAReadingLeavesTheLastOne() async {
        let rig = make(DeviceStatus(online: true, lastSeen: t0))
        storage.save(GlanceState(status: status()), at: t0)
        #expect(await rig.outside.currentState().lockState == .locked)
    }

    /// Running out of time says nothing about the relay, but nothing was checked either.
    @Test func aStateThatTookTooLongToCheckIsOld() async throws {
        let now = WallClock(t0)
        let clock = ManualClock()
        let rig = make(now: now, clock: clock)
        await rig.store.refresh()
        await rig.service.setStatusNeverAnswers()
        now.advance(by: 61)
        let asking = Task { await rig.outside.currentState() }
        try #require(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: OutsideCommands.timeLimit)
        let state = await asking.value
        #expect(rig.store.connection == .connected)
        #expect(!state.isFresh(at: now.date))
    }

    @Test func nothingInstalledIsAFailure() async {
        CarRemote.install(nil)
        #expect(await CarRemote.send(.lock, from: .button) != nil)
    }
}
