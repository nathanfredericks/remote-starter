import Foundation
import Testing
@testable import RemoteStarterKit

struct ReminderNotificationContentTests {
    private func content(_ notification: AppNotification) -> NotificationContent {
        NotificationContentBuilder.content(for: notification, vehicleID: "a1b2c3d4e5f60718")
    }

    private let refuel = Refuel(date: Date(), pctBefore: 20, pctAfter: 95, estimatedLitres: 35, priceZone: .zone(2), centsPerLitre: 154.6)

    @Test func walkAwayReminderOffersLock() {
        let built = content(.walkAwayUnlocked)
        #expect(built.title == "Your car is unlocked")
        #expect(built.body == "You walked away from it.")
        #expect(built.level == .active)
        #expect(built.category == .walkAwayUnlocked)
        #expect(built.category.actions == [.lock])
        #expect(built.categoryIdentifier == "rstart.category.walkAwayUnlocked")
        #expect(built.threadIdentifier == "vehicle.a1b2c3d4e5f60718")
    }

    @Test func aFailedAutoLockSaysWhyAndOffersLock() {
        let unanswered = content(.autoLockFailed(reason: nil))
        #expect(unanswered.body == "The car didn’t answer. It may still be unlocked.")
        #expect(unanswered.category.actions.first == .lock)
        #expect(content(.autoLockFailed(reason: "The car is busy.")).body == "The car is busy.")
    }

    @Test func lockRunsWithoutOpeningTheApp() {
        #expect(NotificationActionKind.lock.runsInBackground)
        #expect(!NotificationActionKind.editRefuel.runsInBackground)
        #expect(NotificationActionKind.lock.title == "Lock Car")
    }

    /// Face ID can only ask while the app is open.
    @Test func aLowBatteryOffersAStartThatOpensTheApp() {
        #expect(NotificationCategoryKind.batteryLow.actions == [.start])
        #expect(!NotificationActionKind.start.runsInBackground)
        #expect(NotificationActionKind.start.title == "Start Car")
    }

    @Test func climateReminderHasNoActions() {
        let cold = content(.climateReminder(need: .heat, outsideC: -12))
        #expect(cold.title == "It’s cold out")
        #expect(cold.body.contains("12"))
        #expect(cold.category == .climateReminder && cold.category.actions.isEmpty)
        #expect(cold.level == .active)
        #expect(content(.climateReminder(need: .cool, outsideC: 31)).title == "It’s hot out")
    }

    @Test func refuelDetectedHasAnEditAction() {
        let built = content(.refuelDetected(refuel))
        #expect(built.title == "Fill-up detected")
        #expect(built.category == .refuelDetected)
        #expect(built.category.actions == [.editRefuel])
        #expect(NotificationActionKind.editRefuel.title == "Edit Fill-Up")
        #expect(built.level == .passive)
        #expect(built.body.contains("35"))
    }

    @Test func everyNewNotificationIsShortAndHasNoSeparators() {
        let all: [AppNotification] = [
            .walkAwayUnlocked, .walkAwayLockUnknown, .autoLocked, .autoLockOpen(.driverFront), .autoLockOpen(.trunk), .autoLockFailed(reason: nil),
            .climateReminder(need: .heat, outsideC: -9),
            .climateReminder(need: .cool, outsideC: 30), .climateReminder(need: .none, outsideC: 12), .refuelDetected(refuel),
            .commandNotConfirmed(.lock),
        ]
        for notification in all {
            let built = content(notification)
            #expect(built.title.count <= 28, "\(built.title)")
            #expect(built.body.hasSuffix("."), "\(built.body)")
            for token in CopyTests.banned {
                #expect(!built.title.contains(token) && !built.body.contains(token), "\(built.body)")
            }
        }
    }

