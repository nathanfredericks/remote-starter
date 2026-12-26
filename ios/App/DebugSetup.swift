#if DEBUG
import RemoteStarterKit
import RemoteStarterUI
import Foundation

/// The app a DEBUG build's launch arguments ask for, for screenshots and tests. Without any it is the shipped app.
/// Nothing else reads the arguments: views get the part that concerns them as a `DebugLaunch`.
///
///   -DebugMock                   runs on the mock service, with the mock connection check and key; onboarding
///                                answers stay in memory, so the next normal launch keeps the real setup
///   -DebugResetOnboarding        clears the saved onboarding state
///   -DebugSkipOnboarding         goes to Home on the mock service for this launch only, without saving anything
///   -DebugFixture <fixtureName>  goes to Home in that fixture's state and skips the mock service
///   -DebugLiveWalkingTime        times the walk to the car with Apple Maps instead of the mock's 6 minutes
///   -DebugOpenSheet <name>       opens Home with a sheet: activity, service, settings, firmware, trips, tripDetail, fuel,
///                                fuelFillUpMap, fuelFillUpDetail, fuelZones, refuelEdit, settingsRun, settingsClimate,
///                                settingsFuel or settingsReminders (parked, unless -DebugFixture says). lockScreen
///                                opens the Lock Screen gallery instead of Home
///   -DebugWeatherDetail          opens the weather pill's popover
///   -DebugOnboardingStep <n>     opens onboarding on step 1 through 6, with good answers filled in for the steps before it
///   -DebugOnboardingKey          with step 4, shows the signing key already made
///   -DebugOnboardingFill         fills in the fields of the step it opens on (also when -DebugConnectionResult is given)
///   -DebugSettingsBottom         scrolls Settings to its last section
///   -DebugSettingsResetConfirm   opens Settings with the Reset app confirmation showing
///   -DebugMaintenance <name>     normal, dueSoon, overdue, never or odometerUnknown (Service sheet)
///   -DebugActivity empty|long    an empty activity log, or forty days of rows
///   -DebugFuelLoad <s>           loading or failed: Trips and Fuel wait forever, or their request throws. opening: a car
///                                that was just set up. uncertain: a tank balance the relay is not sure of
/// Home fixtures for missing states: checking (no status yet), longAddress, runAtLimit (Extend disabled).
///   -DebugFirmware <name>        manifest, uploading, waiting, installing, restarting, updated, rolledBack,
///                                notInstalled, unconfirmed, downgrade, unsafe, invalidSignature, cancelled or ble
///                                (Firmware screen)
///   -DebugConnectionResult <r>   ok, unreachable, unauthorized or notFound: forces every connection check
///   -DebugLiveActivity <s>       starting, running, running-warm, running-limit (no +5 min), running-no-temp,
///                                running-adding, running-extend-failed, running-stopping, running-stop-failed,
///                                running-stop-unconfirmed, running-stale (past its end, stale 5 seconds later) or
///                                ended-<reason> (expired, stopped, failedToStart, stalled, drivingWithKey): starts a
///                                real Live Activity
///   -DebugPostNotification <k>   posts one local notification 5 seconds after launch (battery, locked,
///                                hibernating, expired, stall, crankFailed, brakeAbort, warm, updated, autoLocked,
///                                autoLockDoorOpen, autoLockTrunkOpen, autoLockFailed, walkAway,
///                                lockUnknown)
///   -DebugWalkAway <a>           remind or lock, with -DebugOpenSheet settingsReminders: shows that choice
///   -DebugNotifications <s>      authorized, denied or notDetermined: a mock permission with that status
final class DebugSetup {
    let dependencies: AppDependencies
    let launch: DebugLaunch
    /// Plays the scripted scenarios against the same service and store as the app. Only a mock launch that is not a
    /// fixture has one; the scenario screens show nothing without it.
    let scenarioPlayer: ScenarioPlayer?
    private let liveActivityState: String?
    private let notificationKind: String?
    private var hooksRan = false

