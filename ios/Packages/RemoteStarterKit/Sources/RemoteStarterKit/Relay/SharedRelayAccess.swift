import Foundation

/// A copy of the relay's address, device ID and token for the widget extension, in the App Group's Keychain. The command
/// signing key is not in it: it stays in the app's own Keychain group, so the extension can read the car but never move it.
public struct SharedRelayAccess: Sendable {
    private static let key = "relayAccess"
    private let secrets: any SecretStore

    public init(secrets: any SecretStore = KeychainSecretStore(accessGroup: AppGroup.id)) {
        self.secrets = secrets
    }

    public func load() -> RelayConfiguration? {
        secrets.data(for: Self.key).flatMap { try? JSONDecoder().decode(RelayConfiguration.self, from: $0) }
    }

    /// A setup that isn't filled in removes the copy.
    public func save(_ configuration: RelayConfiguration) {
        guard load() != configuration else { return }
        let isUsable = (try? RelayEndpoint(configuration)) != nil
        secrets.set(isUsable ? try? JSONEncoder().encode(configuration) : nil, for: Self.key)
    }
}
