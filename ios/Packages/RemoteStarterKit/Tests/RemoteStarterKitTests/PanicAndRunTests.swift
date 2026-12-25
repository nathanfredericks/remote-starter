import Foundation
import Testing
@testable import RemoteStarterKit

// MARK: - Panic

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct PanicPressTests {
    @Test("The Panic button always sends one panic press", arguments: [PreviewFixture.parkedLocked, .starting, .running, .drivingHidden, .towed, .cooldown, .lowBatteryLockout])
    func panicSendsOnePress(_ fixture: PreviewFixture) async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: fixture))
        await h.boot()
        await h.store.perform(.press(.horn)).value
        #expect(await h.service.commandLog() == [.panicPress], "\(fixture.name)")
        #expect(h.store.lastResult == nil)
        #expect(h.store.home.rows.first?.title == Message("Panic button pressed"))
    }

    @Test func eachUseOfTheButtonIsItsOwnPress() async {
        let h = Harness()
        await h.boot()
        await h.store.perform(.press(.horn)).value
        await h.store.perform(.press(.horn)).value
        #expect(await h.service.commandLog() == [.panicPress, .panicPress])
    }

    @Test func anUnconfirmedPressSaysSoAndOffersNoTryAgain() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.press(.horn)).value
        #expect(h.store.lastResult == .timeoutUnknown)
        let row = h.store.home.rows.first
        #expect(row?.title == Message("Couldn’t confirm the panic press"))
        #expect(row?.subtitle?.text(now: .now) == "The car may not have received it. Press Panic again if you still need it.")
        #expect(row?.accessory == .button(Message("Dismiss"), action: .dismissResult))
    }

    @Test func noPathSendsASecondPressWithoutTheUser() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.press(.horn)).value
        await h.service.setTimeoutUnknown(false)
        // Try Again, if anything still sends it, must not press again.
        await h.store.perform(.retry).value
        #expect(await h.service.commandLog() == [.panicPress])
        #expect(h.store.lastResult == nil)
        // The user's own fresh press is the only way to a second one.
        await h.store.perform(.press(.horn)).value
        #expect(await h.service.commandLog() == [.panicPress, .panicPress])
    }

    @Test func tryAgainStillRetriesTheLocks() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.press(.lock)).value
        #expect(h.store.home.rows.first?.accessory == .button(Message("Try Again"), action: .retry))
    }

    @Test func aBackgroundPressIsNeverRepeated() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.outside.send(.panicPress, from: .button)
        #expect(await h.service.commandLog() == [.panicPress])
    }
}

// MARK: - Refusal wording

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct FobRefusalCopyTests {
    @Test func aTrunkRefusedAsNotParkedSaysWhy() async {
        let h = Harness()
        await h.boot()
        await h.service.setRefusalOverride(.notParked)
        await h.store.perform(.press(.trunk)).value
        let row = h.store.home.rows.first
        #expect(row?.title == Message("The trunk opens only when the car is parked with the engine off."))
        #expect(row?.subtitle == nil)
    }

    @Test("A busy car says so for every fob command", arguments: [HomeAction.press(.lock), .press(.unlock), .press(.trunk), .press(.horn)])
    func busyIsPlainForEveryFobCommand(_ action: HomeAction) async {
        let h = Harness()
        await h.boot()
        await h.service.setRefusalOverride(.busy)
        await h.store.perform(action).value
        #expect(h.store.home.rows.first?.title == Message("The car is busy. Try again in a moment."))
    }
}

