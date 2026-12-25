import Foundation
import SwiftData
import Testing
@testable import RemoteStarterKit

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct StoreTests {
    // MARK: Face ID gating

    @Test("A cancelled Face ID prompt sends nothing and shows nothing", arguments: [VehicleCommand.unlock, .start(), .trunkRelease])
    func cancelledSendsNothing(_ command: VehicleCommand) async {
        let h = Harness(auth: .cancelled)
        await h.boot()
        await h.store.perform(command).value
        #expect(await h.service.commandLog().isEmpty)
        #expect(h.store.phase == .idle)
        #expect(h.store.lastResult == nil)
        #expect(h.authenticator.reasons.count == 1)
    }

    @Test func successfulAuthSendsTheCommand() async {
        let h = Harness()
        await h.boot()
        await h.store.perform(.unlock).value
        #expect(await h.service.commandLog() == [.unlock])
        #expect(h.store.snapshot?.lockState == .unlocked)
        #expect(h.store.feedback?.kind == .confirmed(.unlock))
        #expect(h.store.activity.first?.kind == .unlocked)
    }

    @Test func failedAuthShowsAMessageAndSendsNothing() async {
        let h = Harness(auth: .failed)
        await h.boot()
        await h.store.perform(.unlock).value
        #expect(await h.service.commandLog().isEmpty)
        #expect(h.store.lastResult == .authenticationFailed)
    }

    @Test func lockAndHornNeedNoAuthentication() async {
        let h = Harness(auth: .cancelled)
        await h.boot()
        await h.store.perform(.lock).value
        await h.store.perform(.panicPress).value
        #expect(h.authenticator.reasons.isEmpty)
        #expect(await h.service.commandLog() == [.lock, .panicPress])
    }

    // MARK: The tap that answers a fob press

    @Test("A press that asks for Face ID is not accepted while the prompt is up", arguments: [VehicleCommand.unlock, .trunkRelease])
    func pressWaitsForFaceID(_ command: VehicleCommand) async {
        let h = Harness(auth: .cancelled)
        await h.boot()
        let task = h.store.perform(command)
        #expect(h.store.phase == .authenticating(command.kind))
        #expect(h.store.phase.acceptedFobPress == nil)
        await task.value
        #expect(h.store.phase.acceptedFobPress == nil)
    }

    @Test("A press that needs no Face ID is accepted at once", arguments: [VehicleCommand.lock, .panicPress])
    func pressIsAcceptedAtOnce(_ command: VehicleCommand) async {
        let h = Harness()
        await h.boot()
        let task = h.store.perform(command)
        #expect(h.store.phase.acceptedFobPress == command.kind)
        await task.value
        #expect(h.store.phase.acceptedFobPress == nil)
    }

    /// The same value in both phases, so the tap plays once.
    @Test("A fob press stays accepted until the car answers", arguments: [VehicleCommand.Kind.lock, .unlock, .panicPress, .trunkRelease])
    func pressStaysAccepted(_ kind: VehicleCommand.Kind) {
        #expect(CommandPhase.sending(kind).acceptedFobPress == kind)
        #expect(CommandPhase.waitingForCar(kind).acceptedFobPress == kind)
    }

    @Test("The slide and the +5 min button are not fob presses", arguments: [VehicleCommand.Kind.start, .stop, .extendRun])
    func otherCommandsAreNotFobPresses(_ kind: VehicleCommand.Kind) {
        #expect(CommandPhase.sending(kind).acceptedFobPress == nil)
    }

    // MARK: Results

    @Test func aCommandSaysHowItEnded() async {
        let h = Harness()
        await h.boot()
        #expect(await h.store.performAuthenticated(.lock).value == .confirmed)
        #expect(await h.store.performAuthenticated(.stop).value == .notSent(RefusalReason.notRunning.message))
        await h.service.setRefusalOverride(.busy)
        #expect(await h.store.performAuthenticated(.lock).value == .failed(.refused(.busy, .lock)))
        #expect(await h.service.commandLog() == [.lock, .lock])
    }

    @Test func refusalBecomesInlineBannerCopy() async {
        let h = Harness()
        await h.boot()
        await h.service.setRefusalOverride(.brakePressed)
        await h.store.perform(.start()).value
        #expect(h.store.lastResult == .refused(.brakePressed, .start))
        #expect(h.store.lastResult?.message.title == "Someone is pressing the brake. Start was cancelled.")
        #expect(h.store.activity.first?.title == "Start refused")
        #expect(h.store.phase == .idle)
    }

    @Test func faultAbortSurfacesTheFault() async {
        let h = Harness()
        await h.boot()
        await h.service.setFaultOverride(.unauthorizedBrakeAbort)
        await h.store.perform(.start()).value
        #expect(h.store.lastResult == .faultAborted(.unauthorizedBrakeAbort))
        #expect(h.store.lastResult?.message.title == "Engine stopped: the brake was pressed.")
        #expect(h.store.feedback?.kind == .fault)
    }

    @Test func timeoutUnknownShowsTheRightMessageUntilTheCarAnswers() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.lock).value
        #expect(h.store.lastResult == .timeoutUnknown)
        #expect(h.store.lastResult?.message.title == "Couldn’t confirm. The car may not have received the command.")
        #expect(h.store.activity.first?.kind == .unconfirmed)

        await h.service.setTimeoutUnknown(false)
        await h.store.perform(.requestStatus).value
        #expect(h.store.lastResult == nil)
    }

    @Test func unauthorizedFromRelayBlocksTheApp() async {
        let h = Harness()
        await h.boot()
        await h.service.setConnection(.unauthorized)
        _ = await eventually { h.store.connection == .unauthorized }
        #expect(h.store.availability(for: .lock).disabledReason?.title == "Your relay rejected this app’s token")
        #expect(h.store.connectionPresentation.action == .openSettings)
    }

    @Test func refreshMapsRelayErrorsToConnectionState() async {
        let h = Harness()
        await h.service.setConnection(.unreachable)
        await h.store.refresh()
        #expect(h.store.connection == .unreachable)
        #expect(h.store.connectionPresentation.action == .retry)
        await h.service.setConnection(.connected)
        await h.store.refresh()
        #expect(h.store.connection == .connected)
    }

    // MARK: Run lifecycle, Live Activity and log

    @Test func startThenStopDrivesLiveActivityAndLog() async {
        // The mock runs at 2000x, so a 30 minute run would end in under a second of real time. Under load the test
        // could stop the engine after that, and the log would read "expired". A run this long never ends inside the test.
        var timings = MockVehicleService.Timings()
        timings.runCap = 24 * 3600
        let h = Harness(timings: timings)
        await h.boot()
        await h.store.perform(.start()).value
        #expect(await eventually { if case .remoteRunning = h.store.vehicleState { true } else { false } })
        await h.store.perform(.stop).value
        #expect(await eventually { h.store.vehicleState == .parked })
        await h.store.drainSideEffects()

        // The stop event reaches the store after the command returns, so wait for the end call instead of assuming it.
        let ended = await eventually {
            await h.store.drainSideEffects()
            return await h.live.calls.last == .end(RunActivityState(phase: .ended(.stopped)))
        }
        #expect(ended)
        let calls = await h.live.calls
        // The parked first status clears anything an earlier launch left.
        #expect(calls.first == .endLeftovers)
        #expect(calls.dropFirst().first == .start(RunActivityState(phase: .starting)))
        #expect(h.store.activity.contains { $0.kind == .engineStarted && $0.detail == nil })
        #expect(h.store.activity.contains { $0.kind == .engineStopped })
    }

    @Test func alertsAreLoggedAndPosted() async {
        let h = Harness()
        await h.boot()
        await h.service.emit(alert: .lowBatteryWarning(volts: 12.1))
        _ = await eventually { h.store.activity.contains { $0.kind == .lowBattery } }
        await h.store.drainSideEffects()
        #expect(await h.poster.posted.map(\.alert) == [.lowBatteryWarning(volts: 12.1)])
        #expect(h.store.activity.first?.title == "Battery low")
        #expect(h.store.activity.first?.detail == "12.1 V")
    }

    @Test func walkingTimeNeedsAFix() async {
        let h = Harness()
        await h.store.refreshWalkingTime()
        #expect(h.store.walkingMinutes == nil)
        await h.boot()
        await h.store.refreshWalkingTime()
        #expect(h.store.walkingMinutes == 6)
        #expect(h.store.home.rows.last?.accessory == .directions(walkingMinutes: 6))
    }

    @Test func walkingTimeShorterThanAMinuteReadsOne() async {
        let store = VehicleStore.test(
            service: MockVehicleService(initial: PreviewFixtures.baseSnapshot()), walkingTime: MockWalkingTimeProvider(minutes: 0.2)
        )
        store.applyPreview(status: PreviewFixtures.deviceStatus(for: .parkedLocked, now: Date()), connection: .connected)
        await store.refreshWalkingTime()
        #expect(store.walkingMinutes == 1)
    }

    @Test func noWalkingTimeLeavesTheButtonOnDirections() async {
        let store = VehicleStore.test(
            service: MockVehicleService(initial: PreviewFixtures.baseSnapshot()), walkingTime: MockWalkingTimeProvider(minutes: nil)
        )
        store.applyPreview(status: PreviewFixtures.deviceStatus(for: .parkedLocked, now: Date()), connection: .connected, walkingMinutes: 6)
        await store.refreshWalkingTime(force: true)
        #expect(store.walkingMinutes == nil)
    }

    @Test func addressAndWeatherResolveForTheLatestFix() async {
        let h = Harness()
        await h.boot()
        await h.store.drainLocationDetails()
        #expect(h.store.address == "1 Infinite Loop")
        #expect(h.store.weather == MockWeatherProvider.snowy)
    }

    // MARK: App state

    @Test func appStateController() {
        let settings = InMemorySettingsPersistence()
        let controller = AppStateController(settings: settings)
        #expect(controller.state == .launching)
        controller.start()
        #expect(controller.state == .onboarding)
        controller.completeOnboarding()
        #expect(controller.state == .main)
        #expect(settings.isOnboardingComplete)

        let relaunched = AppStateController(settings: settings)
        relaunched.start()
        #expect(relaunched.state == .main)

        relaunched.resetApp()
        #expect(relaunched.state == .onboarding)
        #expect(!settings.isOnboardingComplete)
    }

    // MARK: SwiftData

    @Test func swiftDataLogRoundTrips() throws {
        let container = try RemoteStarterPersistence.makeContainer(ModelConfiguration(isStoredInMemoryOnly: true))
        let log = SwiftDataActivityLog(container: container, limit: 3)
        let now = Date.now
        for index in 0..<5 {
            log.append(ActivityEntry(date: now.addingTimeInterval(Double(index)), kind: .locked, symbolName: "lock.fill", title: "Entry \(index)", detail: nil))
        }
        let entries = log.entries()
        #expect(entries.map(\.title) == ["Entry 4", "Entry 3", "Entry 2"])
        log.removeAll()
        #expect(log.entries().isEmpty)
    }
}
