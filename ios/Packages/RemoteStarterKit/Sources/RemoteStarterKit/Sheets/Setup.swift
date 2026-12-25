import Foundation
import Observation

// MARK: - Input rules

public enum RelayURL {
    /// An http or https address with a host and no spaces. nil otherwise.
    public static func parse(_ text: String) -> URL? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.contains(where: \.isWhitespace),
              let url = URL(string: trimmed), let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              let host = url.host(), !host.isEmpty else { return nil }
        return url
    }
}

public enum RelayToken {
    /// A pasted token often carries a space or a newline at its end. The relay compares the exact text, so it has to go.
    public static func trimmed(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

public enum DeviceID {
    public static let length = 16

    /// Trims spaces and lowercases the hex digits.
    public static func normalise(_ text: String) -> String {
        text.filter { !$0.isWhitespace }.lowercased()
    }

    public static func isHex(_ text: String) -> Bool {
        text.allSatisfy(\.isHexDigit)
    }

    public static func isValid(_ text: String) -> Bool {
        let id = normalise(text)
        return id.count == length && isHex(id)
    }
}

// MARK: - Connection test state

public enum ConnectionTestState: Sendable, Hashable, CaseIterable {
    case idle, testing, ok, invalidURL, unreachable, unauthorized, deviceNotFound

    public init(_ result: ConnectionTestResult) {
        switch result {
        case .ok: self = .ok
        case .unreachable: self = .unreachable
        case .unauthorized: self = .unauthorized
        case .deviceNotFound: self = .deviceNotFound
        }
    }

    public var isFailure: Bool {
        switch self {
        case .invalidURL, .unreachable, .unauthorized, .deviceNotFound: true
        default: false
        }
    }
}

// MARK: - Settings

@Observable
@MainActor
public final class SettingsModel {
    public var relayURL: String { didSet { if relayURL != oldValue { edited() } } }
    public var token: String { didSet { if token != oldValue { edited() } } }
    public var deviceID: String { didSet { if deviceID != oldValue { edited() } } }
    public private(set) var test: ConnectionTestState = .idle
    public private(set) var publicKeyHex: String?
    /// Keys in a row that could not be saved. Above 0, `publicKeyHex` is still the old key, or nil.
    /// A count, so a second failure is announced too.
    public private(set) var failedKeySaves = 0
    public private(set) var notifications: NotificationAuthorization = .notDetermined

    @ObservationIgnored private let settings: any SettingsPersistence
    @ObservationIgnored private let tester: any ConnectionTester
    @ObservationIgnored private let keyGenerator: any SigningKeyGenerating
    @ObservationIgnored private let permission: any NotificationPermission
    @ObservationIgnored private var testTask: Task<Void, Never>?

    public init(
        settings: any SettingsPersistence,
        tester: any ConnectionTester,
        keyGenerator: any SigningKeyGenerating,
        permission: any NotificationPermission
    ) {
        self.settings = settings
        self.tester = tester
        self.keyGenerator = keyGenerator
        self.permission = permission
        let configuration = settings.loadConfiguration()
        relayURL = configuration.relayURL
        token = configuration.token
        deviceID = configuration.deviceIDHex
        publicKeyHex = keyGenerator.publicKey().map(SigningKeyFormat.hex)
    }

    /// The test needs a token and a device ID. A bad address shows as its own result.
    public var canTest: Bool {
        !relayURL.isEmpty && !RelayToken.trimmed(token).isEmpty && DeviceID.isValid(deviceID) && test != .testing
    }


    private func edited() {
        testTask?.cancel()
        testTask = nil
        test = .idle
    }

    /// Saves the fields. Called when the sheet closes and before a test.
    public func commit() {
        var configuration = settings.loadConfiguration()
        configuration.relayURL = relayURL.trimmingCharacters(in: .whitespacesAndNewlines)
        configuration.token = RelayToken.trimmed(token)
        configuration.deviceIDHex = DeviceID.normalise(deviceID)
        settings.saveConfiguration(configuration)
    }

    public func runTest() async {
        guard canTest else { return }
        commit()
        guard let url = RelayURL.parse(relayURL) else {
            test = .invalidURL
            return
        }
        test = .testing
        let request = ConnectionCheck(relayURL: url, token: RelayToken.trimmed(token), deviceIDHex: DeviceID.normalise(deviceID))
        let task = Task { [tester] in
            let result = await tester.check(request)
            guard !Task.isCancelled else { return }
            test = ConnectionTestState(result)
        }
        testTask = task
        await task.value
    }

    /// Makes a key when there is none. It never replaces one, so unlike Regenerate key it needs no warning.
    public func createKey() {
        showKey(saved: keyGenerator.existingOrNewPublicKey() != nil)
    }

    public func regenerateKey() {
        showKey(saved: keyGenerator.generatePublicKey() != nil)
    }

    private func showKey(saved: Bool) {
        failedKeySaves = saved ? 0 : failedKeySaves + 1
        publicKeyHex = keyGenerator.publicKey().map(SigningKeyFormat.hex)
    }

    public func refreshNotifications() async {
        notifications = await permission.authorization()
    }

    public func requestNotifications() async {
        notifications = await permission.request()
    }
}

/// The app's own version, for About.
public enum AppInfo {
    public static var version: String { Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0" }
    public static var build: String { Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "1" }
}
