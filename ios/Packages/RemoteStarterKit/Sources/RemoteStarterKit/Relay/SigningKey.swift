import CryptoKit
import Foundation
import Synchronization

/// The phone's Ed25519 command key. The private half stays in a `SecretStore` (the Keychain in the app);
/// only the public half leaves the phone, during setup.
public struct KeychainSigningKey: SigningKeyGenerating {
    private let store: any SecretStore
    private let key: String

    public init(store: any SecretStore = KeychainSecretStore(), key: String = "commandSigningKey") {
        self.store = store
        self.key = key
    }

    /// Makes a new key pair, replacing any earlier one, and returns the 32-byte public key, or nil when it could not be saved.
    public func generatePublicKey() -> Data? {
        let privateKey = Curve25519.Signing.PrivateKey()
        store.set(privateKey.rawRepresentation, for: key)
        // The store doesn't report a refused save, so read the key back: the car must never be given a key that was lost.
        let made = privateKey.publicKey.rawRepresentation
        return publicKey() == made ? made : nil
    }

    /// The public half of the stored key, or nil before setup.
    public func publicKey() -> Data? {
        try? privateKey().publicKey.rawRepresentation
    }

    /// Signs `message` and returns the 64-byte signature. Throws `RelayError.noSigningKey` without a key.
    public func sign(_ message: Data) throws -> Data {
        try privateKey().signature(for: message)
    }

    private func privateKey() throws -> Curve25519.Signing.PrivateKey {
        guard let raw = store.data(for: key),
              let privateKey = try? Curve25519.Signing.PrivateKey(rawRepresentation: raw)
        else { throw RelayError.noSigningKey }
        return privateKey
    }
}

/// The command counter the car requires to rise with every command: the larger of the current Unix time in
/// milliseconds and the last value plus one. Using the clock means a reinstall, which loses the saved value,
/// still starts above anything the car has seen. Share one instance; the lock is per instance.
public final class CommandCounter: Sendable {
    private let suiteName: String?
    private let key: String
    private let now: @Sendable () -> Date
    private let lock = Mutex(())

    public init(suiteName: String? = nil, key: String = "commandCounter", now: @escaping @Sendable () -> Date = { Date() }) {
        self.suiteName = suiteName
        self.key = key
        self.now = now
    }

    private var defaults: UserDefaults {
        suiteName.flatMap { UserDefaults(suiteName: $0) } ?? .standard
    }

    /// The last value handed out, or nil if none was.
    public var last: UInt64? {
        lock.withLock { _ in (defaults.object(forKey: key) as? NSNumber)?.uint64Value }
    }

    /// Returns a value above every earlier one and saves it.
    public func next() -> UInt64 {
        lock.withLock { _ in
            let millis = UInt64(max(0, (now().timeIntervalSince1970 * 1000).rounded(.down)))
            let last = (defaults.object(forKey: key) as? NSNumber)?.uint64Value
            let value = last.map { max(millis, $0 + 1) } ?? millis
            defaults.set(NSNumber(value: value), forKey: key)
            return value
        }
    }
}
