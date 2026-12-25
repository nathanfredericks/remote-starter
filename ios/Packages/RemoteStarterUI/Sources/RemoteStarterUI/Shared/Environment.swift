import RemoteStarterKit
import SwiftUI

/// Shared default instances, created once, so `@Entry` doesn't allocate a new object on every read.
private enum EnvironmentDefaults {
    static let settings = InMemorySettingsPersistence()
    static let appState = AppStateController(settings: settings)
    #if DEBUG
    static let store = PreviewStore.make(.parkedLocked)
    static let tester = MockConnectionTester()
    static let keyGenerator = MockSigningKeyGenerator()
    static let permission = MockNotificationPermission()
    #else
    /// Has no relay to ask, so a screen that was never given the app's store shows no car instead of a made-up one.
    static let store = VehicleStore(
        service: RelayVehicleService(
            configuration: { .empty }, localSettings: { .default }, signer: keyGenerator, counter: CommandCounter()
        ),
        authenticator: DeviceAuthenticator(),
        weather: CachingWeatherProvider { _ in throw RelayError.unreachable },
        geocoder: ThrottledGeocoder { _ in nil },
        walkingTime: LiveWalkingTimeProvider(),
        liveActivity: ActivityKitLiveActivityController(holdBackgroundTime: { _ in {} }),
        notifications: UserNotificationPoster(),
        activityLog: InMemoryActivityLog(),
        stations: MapKitGasStationLookup(),
        holdBackgroundTime: { _ in {} }
    )
    static let tester = RelayConnectionTester()
    static let keyGenerator = KeychainSigningKey()
    static let permission = SystemNotificationPermission()
    #endif
}

/// DEBUG launch arguments that open a screen directly, for screenshots. Empty in a normal launch.
public struct DebugLaunch: Sendable, Hashable {
    public enum Sheet: String, Sendable, Hashable {
        case activity, service, settings, firmware
        case trips, tripDetail
        case fuel, fuelFillUpMap, fuelFillUpDetail, fuelZones, refuelEdit
        case settingsRun, settingsClimate, settingsFuel, settingsReminders
        /// The Lock Screen gallery, which the app target draws instead of Home.
        case lockScreen
    }

    public var sheet: Sheet?
    /// 1 through 6.
    public var onboardingStep: OnboardingStep?
    /// Shows a chosen firmware file on the Firmware screen.
    public var seedsFirmwareImage: Bool
    /// Has the signing key already made when onboarding opens on its step.
    public var createsKey: Bool
    /// Fills in the fields of the onboarding step it opens on.
    public var fillsAnswers: Bool
    /// Scrolls Settings to its last section.
    public var scrollsSettingsToBottom: Bool
    /// Opens Settings with the Reset app confirmation showing.
    public var confirmsReset: Bool
    /// Opens the weather pill's popover.
    public var showsWeatherDetail: Bool

    public init(
        sheet: Sheet? = nil, onboardingStep: OnboardingStep? = nil, seedsFirmwareImage: Bool = false, createsKey: Bool = false,
        fillsAnswers: Bool = false, scrollsSettingsToBottom: Bool = false, confirmsReset: Bool = false, showsWeatherDetail: Bool = false
    ) {
        self.showsWeatherDetail = showsWeatherDetail
        self.scrollsSettingsToBottom = scrollsSettingsToBottom
        self.confirmsReset = confirmsReset
        self.sheet = sheet
        self.onboardingStep = onboardingStep
        self.seedsFirmwareImage = seedsFirmwareImage
        self.createsKey = createsKey
        self.fillsAnswers = fillsAnswers
    }
}

/// The dependencies views read from the environment. The app injects its own;
/// previews rely on these defaults or inject a `PreviewStore.make(_:)`.
extension EnvironmentValues {
    @Entry public var vehicleStore: VehicleStore = EnvironmentDefaults.store
    @Entry public var appStateController: AppStateController = EnvironmentDefaults.appState
    /// nil in previews and fixture launches, which never ask for location and never show the user on the map.
    @Entry public var locationAccess: LocationAccess? = nil
    @Entry public var settingsPersistence: any SettingsPersistence = EnvironmentDefaults.settings
    @Entry public var connectionTester: any ConnectionTester = EnvironmentDefaults.tester
    @Entry public var signingKeyGenerator: any SigningKeyGenerating = EnvironmentDefaults.keyGenerator
    @Entry public var notificationPermission: any NotificationPermission = EnvironmentDefaults.permission
    @Entry public var debugLaunch = DebugLaunch()
}
