import Foundation
import Testing
@testable import RemoteStarterKit

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ScenarioTests {
    struct Rig {
        let harness: Harness
        let player: ScenarioPlayer
        let clock: ManualClock
        var store: VehicleStore { harness.store }
        var service: MockVehicleService { harness.service }

        /// Moves the clock until the run has ended. `waitUntilSettled` ignores the time limit, so this waits on a stream.
        @MainActor func settle() async {
            let (settled, signal) = AsyncStream<Void>.makeStream()
            Task {
                await player.waitUntilSettled()
                signal.finish()
            }
            let mover = Task { await clock.run(until: { false }) }
            for await _ in settled {}
            mover.cancel()
        }
    }

    /// The car and the player share a clock, so neither gets ahead of the other on a busy machine. At 100 times the speed
    /// the player looks every 0.2 of the car's seconds, 25 times in the shortest time a step may take.
    private func rig(scale: Double = 100) async -> Rig {
        let clock = ManualClock()
        let harness = Harness.driven(by: clock, scale: scale)
        await harness.boot()
        let player = ScenarioPlayer(service: harness.service, store: harness.store, timeScale: scale, clock: clock)
        return Rig(harness: harness, player: player, clock: clock)
    }

    private func run(_ number: Int) async -> Rig {
        let rig = await rig()
        rig.player.play(Scenarios.scenario(number: number)!)
        await rig.settle()
        return rig
    }

    // MARK: Catalogue

    @Test func scenariosInOrder() {
        #expect(Scenarios.all.map(\.number) == Array(1...18))
        #expect(Scenarios.all.allSatisfy { !$0.title.isEmpty && !$0.summary.isEmpty && !$0.steps.isEmpty })
    }

    @Test("Every scenario runs to completion with no failed expectations", arguments: 1...18)
    func runsToCompletion(_ number: Int) async {
        let rig = await run(number)
        #expect(rig.player.state == .finished)
        #expect(rig.player.failures.isEmpty, "\(rig.player.failures)")
        #expect(rig.player.progress == 1)
        #expect(rig.player.caption != nil)
    }

    // MARK: Terminal states

    @Test func coldStartExpiresAfterThirtyMinutes() async {
        let rig = await run(1)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(await rig.service.commandLog() == [.start(runMinutes: 30)])
        #expect(rig.store.activity.contains { $0.kind == .engineStarted })
        #expect(rig.store.activity.contains { $0.kind == .remoteStartExpired })
    }

    @Test func unlockAndLockWhileRunningEndsParkedAndLocked() async {
        let rig = await run(2)
        #expect(await rig.service.commandLog() == [.start(), .unlock, .lock, .stop])
        #expect(rig.store.snapshot?.lockState == .locked)
        #expect(rig.store.vehicleState?.isParked == true)
    }

    @Test func takeoverEndsDrivingWithKey() async {
        let rig = await run(3)
        #expect(rig.store.vehicleState?.isDriving == true)
        await rig.harness.live.drainCheck(rig.store)
        let calls = await rig.harness.live.calls
        #expect(calls.contains { if case .end(let state) = $0 { state.phase == .ended(.drivingWithKey) } else { false } })
    }

    @Test func unauthorizedBrakeParksWithoutACooldown() async {
        let rig = await run(4)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(rig.store.lastFault == .unauthorizedBrakeAbort)
        #expect(rig.store.availability(for: .start).disabledReason == nil)
    }

    @Test func botchedTakeoverParksWithoutAFault() async {
        let rig = await run(5)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(rig.store.lastFault == nil)
    }

    @Test func aFailedCrankEndsParked() async {
        let rig = await run(6)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(rig.store.lastFault == .crankFailedNoRpm)
        let faults = rig.store.activity.filter { $0.kind == .fault }
        #expect(faults.count >= 1)
    }

    @Test func stallEndsParkedWithoutRecranking() async {
        let rig = await run(7)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(rig.store.lastFault == .midRunStall)
        #expect(await rig.service.commandLog() == [.start()])
    }

    @Test func movingPrivacyParksAtANewFix() async {
        let rig = await run(8)
        #expect(rig.store.vehicleState?.isParked == true)
        guard case .parkedFix(let fix) = rig.store.snapshot?.location else {
            Issue.record("Expected a parked fix")
            return
        }
        #expect(fix.coordinate != PreviewFixtures.parkedCoordinate)
    }

    @Test func blackoutLeavesTimeoutUnknownAndAHistoryGap() async {
        let rig = await run(9)
        #expect(rig.store.lastResult == .timeoutUnknown)
        #expect(rig.store.snapshot?.historyGap == true)
        #expect(rig.store.connection == .connected)
        #expect(rig.store.activity.contains { $0.kind == .unconfirmed })
    }

    @Test func attacksAreRefusedAndTheCarNeverMoves() async {
        let rig = await run(10)
        #expect(rig.store.lastResult == .refused(.replayOrStaleCounter, .start))
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(rig.store.activity.filter { $0.kind == .refused }.count == 3)
    }

    @Test func lowBatteryGuardianEndsHibernating() async {
        let rig = await run(11)
        #expect(rig.store.vehicleState?.isHibernating == true)
        #expect(rig.store.availability(for: .start).disabledReason != nil)
        #expect(rig.store.activity.filter { $0.kind == .lowBattery }.count == 3)
    }

    @Test func firmwareScenarioEndsRolledBackOnTheNewVersion() async {
        let rig = await run(12)
        #expect(rig.store.firmwareVersion == FirmwareVersion(1, 3, 0))
        #expect(rig.store.firmwareProgress == .rolledBack(to: FirmwareVersion(1, 3, 0)))
        #expect(rig.store.lastFault == .otaRolledBack)
    }

    @Test func panicIsPressedInEveryStateEvenWhileDriving() async {
        let rig = await run(13)
        #expect(rig.store.vehicleState?.isDriving == true)
        #expect(rig.store.availability(for: .panicPress).isAvailable)
        let log = await rig.service.commandLog()
        #expect(log.filter { $0 == .panicPress }.count == 3)
    }

    @Test func trunkReleaseEndsDisabledWhileDriving() async {
        let rig = await run(14)
        #expect(rig.store.vehicleState?.isDriving == true)
        #expect(rig.store.availability(for: .trunkRelease).disabledReason != nil)
        let log = await rig.service.commandLog()
        // Parked, and during the low battery lockout. The scenario only checks the trunk's availability while the engine runs.
        #expect(log.filter { $0 == .trunkRelease }.count == 2)
    }

    @Test func walkingAwayFromAnUnlockedCarPostsOneReminder() async {
        let rig = await run(18)
        #expect(await rig.harness.poster.notifications == [.walkAwayUnlocked])
    }

    // MARK: Player behaviour

    @Test func userCommandsGoThroughFaceID() async {
        let rig = await run(1)
        #expect(rig.harness.authenticator.reasons.count == 1)
    }

    @Test func eachRunStartsFromACleanParkedCar() async {
        let rig = await rig()
        rig.player.play(Scenarios.scenario(number: 4)!)
        await rig.settle()
        #expect(rig.store.lastFault == .unauthorizedBrakeAbort)

        rig.player.play(Scenarios.scenario(number: 5)!)
        await rig.settle()
        #expect(rig.player.current?.number == 5)
        #expect(rig.store.lastFault == nil)
        #expect(await rig.service.commandLog() == [.start()])
    }

    @Test func stopCancelsAndResetsToParked() async {
        let rig = await rig(scale: 1)
        rig.player.play(Scenarios.scenario(number: 1)!)
        #expect(await rig.clock.run { rig.player.stepIndex >= 2 })
        rig.player.stop()
        await rig.settle()
        #expect(rig.player.state == .idle)
        #expect(rig.player.current == nil)
        #expect(rig.store.vehicleState?.isParked == true)
        #expect(await rig.service.currentSnapshot().vehicleState.isParked)
    }

    @Test func pauseFreezesTheScriptAndResumeContinues() async {
        let rig = await rig(scale: 1)
        rig.player.play(Scenarios.scenario(number: 1)!)
        #expect(await rig.clock.run { rig.player.stepIndex >= 1 })
        rig.player.pause()
        #expect(rig.player.state == .paused)
        // The step waits 2 seconds.
        let later = rig.clock.now.offset + .seconds(10)
        #expect(await rig.clock.run { rig.clock.now.offset >= later })
        #expect(rig.player.stepIndex == 1)
        rig.player.resume()
        #expect(rig.player.state == .playing)
        #expect(await rig.clock.run { rig.player.stepIndex > 1 })
        rig.player.stop()
        await rig.settle()
    }

    @Test func restartPlaysFromTheFirstStep() async {
        let rig = await run(5)
        rig.player.restart()
        #expect(rig.player.stepIndex == 0)
        #expect(rig.player.state == .playing)
        await rig.settle()
        #expect(rig.player.state == .finished)
    }

    @Test func timeScaleReachesTheMock() async {
        let rig = await rig(scale: 1)
        rig.player.timeScale = 20_000
        rig.store.perform(.start())
        #expect(await rig.clock.run { rig.store.activity.contains { $0.kind == .remoteStartExpired } })
        #expect(rig.clock.now.offset < .seconds(5), "a whole run at 20 000 times the speed")
    }
}

private extension RecordingLiveActivityController {
    func drainCheck(_ store: VehicleStore) async { await store.drainSideEffects() }
}
