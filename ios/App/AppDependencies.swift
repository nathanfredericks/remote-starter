import RemoteStarterKit
import RemoteStarterUI
import Foundation
import Network
import Observation
import WidgetKit

/// What the app is made of, built once at launch. `init()` builds the shipped app. In a DEBUG build, `DebugSetup` can
/// build it on the mock service or a fixture instead.
struct AppDependencies {
    let settings: any SettingsPersistence
    var connectionTester: any ConnectionTester
    let signingKeyGenerator: any SigningKeyGenerating
    let notificationPermission: any NotificationPermission
    let notifications: UserNotificationPoster
    let liveActivity: ActivityKitLiveActivityController
    let store: VehicleStore
    let appState: AppStateController
    /// nil for a fixture, which never asks for location, so screenshots stay the same.
    var locationAccess: LocationAccess?
    /// Sends the APNs token to the relay. nil without a relay.
    var push: PushRegistration?
    /// A fixture's state is set once, and nothing is loaded over it.
    var isFixture = false
}

extension AppDependencies {
    /// The shipped app: the car through the relay, the Keychain, Face ID and Apple's weather, maps and location.
    init() {
        // The token goes to the Keychain, the rest to UserDefaults.
        let settings = ObservedSettings(UserDefaultsSettingsPersistence(secrets: KeychainSecretStore()))
        // The phone's command key: it signs commands, and onboarding and Settings create it.
        let signingKey = KeychainSigningKey()
        let permission = SystemNotificationPermission()
        let appState = AppStateController(settings: settings)
        let notifications = Self.notificationPoster(settings, appState: appState)
        let service = RelayVehicleService(
            configuration: { settings.loadConfiguration() },
            localSettings: { settings.loadAppSettings() ?? .default },
            signer: signingKey,
            counter: CommandCounter()
        )
        // Only makes the event feed try sooner. No request ever asks whether there is a network.
        Task {
            for await path in NWPathMonitor() where path.status == .satisfied { service.networkReturned() }
        }
        let push = PushRegistration(service: service)
        let liveActivity = ActivityKitLiveActivityController(holdBackgroundTime: Phone.holdBackgroundTime) { token in
            await PushRegistration.sendLiveActivityToken(token, to: service)
        }
        let store = VehicleStore(
            service: service,
            authenticator: DeviceAuthenticator(),
            weather: LiveLocationDetails.weatherProvider(),
            geocoder: LiveLocationDetails.geocoder(),
            walkingTime: LiveWalkingTimeProvider(),
            liveActivity: liveActivity,
            notifications: notifications,
            activityLog: RemoteStarterPersistence.activityLog(),
            settings: settings,
            geofence: CLMonitorParkedGeofence(),
            savedState: GlanceStorage(),
            stations: MapKitGasStationLookup(),
            holdBackgroundTime: Phone.holdBackgroundTime
        )
        self.init(
            settings: settings,
            connectionTester: RelayConnectionTester(),
            signingKeyGenerator: signingKey,
            notificationPermission: permission,
            notifications: notifications,
            liveActivity: liveActivity,
            store: store,
            appState: appState,
            locationAccess: LocationAccess(),
            push: push
        )

        let glance = startWithoutScreen(phoneLock: Phone.lockState)
        // The relay only gets the token once a status for the current setup came back, so a wrong device ID never
        // leaves a stale entry. It is sent as soon as the connection turns good.
        push.isConnectionGood = { PushRegistration.isGood(store.connection) }
        Task {
            for await good in Observations({ PushRegistration.isGood(store.connection) }) where good {
                await push.update()
            }
        }
        // A new setup from onboarding or Settings, or a reset: forget the old car, then load the new one's status and
        // send the push token to it, without a relaunch.
        Task {
            for await _ in settings.changes {
                await store.forgetCar()
                glance.clear()
                await push.configurationChanged()
                if settings.loadConfiguration() != .empty { store.start() }
            }
        }
    }

    /// iOS can launch the app with no screen, for a button, Siri or walking away from the car. All of it has to work from
    /// here, without Home, so this runs while the app starts and never from a view.
    @discardableResult
    func startWithoutScreen(phoneLock: @escaping @MainActor () -> PhoneLockState) -> GlancePublisher {
        if store.appSettings.reminders.walkAwayUnlocked { locationAccess?.useAlwaysIfAllowed() }
        store.watchGeofence()
        let glance = GlancePublisher {
            WidgetCenter.shared.reloadAllTimelines()
            ControlCenter.shared.reloadAllControls()
        }
        CarRemote.install(OutsideCommands(
            store: store, notifications: notifications, glance: glance,
            phoneLock: phoneLock, holdBackgroundTime: Phone.holdBackgroundTime
        ))
        Task { [store] in
            for await status in Observations({ store.status }) { glance.publish(status) }
        }
        return glance
    }

    /// Posts notifications for the car in `settings`, and answers their buttons.
    static func notificationPoster(_ settings: any SettingsPersistence, appState: AppStateController) -> UserNotificationPoster {
        let poster = UserNotificationPoster(
            vehicleID: { settings.loadConfiguration().deviceIDHex },
            onAction: { await Self.handle($0, refuelID: $1, delivered: $2, appState: appState) }
        )
        poster.install()
        return poster
    }

    /// A tap on a notification's button. For Edit Fill-Up and Start Car iOS opens the app, and Home does the rest.
    private static func handle(_ action: NotificationActionKind, refuelID: UInt64?, delivered: Date, appState: AppStateController) async {
        switch action {
        case .lock: await CarRemote.send(.lock, from: .button)
        case .editRefuel: appState.fillUpToEdit = refuelID
        case .start: appState.askForStart(delivered: delivered)
        }
    }

    /// The app came to the foreground: reload the status, so it is current after time in the background, and make sure
    /// the relay has the push token (once that status is good).
    func becameActive() async {
        guard !isFixture else { return }
        await store.becameActive()
        await push?.update()
    }
}
