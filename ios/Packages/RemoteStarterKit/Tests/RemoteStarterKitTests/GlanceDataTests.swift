import Foundation
import Testing
@testable import RemoteStarterKit

/// What the app shares with its widgets, and where the widgets read it from.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct GlanceDataTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let defaults = TemporaryDefaults()
    private var storage: GlanceStorage { GlanceStorage(suiteName: defaults.suiteName) }
    private let access = SharedRelayAccess(secrets: InMemorySecretStore())
    private let setup = RelayConfiguration(relayURL: "https://relay.example.com", token: "token", deviceIDHex: "a1b2c3d4e5f60718")

    /// The widgets of an app that is set up.
    private func widgetReader(_ fetch: @escaping @Sendable () async throws -> DeviceStatus) -> GlanceReader {
        access.save(setup)
        return GlanceReader(storage: storage, access: access) { _ in try await fetch() }
    }

    private func status(_ change: (inout Snapshot) -> Void = { _ in }) -> DeviceStatus {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        change(&snapshot)
        return DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot)
    }

    // MARK: Publishing

    @Test func widgetsReloadOnlyWhenTheyWouldLookDifferent() {
        var reloads = 0
        let now = WallClock(t0)
        let publisher = GlancePublisher(storage: storage, now: { now.date }, reload: { reloads += 1 })
        publisher.publish(nil)
        #expect(reloads == 0)
        publisher.publish(status { $0.lockState = .unlocked; $0.batteryVolts = 12.61 })
        #expect(reloads == 1)
        now.advance(by: 30)
        publisher.publish(status { $0.lockState = .unlocked; $0.batteryVolts = 12.62 })
        #expect(reloads == 1, "12.6 V either way")
        #expect(storage.load()?.savedAt == now.date, "but the saved state counts as current")
        publisher.publish(status { $0.lockState = .locked; $0.batteryVolts = 12.62 })
        #expect(reloads == 2)
        publisher.publish(status { $0.lockState = .locked; $0.fuel?.percent = 62.5 })
        #expect(reloads == 3, "62% became 63%")
        publisher.publish(status { $0.lockState = .locked; $0.fuel?.percent = 63 })
        #expect(reloads == 3, "63% either way")
    }

    @Test func newsFromTheCarKeepsAPressInFlight() {
        let publisher = GlancePublisher(storage: storage, now: { [t0] in t0 }, reload: {})
        let press = GlancePress(kind: .lock, status: .sending, at: t0)
        publisher.show(press)
        publisher.publish(status())
        #expect(storage.load()?.state.press == press)
        #expect(storage.load()?.state.lockState == status().latestSnapshot?.lockState)
    }

    @Test func resettingTheAppForgetsTheCar() {
        let publisher = GlancePublisher(storage: storage, now: { [t0] in t0 }, reload: {})
        publisher.publish(status())
        publisher.clear()
        #expect(storage.load() == nil)
    }

    // MARK: Reading

    @Test func aRecentStateNeedsNoRequest() async {
        let state = GlanceState(status: status())
        storage.save(state, at: t0)
        let reader = widgetReader { Issue.record("asked the relay"); throw RelayError.unreachable }
        #expect(await reader.current(now: t0.addingTimeInterval(4)) == state)
    }

    @Test func anOldStateIsReplacedByTheRelays() async {
        let fresh = status { $0.lockState = .locked }
        var old = GlanceState(status: status { $0.lockState = .unlocked })
        old.press = GlancePress(kind: .lock, status: .done, at: t0)
        storage.save(old, at: t0)
        let later = t0.addingTimeInterval(6)
        let state = await widgetReader { fresh }.current(now: later)
        #expect(state.lockState == .locked)
        #expect(state.press == old.press)
        #expect(storage.load()?.savedAt == later)
    }

    @Test(arguments: [true, false])
    func newsSavedDuringTheRequestIsKept(relayAnswers: Bool) async {
        storage.save(GlanceState(status: status { $0.lockState = .unlocked }), at: t0)
        let asked = t0.addingTimeInterval(60)
        let answer = status { $0.lockState = .unlocked }
        var locked = status { $0.lockState = .locked }
        locked.lastSeen = asked.addingTimeInterval(2)
        let news = GlanceState(status: locked)
        let reader = widgetReader { [storage] in
            storage.save(news, at: asked.addingTimeInterval(2))
            guard relayAnswers else { throw RelayError.unreachable }
            return answer
        }
        #expect(await reader.current(now: asked) == news)
        #expect(storage.load()?.state == news)
    }

    @Test func aPressDuringTheRequestKeepsTheAnswer() async {
        let old = GlanceState(status: status { $0.lockState = .unlocked })
        storage.save(old, at: t0)
        let asked = t0.addingTimeInterval(60)
        let answer = status { $0.lockState = .locked }
        let press = GlancePress(kind: .lock, status: .sending, at: asked.addingTimeInterval(1))
        let reader = widgetReader { [storage] in
            var pressed = old
            pressed.press = press
            storage.save(pressed, at: press.at)
            return answer
        }
        let state = await reader.current(now: asked)
        #expect(state.lockState == .locked)
        #expect(state.press == press)
    }

    @Test func withoutAnAnswerTheLastStateStays() async {
        let old = GlanceState(status: status())
        storage.save(old, at: t0)
        let reader = widgetReader { throw RelayError.unreachable }
        #expect(await reader.current(now: t0.addingTimeInterval(3600)) == old)
        storage.clear()
        #expect(await reader.current(now: t0) == .unknown)
    }

    /// A relay that restarted has nothing from the car until it speaks again.
    @Test func aStatusWithoutAReadingKeepsTheLastOne() async {
        let empty = DeviceStatus(online: false)
        storage.save(GlanceState(status: status { $0.lockState = .locked }), at: t0)
        let state = await widgetReader { empty }.current(now: t0.addingTimeInterval(60))
        #expect(state.lockState == .locked)
        #expect(state.seenAt == t0, "no newer than it was")
        #expect(!state.isOnline)
        #expect(storage.load()?.state == state)
        GlancePublisher(storage: storage, now: { [t0] in t0 }, reload: {}).publish(empty)
        #expect(storage.load()?.state == state)
    }

    /// The answer is about a car the app no longer has.
    @Test func anAnswerAfterAResetIsDropped() async {
        storage.save(GlanceState(status: status()), at: t0)
        let answer = status()
        let reader = widgetReader { [storage, access] in
            access.save(.empty)
            storage.clear()
            return answer
        }
        #expect(await reader.current(now: t0.addingTimeInterval(60)) == .unknown)
        #expect(storage.load() == nil)
    }

    // MARK: Relay access

    @Test func theWidgetsGetTheAccessAndNothingElse() throws {
        access.save(setup)
        #expect(access.load() == setup)
        access.save(.empty)
        #expect(access.load() == nil)
    }

    // MARK: Siri's sentences

    @Test func siriSaysTheLockState() {
        var state = GlanceState(status: status { $0.lockState = .locked; $0.doors = [] })
        #expect(state.spokenLock(at: t0) == "The car is locked.")
        state.doors = [.driverFront]
        #expect(state.spokenLock(at: t0) == "The car is locked. A door is open.")
        state.doors = .trunk
        #expect(state.spokenLock(at: t0) == "The car is locked. The trunk is open.")
        let old = state.spokenLock(at: t0.addingTimeInterval(3 * 3600))
        #expect(old.hasPrefix("The car was locked. Updated "))
        #expect(GlanceState.unknown.spokenLock(at: t0) == "The car hasn’t said if it’s locked.")
        let pressed = GlanceState(status: status { $0.lockState = .locked; $0.lockIsFromPress = true })
        #expect(pressed.spokenLock(at: t0) == "It was last locked from the app. The car can’t say if it still is.")
        #expect(pressed.reportedLockState == .unknown)
        #expect(pressed.line(.lockState, at: t0).title == "Locked by app")
    }

    @Test func siriDoesNotSayWhetherTheAlarmIsOn() {
        #expect(SiriCopy.done(.panicPress) == "Pressed Panic once. If the alarm is on, ask again to stop it.")
    }

    /// Without the card, only the question tells whether Siri understood 5 or 25.
    @Test func siriAsksWithTheMinutes() {
        #expect(SiriCopy.startQuestionSpoken(minutes: 25) == "Start the engine for 25 minutes?")
    }

    @Test func siriSaysWhatIsLeftAfterAddingTime() {
        let state = GlanceState(status: status { $0.vehicleState = .remoteRunning(endsAt: t0.addingTimeInterval(16 * 60 + 40)) })
        #expect(state.spokenTimeAdded(at: t0) == "Added time. The engine runs for another 17 minutes.")
        #expect(GlanceState(status: status()).spokenTimeAdded(at: t0) == "Added more time.")
    }

    @Test func siriSaysTheFuel() {
        var state = GlanceState(status: status())
        state.fuelPercent = 62
        state.rangeKm = 310
        #expect(state.spokenFuel(at: t0) == "The tank is at 62%. That’s about 310 km.")
        #expect(state.spokenFuel(at: t0.addingTimeInterval(3 * 3600)).hasPrefix("The tank was at 62%. Updated "))
        #expect(GlanceState.unknown.spokenFuel(at: t0) == "The car hasn’t reported its fuel level.")
    }
}