    @Test func onlyCategoriesWithAJobHaveActions() {
        for category in [NotificationCategoryKind.batteryLow, .walkAwayUnlocked, .refuelDetected] { #expect(!category.actions.isEmpty) }
        #expect(NotificationCategoryKind.allCases.count == 6)
    }
}

struct WalkAwayDecisionTests {
    private let now = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func status(
        lock: LockState = .unlocked, fromPress: Bool = false, doors: DoorSet? = [], state: VehicleState = .parked, seen: TimeInterval = -60, online: Bool = true
    ) -> DeviceStatus {
        DeviceStatus(
            online: online, lastSeen: now.addingTimeInterval(seen),
            latestSnapshot: Snapshot(doors: doors, lockState: lock, lockIsFromPress: fromPress, vehicleState: state)
        )
    }

    @Test func remindsWhenParkedUnlockedWithDoorsClosedAndFresh() {
        #expect(WalkAwayDecision.make(.remind, status: status(), isReachable: true, now: now) == .remind)
        #expect(WalkAwayDecision.make(.remind, status: status(doors: nil), isReachable: true, now: now) == .remind, "doors not verified still counts as closed")
    }

    @Test func staysQuietOtherwise() {
        #expect(WalkAwayDecision.make(.remind, status: nil, isReachable: true, now: now) == .nothing)
        #expect(WalkAwayDecision.make(.remind, status: status(lock: .locked), isReachable: true, now: now) == .nothing)
        #expect(WalkAwayDecision.make(.remind, status: status(doors: [.driverFront]), isReachable: true, now: now) == .nothing, "a door is open, so they are still loading")
        #expect(WalkAwayDecision.make(.remind, status: status(seen: -3600), isReachable: true, now: now) == .nothing, "stale state")
        #expect(WalkAwayDecision.make(.remind, status: status(online: false), isReachable: true, now: now) == .nothing)
        #expect(WalkAwayDecision.make(.remind, status: status(state: .remoteRunning(endsAt: now.addingTimeInterval(600))), isReachable: true, now: now) == .nothing)
        #expect(WalkAwayDecision.make(.remind, status: status(state: .drivingHidden), isReachable: true, now: now) == .nothing)
    }

    @Test func lockingNeedsAClosedParkedCarThatAnswers() {
        func decide(_ status: DeviceStatus?, isReachable: Bool = true) -> WalkAwayDecision {
            WalkAwayDecision.make(.lock, status: status, isReachable: isReachable, now: now)
        }
        #expect(decide(status()) == .lock)
        #expect(decide(status(doors: nil)) == .lock)
        #expect(decide(status(doors: [.driverFront])) == .tellOpen([.driverFront]))
        #expect(decide(status(doors: .trunk)) == .tellOpen(.trunk))
        #expect(decide(status(online: false)) == .tellUnreachable)
        #expect(decide(status(seen: -3600)) == .tellUnreachable)
        #expect(decide(status(), isReachable: false) == .tellUnreachable)
        #expect(decide(status(lock: .locked)) == .nothing)
        #expect(decide(status(lock: .locked), isReachable: false) == .nothing, "it was locked when last seen")
        #expect(decide(nil) == .nothing)
    }

    /// Nobody knows if the car is locked, and a press of Lock can only help.
    @Test func aCarThatCannotSayIsLockedAnyway() {
        func decide(_ action: WalkAwayAction, _ status: DeviceStatus) -> WalkAwayDecision {
            WalkAwayDecision.make(action, status: status, isReachable: true, now: now)
        }
        let unknown = status(lock: .unknown, doors: nil)
        #expect(decide(.lock, unknown) == .lock)
        #expect(decide(.remind, unknown) == .remindToCheck)
        #expect(decide(.lock, status(lock: .unknown, seen: -3600)) == .tellUnreachable)
        #expect(decide(.remind, status(lock: .unknown, seen: -3600)) == .nothing)
        #expect(decide(.lock, status(lock: .unknown, state: .drivingHidden)) == .nothing)

        // Locked by the app before: it is pressed again, but the user isn't bothered about it.
        #expect(decide(.lock, status(lock: .locked, fromPress: true)) == .lock)
        #expect(decide(.remind, status(lock: .locked, fromPress: true)) == .nothing)
        #expect(decide(.lock, status(lock: .locked, fromPress: true, seen: -3600)) == .nothing)
        #expect(decide(.remind, status(lock: .unlocked, fromPress: true)) == .remind)
    }

