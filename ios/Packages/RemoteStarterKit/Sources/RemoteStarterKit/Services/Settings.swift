import Foundation
import Synchronization

/// What the user enters during onboarding and in Settings.
public struct RelayConfiguration: Sendable, Hashable, Codable {
    public var relayURL: String
    public var token: String
    /// 16 hex digits.
    public var deviceIDHex: String

    public init(relayURL: String = "", token: String = "", deviceIDHex: String = "") {
        self.relayURL = relayURL
        self.token = token
        self.deviceIDHex = deviceIDHex
    }

    public static let empty = RelayConfiguration()
}

/// Persists settings and the onboarding flag. The app keeps the token in the Keychain; the signing key's private half
/// lives in `KeychainSigningKey`, not here.
public protocol SettingsPersistence: Sendable {
    func loadConfiguration() -> RelayConfiguration
    func saveConfiguration(_ configuration: RelayConfiguration)
    var isOnboardingComplete: Bool { get }
    func setOnboardingComplete(_ complete: Bool)
    /// Run time, climate reminder, fuel price and reminder settings. nil when none are saved, or when they can't be read.
    func loadAppSettings() -> AppSettings?
    func saveAppSettings(_ settings: AppSettings)
    /// Clears the configuration, token and app settings. The command signing key is kept on purpose: the car has
    /// its public half built into its firmware, so onboarding reuses it. Settings' Regenerate key replaces it.
    func reset()
}

public final class InMemorySettingsPersistence: SettingsPersistence {
    private struct State {
        var configuration: RelayConfiguration
        var onboardingComplete: Bool
        var appSettings: AppSettings?
    }

    private let state: Mutex<State>

    public init(configuration: RelayConfiguration = .empty, onboardingComplete: Bool = false) {
        state = Mutex(State(configuration: configuration, onboardingComplete: onboardingComplete))
    }

    public func loadConfiguration() -> RelayConfiguration { state.withLock { $0.configuration } }
    public func saveConfiguration(_ configuration: RelayConfiguration) { state.withLock { $0.configuration = configuration } }
    public var isOnboardingComplete: Bool { state.withLock { $0.onboardingComplete } }
    public func setOnboardingComplete(_ complete: Bool) { state.withLock { $0.onboardingComplete = complete } }
    public func loadAppSettings() -> AppSettings? { state.withLock { $0.appSettings } }
    public func saveAppSettings(_ settings: AppSettings) { state.withLock { $0.appSettings = settings } }
    public func reset() { state.withLock { $0 = State(configuration: .empty, onboardingComplete: false) } }
}

/// Keeps the onboarding flag and non-secret settings in UserDefaults, and the relay token in `secrets`
/// (the Keychain in the app), so it survives a relaunch.
public final class UserDefaultsSettingsPersistence: SettingsPersistence {
    private let suiteName: String?
    private let secrets: any SecretStore

    private enum Key {
        static let onboarding = "onboardingComplete"
        static let url = "relayURL"
        static let device = "deviceIDHex"
        static let appSettings = "appSettings"
        static let token = "relayToken"
    }

    public init(suiteName: String? = nil, secrets: any SecretStore) {
        self.suiteName = suiteName
        self.secrets = secrets
    }

    private var defaults: UserDefaults {
        suiteName.flatMap { UserDefaults(suiteName: $0) } ?? .standard
    }

    public func loadConfiguration() -> RelayConfiguration {
        RelayConfiguration(
            relayURL: defaults.string(forKey: Key.url) ?? "",
            // A token stored with a trailing newline still works.
            token: RelayToken.trimmed(secrets.data(for: Key.token).flatMap { String(data: $0, encoding: .utf8) } ?? ""),
            deviceIDHex: defaults.string(forKey: Key.device) ?? ""
        )
    }

    public func saveConfiguration(_ configuration: RelayConfiguration) {
        let token = RelayToken.trimmed(configuration.token)
        defaults.set(configuration.relayURL.trimmingCharacters(in: .whitespacesAndNewlines), forKey: Key.url)
        defaults.set(configuration.deviceIDHex, forKey: Key.device)
        secrets.set(token.isEmpty ? nil : Data(token.utf8), for: Key.token)
    }

    public var isOnboardingComplete: Bool { defaults.bool(forKey: Key.onboarding) }
    public func setOnboardingComplete(_ complete: Bool) { defaults.set(complete, forKey: Key.onboarding) }

    public func loadAppSettings() -> AppSettings? {
        defaults.data(forKey: Key.appSettings).flatMap { try? JSONDecoder().decode(AppSettings.self, from: $0) }
    }

    public func saveAppSettings(_ settings: AppSettings) {
        defaults.set(try? JSONEncoder().encode(settings), forKey: Key.appSettings)
    }

    public func reset() {
        for key in [Key.onboarding, Key.url, Key.device, Key.appSettings] { defaults.removeObject(forKey: key) }
        secrets.set(nil, for: Key.token)
    }
}