    init(arguments: [String] = ProcessInfo.processInfo.arguments) {
        let given = LaunchArguments(all: arguments)
        let launch = DebugLaunch(given)
        self.launch = launch
        liveActivityState = given["-DebugLiveActivity"]
        notificationKind = given["-DebugPostNotification"]

        var dependencies: AppDependencies
        let opensScreen = launch.sheet != nil || launch.onboardingStep != nil || launch.showsWeatherDetail
        if let fixture = given.fixture ?? (opensScreen ? PreviewFixture.parkedLocked : nil) {
            dependencies = .fixture(fixture, isOnboarding: launch.onboardingStep != nil, given)
            scenarioPlayer = nil
        } else if given.has("-DebugSkipOnboarding") || given.has("-DebugMock") {
            let service = MockVehicleService(initial: PreviewFixtures.baseSnapshot(), timeScale: 1)
            dependencies = .mock(service, given)
            scenarioPlayer = ScenarioPlayer(service: service, store: dependencies.store)
        } else {
            if given.has("-DebugResetOnboarding") { UserDefaultsSettingsPersistence(secrets: KeychainSecretStore()).reset() }
            dependencies = AppDependencies()
            scenarioPlayer = nil
        }
        if let result = given.connectionResult { dependencies.connectionTester = MockConnectionTester(forced: result) }
        self.dependencies = dependencies
    }

    /// Shows the Live Activity and posts the notification that were asked for, the first time the app is active.
    func runHooks() async {
        guard !hooksRan else { return }
        hooksRan = true
        if let name = liveActivityState, let states = Self.liveStates(name) {
            let liveActivity = dependencies.liveActivity
            for (index, state) in states.enumerated() {
                if index == 0 { await liveActivity.start(state) } else if state.isActive { await liveActivity.update(state) } else { await liveActivity.end(state) }
            }
        }
        if let kind = notificationKind, let content = Self.notification(kind) {
            await dependencies.notifications.requestAuthorization()
            await dependencies.notifications.post(content, after: 5)
        }
    }
}

// MARK: - The mock and fixture apps

private extension AppDependencies {
    /// The app's own wiring on the mock service, with answers that never change, so scenarios are repeatable: snow at
    /// -18 °C, "1 Infinite Loop", a 6 minute walk and no Face ID.
    static func mock(_ service: MockVehicleService, _ given: LaunchArguments) -> AppDependencies {
        let skipsOnboarding = given.has("-DebugSkipOnboarding")
        // In memory, so a skipped launch never leaks "onboarding complete" into the next normal launch.
        let settings = InMemorySettingsPersistence(onboardingComplete: skipsOnboarding)
        let keyGenerator = MockSigningKeyGenerator()
        // After onboarding the phone has a key.
        if skipsOnboarding { _ = keyGenerator.generatePublicKey() }
        let appState = AppStateController(settings: settings)
        let notifications = notificationPoster(settings, appState: appState)
        let liveActivity = ActivityKitLiveActivityController(holdBackgroundTime: Phone.holdBackgroundTime)
        let store = VehicleStore(
            service: service,
            authenticator: MockAuthenticator(),
            weather: MockWeatherProvider(),
            geocoder: MockGeocoder(),
            walkingTime: given.has("-DebugLiveWalkingTime") ? LiveWalkingTimeProvider() : MockWalkingTimeProvider(),
            liveActivity: liveActivity,
            notifications: notifications,
            activityLog: RemoteStarterPersistence.activityLog(),
            settings: settings,
            geofence: CLMonitorParkedGeofence(),
            savedState: GlanceStorage(),
            stations: MapKitGasStationLookup(),
            holdBackgroundTime: Phone.holdBackgroundTime
        )
        let dependencies = AppDependencies(
            settings: settings,
            connectionTester: MockConnectionTester(),
            signingKeyGenerator: keyGenerator,
            notificationPermission: SystemNotificationPermission(),
            notifications: notifications,
            liveActivity: liveActivity,
            store: store,
            appState: appState,
            locationAccess: LocationAccess()
        )
        dependencies.startWithoutScreen(phoneLock: { .unlocked })
        return dependencies
    }

