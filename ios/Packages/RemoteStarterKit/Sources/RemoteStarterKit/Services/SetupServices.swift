import Foundation
import UserNotifications

// MARK: - Connection test

/// What a connection check sends to the relay.
public struct ConnectionCheck: Sendable, Hashable {
    public var relayURL: URL
    public var token: String
    /// nil while the device ID has not been entered yet, so only the address and token are checked.
    public var deviceIDHex: String?

    public init(relayURL: URL, token: String, deviceIDHex: String? = nil) {
        self.relayURL = relayURL
        self.token = RelayToken.trimmed(token)
        self.deviceIDHex = deviceIDHex
    }
}

public enum ConnectionTestResult: Sendable, Hashable, CaseIterable {
    case ok, unreachable, unauthorized, deviceNotFound
}

/// Checks a relay setup. `RelayConnectionTester` asks the relay's status endpoint; `MockConnectionTester` stands in.
public protocol ConnectionTester: Sendable {
    func check(_ request: ConnectionCheck) async -> ConnectionTestResult
}

// MARK: - Signing key

/// Makes the Ed25519 signing key and returns its public half. `KeychainSigningKey` keeps the private half in the Keychain.
public protocol SigningKeyGenerating: Sendable {
    /// Makes a new key pair, replacing any earlier one. nil when the new key could not be saved.
    /// Only Settings' Regenerate key calls this directly.
    func generatePublicKey() -> Data?
    /// The public half of the key already kept, or nil when there is none.
    func publicKey() -> Data?
}

extension SigningKeyGenerating {
    /// The kept key's public half, or a new key when there is none. nil when the new key could not be saved.
    /// The car has the public key built into its firmware, so setup must never replace a key that is already there.
    public func existingOrNewPublicKey() -> Data? {
        publicKey() ?? generatePublicKey()
    }
}

public enum SigningKeyFormat {
    /// Two lowercase hex digits for each byte, so 64 for a key.
    public static func hex(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    /// The digits in groups of four, for the screen only. iOS breaks a longer run of them with a hyphen, which reads as part of the key.
    public static func grouped(_ hex: String) -> String {
        hex.enumerated().map { ($0 > 0 && $0.isMultiple(of: 4) ? " " : "") + String($1) }.joined()
    }
}

// MARK: - Notification permission

public enum NotificationAuthorization: Sendable, Hashable, CaseIterable {
    case notDetermined, authorized, denied
}

public protocol NotificationPermission: Sendable {
    func authorization() async -> NotificationAuthorization
    /// Shows the system prompt the first time. Afterwards it returns the saved answer.
    func request() async -> NotificationAuthorization
}

/// Asks the system. Time sensitive alerts need the `.timeSensitive` interruption level, which is not a permission of its own.
public struct SystemNotificationPermission: NotificationPermission {
    public init() {}

    public func authorization() async -> NotificationAuthorization {
        Self.map(await UNUserNotificationCenter.current().notificationSettings().authorizationStatus)
    }

    public func request() async -> NotificationAuthorization {
        let center = UNUserNotificationCenter.current()
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
        return Self.map(await center.notificationSettings().authorizationStatus)
    }

    static func map(_ status: UNAuthorizationStatus) -> NotificationAuthorization {
        switch status {
        case .notDetermined: .notDetermined
        case .denied: .denied
        case .authorized, .provisional, .ephemeral: .authorized
        @unknown default: .denied
        }
    }
}