    @Test("Auto-lock never runs with the engine on or the car moving", arguments: [
        VehicleState.cranking, .remoteRunning(endsAt: Date(timeIntervalSinceReferenceDate: 800_000_600)), .drivingHidden,
    ])
    func neverLocksWithTheEngineOn(_ state: VehicleState) {
        #expect(WalkAwayDecision.make(.lock, status: status(state: state), isReachable: true, now: now) == .nothing)
    }

    @Test func offDoesNothing() {
        #expect(WalkAwayDecision.make(.off, status: status(), isReachable: true, now: now) == .nothing)
    }

    @Test func theFreshWindowIsFifteenMinutes() {
        #expect(WalkAwayDecision.make(.remind, status: status(seen: -14 * 60), isReachable: true, now: now) == .remind)
        #expect(WalkAwayDecision.make(.remind, status: status(seen: -16 * 60), isReachable: true, now: now) == .nothing)
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct WalkAwayStoreTests {
    private let defaults = TemporaryDefaults()

    private func rig(locked: Bool, enabled: Bool, action: WalkAwayAction = .remind, doors: DoorSet = []) async -> (VehicleStore, MockParkedGeofence, RecordingNotificationPoster, MockVehicleService) {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.lockState = locked ? .locked : .unlocked
        snapshot.doors = doors
        let service = MockVehicleService(initial: snapshot, timeScale: 2000)
        let geofence = MockParkedGeofence()
        let poster = RecordingNotificationPoster()
        let store = VehicleStore.test(service: service, notifications: poster, geofence: geofence)
        var settings = AppSettings()
        settings.reminders.walkAway = enabled ? action : .off
        store.saveSettings(settings)
        store.start()
        _ = await eventually { store.status != nil }
        return (store, geofence, poster, service)
    }

    @Test func parkingArmsAHundredMetreCircleAndLeavingItRemindsYou() async {
        let (store, geofence, poster, _) = await rig(locked: false, enabled: true)
        #expect(await eventually { geofence.circle != nil })
        #expect(geofence.circle?.radiusM == 100)
        #expect(geofence.circle?.center == PreviewFixtures.parkedCoordinate)
        geofence.simulateExit()
        #expect(await eventually { await !poster.notifications.isEmpty })
        #expect(await poster.notifications == [.walkAwayUnlocked])
        #expect(store.activity.contains { $0.kind == .walkAwayReminder })
    }

    @Test func aLockedCarIsLeftAlone() async {
        let (store, _, poster, _) = await rig(locked: true, enabled: true)
        await store.handleWalkedAway()
        #expect(await poster.notifications.isEmpty)
    }

    @Test func nothingHappensWhenTheSettingIsOff() async {
        let (store, geofence, poster, _) = await rig(locked: false, enabled: false)
        await store.handleWalkedAway()
        #expect(await poster.notifications.isEmpty)
        #expect(geofence.circle == nil)
    }

    @Test func turningTheSettingOffDisarmsTheCircle() async {
        let (store, geofence, _, _) = await rig(locked: false, enabled: true)
        #expect(await eventually { geofence.circle != nil })
        store.saveSettings(AppSettings())
        await store.drainSideEffects()
        #expect(geofence.circle == nil)
    }

    @Test func lockingClearsTheReminder() async {
        let (store, _, poster, _) = await rig(locked: false, enabled: true)
        await store.handleWalkedAway()
        #expect(await poster.notifications == [.walkAwayUnlocked])
        await store.perform(.lock).value
        await store.drainSideEffects()
        #expect(await poster.reminderRemovals.first == .distantFuture)
    }

    @Test func autoLockLocksOnceAndSaysSo() async {
        let (store, _, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        await store.handleWalkedAway()
        #expect(await service.commandLog() == [.lock])
        #expect(await poster.notifications == [.autoLocked])
    }

    @Test func aCarThatCannotSayIsLockedOrAskedAbout() async {
        let (locking, service, told) = launched(.lock)
        await service.setStatus(.success(status(.unknown)))
        await locking.handleWalkedAway()
        #expect(await service.sent == [.lock])
        #expect(await told.notifications.count == 1)

        let (reminding, other, asked) = launched(.remind)
        await other.setStatus(.success(status(.unknown)))
        await reminding.handleWalkedAway()
        #expect(await other.sent.isEmpty)
        #expect(await asked.notifications == [.walkAwayLockUnknown])
        #expect(reminding.activity.first { $0.kind == .walkAwayReminder }?.detail == "You walked away, and the car can’t tell if it’s locked.")
    }

    @Test func autoLockLeavesAnOpenCarAlone() async {
        let (store, _, poster, service) = await rig(locked: false, enabled: true, action: .lock, doors: [.driverFront])
        await store.handleWalkedAway()
        #expect(await service.commandLog().isEmpty)
        #expect(await poster.notifications == [.autoLockOpen([.driverFront])])
    }

    @Test func autoLockSaysWhenTheCarDoesNotAnswerAndDoesNotRetry() async {
        let (store, _, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        await service.setTimeoutUnknown(true)
        await store.handleWalkedAway()
        #expect(await service.commandLog() == [.lock])
        #expect(await poster.notifications == [.autoLockFailed(reason: nil)])
    }

    @Test func autoLockSaysWhyTheCarRefused() async {
        let (store, _, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        await service.setRefusalOverride(.busy)
        await store.handleWalkedAway()
        #expect(await service.commandLog() == [.lock])
        #expect(await poster.notifications == [.autoLockFailed(reason: RefusalReason.busy.message.title)])
    }

    @Test func autoLockSaysWhenTheRelayIsTheProblem() async {
        let (store, _, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        await service.setConnection(.unreachable)
        await store.handleWalkedAway()
        #expect(await service.commandLog().isEmpty)
        #expect(await poster.notifications == [.autoLockFailed(reason: RelayError.unreachable.message.title)])
    }

    private func status(_ lock: LockState, _ state: VehicleState = .parked) -> DeviceStatus {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.lockState = lock
        snapshot.vehicleState = state
        return DeviceStatus(online: true, lastSeen: .now, latestSnapshot: snapshot)
    }

    /// A store as a background launch finds it, with nothing loaded yet.
    private func launched(
        _ action: WalkAwayAction, savedState: GlanceStorage? = nil,
        clock: any Clock<Duration> = ContinuousClock(), holdBackgroundTime: @escaping HoldBackgroundTime = MockBackgroundTime.hold
    ) -> (VehicleStore, StubVehicleService, RecordingNotificationPoster) {
        let service = StubVehicleService(status: status(.unlocked))
        let poster = RecordingNotificationPoster()
        let store = VehicleStore.test(
            service: service, notifications: poster, savedState: savedState, clock: clock,
            holdBackgroundTime: holdBackgroundTime
        )
        store.saveSettings(AppSettings(reminders: ReminderSettings(walkAway: action)))
        return (store, service, poster)
    }

    /// Only one command runs at a time, so the lock isn't sent, and the app doesn't say that it was.
    @Test func autoLockSaysWhenAnotherCommandIsRunning() async {
        let (store, service, poster) = launched(.lock)
        await store.refresh()
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let panic = store.perform(.panicPress)
        await store.handleWalkedAway()
        gate.open()
        await panic.value
        #expect(await service.sent == [.panicPress])
        #expect(await poster.notifications == [.autoLockFailed(reason: DisabledReason.busy.title)])
    }

    /// The background time has to last until the user is told, and iOS gives about 30 seconds of it.
    @Test func autoLockGivesACarThatStaysSilentEighteenSeconds() async throws {
        let clock = ManualClock()
        let background = RecordingBackgroundTime()
        let (store, service, poster) = launched(.lock, clock: clock, holdBackgroundTime: background.hold)
        await service.setNeverAnswers()
        let walkingAway = Task { await store.handleWalkedAway() }
        try #require(await eventually { await service.sent == [.lock] && clock.deadlines == [.seconds(18)] })
        #expect(background.taken == 1)
        #expect(background.released == 0)
        clock.advance(by: .seconds(18))
        await walkingAway.value
        #expect(await service.sent == [.lock], "never sent twice")
        #expect(await poster.notifications == [.autoLockFailed(reason: nil)])
        #expect(background.taken == 1)
        #expect(background.released == 1)
    }

    @Test func theReminderLeavesTheLockScreenOnceTheCarIsLockedOrDriven() async {
        for over in [status(.locked), status(.unlocked, .drivingHidden)] {
            let (store, service, poster) = launched(.remind)
            await store.handleWalkedAway()
            #expect(await poster.notifications == [.walkAwayUnlocked])
            #expect(await poster.reminderRemovals.isEmpty)
            await service.setStatus(.success(over))
            await store.refresh()
            await store.refresh()
            await store.drainSideEffects()
            #expect(await poster.reminderRemovals == [.distantFuture])
        }
    }

    /// The app last saw the car locked. While it was asleep the relay posted its reminder about another parking, and the
    /// user locked the car with the key fob.
    @Test func openingTheAppTakesTheRelaysReminderOffALockedCar() async {
        let (store, service, poster) = launched(.remind)
        await service.setStatus(.success(status(.locked)))
        await store.refresh()
        await store.drainSideEffects()
        #expect(await poster.reminderRemovals.count == 1)
        await store.becameActive()
        await store.drainSideEffects()
        #expect(await poster.reminderRemovals.count == 2)

        await service.setStatus(.failure(.unreachable))
        await store.becameActive()
        await store.drainSideEffects()
        #expect(await poster.reminderRemovals.count == 2, "the car may be unlocked by now")
    }

    /// The app was asleep during the drive, so all it ever sees is a parked, unlocked car. iOS held the push back, and the
    /// relay's reminder about this parking came first.
    @Test func aNewParkingTakesOffOnlyTheLastOnesReminder() async throws {
        let (store, service, poster) = launched(.remind)
        let parkedAt = Date.now.addingTimeInterval(-10 * 60)
        // The snapshot is from the parking, when the fix was new. Since then the car only sent keepalives, and the fix is
        // dated from the last one.
        var parked = status(.unlocked)
        parked.lastSeen = Date.now.addingTimeInterval(-60)
        parked.latestSnapshot?.location = .parkedFix(PreviewFixtures.parkedFix(ageMinutes: 1))
        await service.setStatus(.success(parked))
        await store.carParked()
        let removals = await poster.reminderRemovals
        let limit = try #require(removals.first)
        #expect(limit < parkedAt.addingTimeInterval(3 * 60), "the one about this parking stays")
        #expect(limit > parkedAt.addingTimeInterval(-30 * 60), "the one about the last parking goes")
    }

    @Test func aParkingWithoutAFixLeavesTheReminder() async {
        let (store, service, poster) = launched(.remind)
        var parked = status(.unlocked)
        parked.latestSnapshot?.location = .unknown
        await service.setStatus(.success(parked))
        await store.carParked()
        #expect(await poster.reminderRemovals.isEmpty)
    }

    /// What the user hears when iOS launches the app for a walk-away and the relay can't be reached.
    private func toldWithoutAStatus(_ action: WalkAwayAction, saved: DeviceStatus?) async -> [AppNotification] {
        let storage = GlanceStorage(suiteName: defaults.suiteName)
        storage.clear()
        if let saved { storage.save(GlanceState(status: saved), at: .now) }
        let (store, service, poster) = launched(action, savedState: storage)
        await service.setStatus(.failure(.unreachable))
        await store.handleWalkedAway(from: PreviewFixtures.parkedCoordinate)
        #expect(await service.sent.isEmpty)
        return await poster.notifications
    }

    @Test func autoLockSaysWhenItCouldNotCheckAnUnlockedCar() async {
        let notChecked = AppNotification.autoLockFailed(reason: RelayError.unreachable.message.title)
        #expect(await toldWithoutAStatus(.lock, saved: status(.unlocked)) == [notChecked])
        #expect(await toldWithoutAStatus(.lock, saved: status(.unknown)) == [notChecked])
        // Its remote run is over by now.
        #expect(await toldWithoutAStatus(.lock, saved: status(.unlocked, .remoteRunning(endsAt: .now.addingTimeInterval(-60)))) == [notChecked])
    }

    @Test func autoLockStaysQuietWhenTheCarWasFineOrDrivenOff() async {
        #expect(await toldWithoutAStatus(.lock, saved: status(.locked)).isEmpty)
        #expect(await toldWithoutAStatus(.lock, saved: status(.unlocked, .drivingHidden)).isEmpty)
        #expect(await toldWithoutAStatus(.lock, saved: status(.unlocked, .remoteRunning(endsAt: .now.addingTimeInterval(600)))).isEmpty)
        #expect(await toldWithoutAStatus(.lock, saved: nil).isEmpty)
        #expect(await toldWithoutAStatus(.remind, saved: status(.unlocked)).isEmpty)
    }

    /// Someone else drove the car away, and the user left where it used to be.
    @Test func leavingTheOldSpotLeavesTheMovedCarAlone() async {
        let (store, geofence, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        #expect(await eventually { geofence.circle != nil })
        await service.simulatePark(at: Coordinate(latitude: 44.6476, longitude: -63.5806))
        await store.handleWalkedAway(from: PreviewFixtures.parkedCoordinate)
        #expect(await service.commandLog().isEmpty)
        #expect(await poster.notifications.isEmpty)
    }

    @Test func aResetAppForgetsTheCar() async {
        let (store, geofence, poster, service) = await rig(locked: false, enabled: true, action: .lock)
        #expect(await eventually { geofence.circle != nil })
        await store.forgetCar()
        #expect(store.status == nil)
        #expect(geofence.circle == nil)
        await store.handleWalkedAway()
        #expect(await service.commandLog().isEmpty)
        #expect(await poster.notifications.isEmpty)
        store.start()
        #expect(await eventually { store.status != nil })
    }

    /// iOS can stop the app as soon as it has its background time back.
    @Test func theParkedPushArmsTheCircleAroundTheNewSpotBeforeItsTimeIsUp() async {
        let geofence = MockParkedGeofence()
        var circleAtRelease: MockParkedGeofence.Circle?
        var parked = status(.unlocked)
        let service = StubVehicleService(status: parked)
        let store = VehicleStore.test(
            service: service, notifications: InstantNotificationPoster(), geofence: geofence,
            holdBackgroundTime: { _ in { circleAtRelease = geofence.circle } }
        )
        store.saveSettings(AppSettings(reminders: ReminderSettings(walkAway: .lock)))
        for spot in [PreviewFixtures.parkedCoordinate, Coordinate(latitude: 44.6476, longitude: -63.5806)] {
            parked.latestSnapshot?.location = .parkedFix(Fix(coordinate: spot, accuracyMeters: 8, observedAt: .now))
            await service.setStatus(.success(parked))
            await store.carParked()
            #expect(circleAtRelease?.center == spot)
        }
    }
}

/// Takes a reminder off without making the store wait, so the circle is the last thing it waits for.
@MainActor
private final class InstantNotificationPoster: NotificationPoster {
    func post(alert: AlertEvent, snapshot: Snapshot) {}
    func post(notification: AppNotification) {}
    func removeWalkAwayReminder(before date: Date) {}
}