    /// One frozen state, with a sample setup and key so Settings has something to show.
    static func fixture(_ fixture: PreviewFixture, isOnboarding: Bool, _ given: LaunchArguments) -> AppDependencies {
        let keyGenerator = MockSigningKeyGenerator(seed: Data(repeating: 0x5A, count: 32))
        let settings: InMemorySettingsPersistence
        if isOnboarding {
            settings = InMemorySettingsPersistence(onboardingComplete: false)
        } else {
            _ = keyGenerator.generatePublicKey()
            let sample = RelayConfiguration(relayURL: "https://relay.example.com", token: "sample-token", deviceIDHex: "a1b2c3d4e5f60718")
            settings = InMemorySettingsPersistence(configuration: sample, onboardingComplete: true)
        }
        let appState = AppStateController(settings: settings)
        let notifications = notificationPoster(settings, appState: appState)
        let store = PreviewStore.make(
            fixture,
            maintenance: given["-DebugMaintenance"].flatMap(PreviewMaintenance.init(rawValue:)) ?? .normal,
            activity: given.activity,
            firmwareProgress: given.firmwareProgress,
            firmwareOutcome: given.firmwareOutcome,
            bleWindow: given["-DebugFirmware"] == "ble" ? BleUpdateWindow.opened(at: Date().addingTimeInterval(-48)) : nil,
            fuelLoad: given["-DebugFuelLoad"].flatMap(FuelLoadBehavior.init(rawValue:)) ?? .normal
        )
        if let action = given["-DebugWalkAway"].flatMap(WalkAwayAction.init(rawValue:)) {
            store.saveSettings(AppSettings(reminders: ReminderSettings(walkAway: action)))
        }
        CarRemote.install(OutsideCommands(
            store: store, notifications: notifications, phoneLock: { .unlocked }, holdBackgroundTime: Phone.holdBackgroundTime
        ))
        return AppDependencies(
            settings: settings,
            connectionTester: MockConnectionTester(),
            signingKeyGenerator: keyGenerator,
            // Screenshot launches never prompt, so their results are repeatable.
            notificationPermission: MockNotificationPermission(status: given.authorization ?? .notDetermined),
            notifications: notifications,
            liveActivity: ActivityKitLiveActivityController(holdBackgroundTime: Phone.holdBackgroundTime),
            store: store,
            appState: appState,
            isFixture: true
        )
    }
}

// MARK: - Reading the arguments

private struct LaunchArguments {
    let all: [String]

    func has(_ name: String) -> Bool { all.contains(name) }

    /// The argument that follows `name`.
    subscript(name: String) -> String? {
        guard let index = all.firstIndex(of: name), index + 1 < all.count else { return nil }
        return all[index + 1]
    }

    var fixture: PreviewFixture? {
        self["-DebugFixture"].flatMap { name in PreviewFixture.allCases.first { $0.name == name } }
    }

    var activity: [ActivityEntry]? {
        switch self["-DebugActivity"] {
        case "empty": []
        case "long": PreviewFixtures.longActivity()
        default: nil
        }
    }

    var authorization: NotificationAuthorization? {
        switch self["-DebugNotifications"] {
        case "authorized": .authorized
        case "denied": .denied
        case "notDetermined": .notDetermined
        default: nil
        }
    }

    var connectionResult: ConnectionTestResult? {
        switch self["-DebugConnectionResult"] {
        case "ok": .ok
        case "unreachable": .unreachable
        case "unauthorized": .unauthorized
        case "notFound": .deviceNotFound
        default: nil
        }
    }

    var firmwareProgress: FirmwareProgress? {
        switch self["-DebugFirmware"] {
        case "uploading": .uploadingToRelay
        case "waiting": .waitingForCar
        case "installing": .carDownloading(percent: 42)
        case "restarting": .restarting
        default: nil
        }
    }

    var firmwareOutcome: FirmwareOutcome? {
        switch self["-DebugFirmware"] {
        case "updated": .updated(FirmwareVersion(1, 3, 0))
        case "rolledBack": .rolledBack(to: FirmwareVersion(1, 2, 0))
        case "notInstalled": .notInstalled
        case "unconfirmed": .unconfirmed
        case "downgrade": .refused(.otaDowngradeRejected)
        case "unsafe": .refused(.otaUnsafeState)
        case "invalidSignature": .refused(.invalidSignature)
        case "cancelled": .cancelled
        default: nil
        }
    }
}