// MARK: - Notification actions

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct NotificationActionResultTests {
    @Test func aRefusedActionLeavesANotification() async {
        let h = Harness()
        await h.boot()
        await h.service.setRefusalOverride(.busy)
        await h.outside.send(.panicPress, from: .button)
        #expect(await h.poster.notifications == [.commandFailed(.panicPress, reason: "The car is busy. Try again in a moment.")])
        let content = NotificationContentBuilder.content(for: .commandFailed(.panicPress, reason: "The car is busy. Try again in a moment."))
        #expect(content.title == "Panic didn’t work")
        #expect(content.body == "The car is busy. Try again in a moment.")
    }

    @Test func anActionThatCantBeSentLeavesANotification() async {
        let h = Harness(initial: PreviewFixtures.snapshot(for: .hibernating))
        await h.boot()
        await h.outside.send(.lock, from: .button)
        #expect(await h.poster.notifications == [.commandFailed(.lock, reason: DisabledReason.hibernating.title)])
        #expect(await h.service.commandLog().isEmpty)
    }

    @Test func anUnansweredActionLeavesANotification() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.outside.send(.lock, from: .button)
        #expect(await h.poster.notifications == [.commandNotConfirmed(.lock)])
    }

    @Test func anUnconfirmedPanicPressIsNotReportedAsFailed() async {
        let h = Harness()
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.outside.send(.panicPress, from: .button)
        #expect(await h.poster.notifications == [.commandNotConfirmed(.panicPress)])
        let content = NotificationContentBuilder.content(for: .commandNotConfirmed(.panicPress))
        #expect(content.title == "Couldn’t confirm the panic press")
        #expect(content.body == "The car may not have received it. Press Panic again if you still need it.")
        #expect(!content.title.contains("didn’t work"))
    }

    @Test func aCommandThatMayHaveWorkedSaysSo() {
        let content = NotificationContentBuilder.content(for: .commandNotConfirmed(.unlock))
        #expect(content.title == "Couldn’t confirm Unlock")
        #expect(content.body == "The car may not have received the command.")
        #expect(GlancePress.Status.unconfirmed.label == "Couldn’t confirm")
    }

    @Test func aDefiniteFailureStillSaysItDidntWork() async {
        let h = Harness()
        await h.boot()
        await h.service.setRefusalOverride(.busy)
        await h.outside.send(.panicPress, from: .button)
        #expect(await h.poster.notifications == [.commandFailed(.panicPress, reason: "The car is busy. Try again in a moment.")])
    }

    @Test func aWorkingActionPostsNothing() async {
        let h = Harness()
        await h.boot()
        await h.outside.send(.panicPress, from: .button)
        await h.outside.send(.lock, from: .button)
        #expect(await h.poster.notifications.isEmpty)
    }
}

