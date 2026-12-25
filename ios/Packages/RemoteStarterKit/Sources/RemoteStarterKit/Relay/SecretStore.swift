import Foundation
import Security
import Synchronization

/// Small secrets (the relay token, the signing key) by name. Setting nil deletes the entry.
public protocol SecretStore: Sendable {
    func data(for key: String) -> Data?
    func set(_ data: Data?, for key: String)
}

/// Keeps secrets as generic passwords in the Keychain, readable after the first unlock and only on this device,
/// so they are not in backups and do not move to a new phone.
public struct KeychainSecretStore: SecretStore {
    public var service: String
    /// A group other targets can read too. nil keeps the entry in the app's own group, where the signing key belongs.
    public var accessGroup: String?

    public init(service: String = "RemoteStarter", accessGroup: String? = nil) {
        self.service = service
        self.accessGroup = accessGroup
    }

    private func query(_ key: String) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: key,
            // On the Mac this picks the same Keychain the phone uses instead of the old file-based one.
            kSecUseDataProtectionKeychain as String: true,
        ]
        if let accessGroup { query[kSecAttrAccessGroup as String] = accessGroup }
        return query
    }

    public func data(for key: String) -> Data? {
        var request = query(key)
        request[kSecReturnData as String] = true
        request[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(request as CFDictionary, &result) == errSecSuccess else { return nil }
        return result as? Data
    }

    public func set(_ data: Data?, for key: String) {
        guard let data else {
            SecItemDelete(query(key) as CFDictionary)
            return
        }
        let attributes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]
        let status = SecItemUpdate(query(key) as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            SecItemAdd(query(key).merging(attributes) { $1 } as CFDictionary, nil)
        }
    }
}

/// Keeps secrets in memory, for tests and previews.
public final class InMemorySecretStore: SecretStore {
    private let entries: Mutex<[String: Data]>

    public init(_ entries: [String: Data] = [:]) {
        self.entries = Mutex(entries)
    }

    public func data(for key: String) -> Data? {
        entries.withLock { $0[key] }
    }

    public func set(_ data: Data?, for key: String) {
        entries.withLock { $0[key] = data }
    }
}