private extension DebugLaunch {
    init(_ given: LaunchArguments) {
        self.init(
            sheet: given["-DebugOpenSheet"].flatMap(Sheet.init(rawValue:)),
            onboardingStep: given["-DebugOnboardingStep"].flatMap(Int.init).flatMap(OnboardingStep.init(rawValue:)),
            seedsFirmwareImage: ["manifest", "uploading", "waiting", "installing", "restarting"].contains(given["-DebugFirmware"] ?? ""),
            createsKey: given.has("-DebugOnboardingKey"),
            fillsAnswers: given.has("-DebugOnboardingFill") || given["-DebugConnectionResult"] != nil,
            scrollsSettingsToBottom: given.has("-DebugSettingsBottom"),
            confirmsReset: given.has("-DebugSettingsResetConfirm"),
            showsWeatherDetail: given.has("-DebugWeatherDetail")
        )
    }
}

// MARK: - Live Activity and notification samples

private extension DebugSetup {
    static func liveStates(_ name: String) -> [RunActivityState]? {
        let running = RunActivityState(
            phase: .running, endsAt: Date().addingTimeInterval(24 * 60 + 12), totalDuration: 25 * 60,
            coolantC: 31, startCoolantC: -9
        )
        var state = running
        switch name {
        case "starting": return [RunActivityState(phase: .starting)]
        case "running": break
        case "running-warm": state.coolantC = 62
        case "running-limit": state.totalDuration = RunActivityState.maxRunDuration
        case "running-no-temp": (state.coolantC, state.startCoolantC) = (nil, nil)
        case "running-adding": state.extendStatus = .adding
        case "running-extend-failed": state.extendStatus = .failed
        case "running-stopping": state.stopStatus = .stopping
        case "running-stop-failed": state.stopStatus = .failed
        case "running-stop-unconfirmed": state.stopStatus = .unconfirmed
        case "running-stale": state.endsAt = Date().addingTimeInterval(5 - RunActivityState.runningStaleGrace)
        default:
            guard name.hasPrefix("ended-"), let reason = RunEndReason(rawValue: String(name.dropFirst(6))) else { return nil }
            return [running, RunActivityState(phase: .ended(reason))]
        }
        return [state]
    }

    static func notification(_ kind: String) -> NotificationContent? {
        if let notification = appNotification(kind) { return NotificationContentBuilder.content(for: notification) }
        guard let alert = alertEvent(kind) else { return nil }
        var snapshot = PreviewFixtures.baseSnapshot()
        switch kind {
        case "locked": snapshot.vehicleState = .lowBatteryLockout; snapshot.startLockout = true
        case "hibernating": snapshot.vehicleState = .hibernating; snapshot.startLockout = true
        default: break
        }
        return NotificationContentBuilder.content(for: alert, snapshot: snapshot)
    }

    /// The notifications the app makes itself, which aren't car alerts.
    static func appNotification(_ kind: String) -> AppNotification? {
        switch kind {
        case "autoLocked": .autoLocked
        case "autoLockDoorOpen": .autoLockOpen([.driverFront])
        case "autoLockTrunkOpen": .autoLockOpen(.trunk)
        case "autoLockFailed": .autoLockFailed(reason: nil)
        case "walkAway": .walkAwayUnlocked
        case "lockUnknown": .walkAwayLockUnknown
        default: nil
        }
    }

    static func alertEvent(_ kind: String) -> AlertEvent? {
        switch kind {
        case "battery": .lowBatteryWarning(volts: 12.1)
        case "locked": .lowBatteryWarning(volts: 11.8)
        case "hibernating": .lowBatteryWarning(volts: 11.55)
        case "expired": .remoteStartExpired
        case "stall": .fault(.midRunStall)
        case "crankFailed": .fault(.crankFailedNoRpm)
        case "brakeAbort": .fault(.unauthorizedBrakeAbort)
        case "warm": .warmupReady(coolantC: 55)
        case "updated": .otaCompleted(version: FirmwareVersion(1, 3, 0))
        default: nil
        }
    }
}
#endif