// MARK: - The run's countdown

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RunCountdownTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func running(endsAt: Date) -> Snapshot {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.vehicleState = .remoteRunning(endsAt: endsAt)
        return snapshot
    }

    private func end(of store: VehicleStore) -> Date? {
        if case .remoteRunning(let endsAt)? = store.vehicleState { endsAt } else { nil }
    }

    @Test func aPollDoesNotMoveTheEndLater() {
        let first = running(endsAt: t0.addingTimeInterval(840))
        // Each 60 second poll hands out the same held snapshot, dated from its own arrival.
        for minutes in 1...10 {
            let poll = running(endsAt: t0.addingTimeInterval(Double(minutes) * 60 + 840))
            let kept = VehicleStore.keepingRunEnd(poll, over: first)
            #expect(kept.vehicleState == .remoteRunning(endsAt: t0.addingTimeInterval(840)), "poll \(minutes)")
        }
    }

    @Test func anEarlierEndMovesIt() {
        let old = running(endsAt: t0.addingTimeInterval(840))
        let earlier = running(endsAt: t0.addingTimeInterval(700))
        #expect(VehicleStore.keepingRunEnd(earlier, over: old).vehicleState == .remoteRunning(endsAt: t0.addingTimeInterval(700)))
    }

    @Test func aStateChangeAnchorsAgain() {
        var cranking = PreviewFixtures.baseSnapshot(now: t0)
        cranking.vehicleState = .cranking
        let new = running(endsAt: t0.addingTimeInterval(900))
        #expect(VehicleStore.keepingRunEnd(new, over: cranking).vehicleState == new.vehicleState)
        #expect(VehicleStore.keepingRunEnd(new, over: nil).vehicleState == new.vehicleState)
        #expect(VehicleStore.keepingRunEnd(new, over: PreviewFixtures.baseSnapshot(now: t0)).vehicleState == new.vehicleState)
    }

    @Test func aConfirmedExtendMayMoveItLater() {
        let old = running(endsAt: t0.addingTimeInterval(840))
        let extended = running(endsAt: t0.addingTimeInterval(1140))
        #expect(VehicleStore.keepingRunEnd(extended, over: old, allowingLaterEnd: true).vehicleState == extended.vehicleState)
        #expect(VehicleStore.keepingRunEnd(extended, over: old).vehicleState == old.vehicleState)
    }

    @Test func theStoreKeepsTheEndAcrossRepeatedPolls() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(840)), now: { now.date })
        await h.boot()
        let anchored = end(of: h.store)
        #expect(anchored != nil)
        for _ in 1...5 {
            now.advance(by: 60)
            await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(840)))
            await h.store.refresh()
            #expect(end(of: h.store) == anchored)
        }
    }

    /// What is left of a run that was already going is the least it can be, enough for the limit. Home doesn't call it the length.
    @Test func homeDoesNotMakeUpTheLengthOfARunAlreadyGoing() async {
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(840)), now: { t0 })
        await h.boot()
        await h.store.refresh()
        #expect(h.store.runTotalMinutes == 14)
        #expect(h.store.home.rows.first?.kind == .extendRun)
        #expect(h.store.home.rows.first?.subtitle == nil)
    }

    @Test func theLengthOfARunThatBeginsIsWhatIsLeft() async {
        let h = Harness(initial: PreviewFixtures.baseSnapshot(now: t0), now: { t0 })
        await h.boot()
        await h.service.inject(snapshot: running(endsAt: t0.addingTimeInterval(840)))
        await h.store.refresh()
        #expect(h.store.home.rows.first?.subtitle == .text(HomeText.runSetFor(minutes: 14)))
    }

    @Test func aRefreshAlsoKeepsTheEnd() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(840)), now: { now.date })
        await h.boot()
        let anchored = end(of: h.store)
        now.advance(by: 120)
        await h.service.modifySnapshot { $0.vehicleState = .remoteRunning(endsAt: now.date.addingTimeInterval(840)) }
        await h.store.refresh()
        #expect(end(of: h.store) == anchored)
    }

    @Test func neverShowsTimeAfterTheAnchoredEnd() {
        let end = t0.addingTimeInterval(60)
        let detail = HomePresentation.Detail.countdown(endsAt: end)
        #expect(detail.text(now: t0) == HomeText.timeLeft(60))
        for late in [0.0, 1, 30, 600] {
            // Past the end the clamp shows no time at all.
            #expect(detail.text(now: end.addingTimeInterval(late)) == HomeText.timeLeft(0), "\(late)")
        }
    }

    @Test func aPollAfterTheEndStillShowsNoTimeLeft() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(60)), now: { now.date })
        await h.boot()
        now.advance(by: 120)
        // The relay still holds the old snapshot, and the mapping dates its time left from this poll.
        await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(60)))
        await h.store.refresh()
        #expect(end(of: h.store) == t0.addingTimeInterval(60))
        #expect(h.store.home.card.detail?.text(now: now.date) == HomeText.timeLeft(0))
    }

    @Test func aLaterEndIsAcceptedOnceAfterAnUnansweredExtend() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(900)), now: { now.date })
        await h.boot()
        now.advance(by: 120)
        let anchored = end(of: h.store)
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.extendRun(minutes: 5) as HomeAction).value
        #expect(h.store.lastResult == .timeoutUnknown)
        // The next poll shows the longer run, so the app follows it.
        now.advance(by: 60)
        await h.service.inject(snapshot: running(endsAt: t0.addingTimeInterval(900 + 300)))
        await h.store.refresh()
        #expect(end(of: h.store) == t0.addingTimeInterval(1200))
        #expect(end(of: h.store) != anchored)
        // After that the anchor holds again.
        now.advance(by: 60)
        await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(1200)))
        await h.store.refresh()
        #expect(end(of: h.store) == t0.addingTimeInterval(1200))
    }

    @Test func aYoungRunTakesALaterEndFromANewerSnapshot() async {
        let now = WallClock(t0)
        // The first reading of a run can be a transient low value.
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(20)), now: { now.date })
        await h.boot()
        now.advance(by: 10)
        await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(890)))
        await h.store.refresh()
        #expect(end(of: h.store) == t0.addingTimeInterval(900))
        // Once the run is a poll old, a later end no longer moves the anchor.
        now.advance(by: 70)
        await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(890)))
        await h.store.refresh()
        #expect(end(of: h.store) == t0.addingTimeInterval(900))
    }

    @Test func aPauseAfterAFailedStartIsHeldLikeARun() {
        func pause(_ seconds: Double) -> Snapshot {
            var snapshot = PreviewFixtures.baseSnapshot(now: t0)
            snapshot.vehicleState = .faultCooldown(endsAt: t0.addingTimeInterval(seconds))
            return snapshot
        }
        let kept = VehicleStore.keepingRunEnd(pause(100), over: pause(45))
        #expect(kept.vehicleState == .faultCooldown(endsAt: t0.addingTimeInterval(45)))
        #expect(VehicleStore.keepingRunEnd(pause(30), over: pause(45)).vehicleState == .faultCooldown(endsAt: t0.addingTimeInterval(30)))
    }

    @Test func theHeldSnapshotsAgeComesOffTheTimeLeft() throws {
        let running = RelayJSON.snapshot(vehicleState: #"{"type":"RemoteRunning","remaining_s":600}"#)
        let dto = try RelayJSON.decode(RelaySchemas.DeviceShadowDto.self, RelayJSON.status(lastSeenMsAgo: "30000", snapshot: running))
        let status = RelayMapping.status(dto, now: t0)
        #expect(status.latestSnapshot?.vehicleState == .remoteRunning(endsAt: t0.addingTimeInterval(570)))
    }

    @Test func aRunThatEndsByItsTimerIsLoggedAsExpired() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(900)), now: { now.date })
        await h.boot()
        // Polls through the run, each one dating the end from its own arrival.
        for _ in 1...14 {
            now.advance(by: 60)
            await h.service.inject(snapshot: running(endsAt: now.date.addingTimeInterval(900)))
            await h.store.refresh()
        }
        now.advance(by: 61)
        var parked = PreviewFixtures.baseSnapshot(now: t0)
        parked.vehicleState = .parked
        await h.service.inject(snapshot: parked)
        await h.store.refresh()
        #expect(await eventually {
            await h.store.drainSideEffects()
            return await h.live.calls.last == .end(RunActivityState(phase: .ended(.expired)))
        })
    }

    @Test func aRunStoppedBeforeTheEndIsLoggedAsStopped() async {
        let now = WallClock(t0)
        let h = Harness(initial: running(endsAt: t0.addingTimeInterval(900)), now: { now.date })
        await h.boot()
        now.advance(by: 120)
        var parked = PreviewFixtures.baseSnapshot(now: t0)
        parked.vehicleState = .parked
        await h.service.inject(snapshot: parked)
        #expect(await eventually {
            await h.store.drainSideEffects()
            return await h.live.calls.last == .end(RunActivityState(phase: .ended(.stopped)))
        })
    }
}

// MARK: - Token

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayTokenTrimmingTests {
    private let defaults = TemporaryDefaults()

    @Test func trimmedRemovesSpacesAndNewlines() {
        #expect(RelayToken.trimmed("  abc123\n") == "abc123")
        #expect(RelayToken.trimmed("\tabc 123\r\n") == "abc 123")
        #expect(RelayToken.trimmed(" \n ") == "")
    }

    @Test func settingsSaveAndTestTheTrimmedToken() async {
        let settings = InMemorySettingsPersistence(
            configuration: RelayConfiguration(relayURL: "  https://relay.example.com \n", token: " secret\n", deviceIDHex: "a1b2c3d4e5f60718"),
            onboardingComplete: true
        )
        let tester = MockConnectionTester(forced: .ok, delay: .zero)
        let model = SettingsModel(settings: settings, tester: tester, keyGenerator: MockSigningKeyGenerator(), permission: MockNotificationPermission(status: .denied))
        model.token = "  secret \n"
        await model.runTest()
        #expect(tester.requests.map(\.token) == ["secret"])
        #expect(settings.loadConfiguration().token == "secret")
        #expect(settings.loadConfiguration().relayURL == "https://relay.example.com")
    }

    @Test func aTokenOfOnlyWhitespaceIsEmpty() {
        let settings = InMemorySettingsPersistence(
            configuration: RelayConfiguration(relayURL: "https://relay.example.com", token: "x", deviceIDHex: "a1b2c3d4e5f60718"), onboardingComplete: true
        )
        let model = SettingsModel(settings: settings, tester: MockConnectionTester(delay: .zero), keyGenerator: MockSigningKeyGenerator(), permission: MockNotificationPermission(status: .denied))
        model.token = " \n"
        #expect(!model.canTest)
    }

    @Test func onboardingChecksAndSavesTheTrimmedToken() async {
        let settings = InMemorySettingsPersistence()
        let tester = MockConnectionTester(forced: .ok, delay: .zero)
        let model = OnboardingModel(settings: settings, tester: tester, keyGenerator: MockSigningKeyGenerator(seed: Data(repeating: 9, count: 32)), permission: MockNotificationPermission())
        model.relayURL = "https://relay.example.com\n"
        model.token = "secret \n"
        await model.checkRelay(debounce: .zero)
        #expect(tester.requests.last?.token == "secret")
        model.deviceID = "a1b2c3d4e5f60718"
        model.finish(appState: AppStateController(settings: settings))
        #expect(settings.loadConfiguration().token == "secret")
        #expect(settings.loadConfiguration().relayURL == "https://relay.example.com")
    }

    @Test func theEndpointSendsTheTrimmedToken() throws {
        let endpoint = try RelayEndpoint(RelayConfiguration(relayURL: "https://relay.example.com", token: "secret\n", deviceIDHex: "a1b2c3d4e5f60718"))
        #expect(endpoint.token == "secret")
        #expect(throws: RelayError.invalidConfiguration) {
            try RelayEndpoint(RelayConfiguration(relayURL: "https://relay.example.com", token: " \n", deviceIDHex: "a1b2c3d4e5f60718"))
        }
    }

    @Test func persistenceTrimsWhatWasSavedByAnEarlierVersion() {
        let secrets = InMemorySecretStore()
        let persistence = UserDefaultsSettingsPersistence(suiteName: defaults.suiteName, secrets: secrets)
        secrets.set(Data("old-token\n".utf8), for: "relayToken")
        #expect(persistence.loadConfiguration().token == "old-token")
        persistence.saveConfiguration(RelayConfiguration(relayURL: "https://relay.example.com", token: "new\n", deviceIDHex: ""))
        #expect(secrets.data(for: "relayToken") == Data("new".utf8))
    }
}
