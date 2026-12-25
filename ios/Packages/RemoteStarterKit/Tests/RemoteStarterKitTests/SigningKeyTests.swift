import CryptoKit
import Foundation
import Testing
@testable import RemoteStarterKit

/// A Keychain that refuses every save and keeps what it had.
struct RefusingSecretStore: SecretStore {
    var kept: Data?
    func data(for key: String) -> Data? { kept }
    func set(_ data: Data?, for key: String) {}
}

struct SigningKeyTests {
    @Test func aKeyOnScreenIsInGroupsOfFourWithNothingElseAdded() {
        #expect(SigningKeyFormat.grouped("") == "")
        #expect(SigningKeyFormat.grouped("0123456789ab") == "0123 4567 89ab")
        let hex = SigningKeyFormat.hex(Data(0..<32))
        let groups = SigningKeyFormat.grouped(hex).split(separator: " ")
        #expect(groups.count == 16 && groups.allSatisfy { $0.count == 4 })
        #expect(groups.joined() == hex)
    }

    @Test func generatedKeyIsStoredAndSigns() throws {
        let store = InMemorySecretStore()
        let key = KeychainSigningKey(store: store)
        #expect(key.publicKey() == nil)

        let publicKey = try #require(key.generatePublicKey())
        #expect(publicKey.count == 32)
        #expect(key.publicKey() == publicKey)
        #expect(store.data(for: "commandSigningKey")?.count == 32)

        // A second instance over the same store reads the same key.
        let again = KeychainSigningKey(store: store)
        #expect(again.publicKey() == publicKey)
        let message = Data("hello".utf8)
        let signature = try again.sign(message)
        #expect(try Curve25519.Signing.PublicKey(rawRepresentation: publicKey).isValidSignature(signature, for: message))
    }

    @Test func regeneratingReplacesTheKey() throws {
        let key = KeychainSigningKey(store: InMemorySecretStore())
        let first = try #require(key.generatePublicKey())
        let second = try #require(key.generatePublicKey())
        #expect(first != second)
        #expect(key.publicKey() == second)
        let message = Data("x".utf8)
        let signature = try key.sign(message)
        #expect(try Curve25519.Signing.PublicKey(rawRepresentation: second).isValidSignature(signature, for: message))
        #expect(try !Curve25519.Signing.PublicKey(rawRepresentation: first).isValidSignature(signature, for: message))
    }

    @Test func aKeyThatCouldNotBeSavedIsNotReturned() {
        let empty = KeychainSigningKey(store: RefusingSecretStore())
        #expect(empty.generatePublicKey() == nil)
        #expect(empty.publicKey() == nil)

        let old = Curve25519.Signing.PrivateKey()
        let replacing = KeychainSigningKey(store: RefusingSecretStore(kept: old.rawRepresentation))
        #expect(replacing.generatePublicKey() == nil)
        #expect(replacing.publicKey() == old.publicKey.rawRepresentation)
    }

    @Test func signingWithoutAKeyThrows() {
        let store = InMemorySecretStore()
        let key = KeychainSigningKey(store: store)
        #expect(throws: RelayError.noSigningKey) { try key.sign(Data()) }
        store.set(Data([1, 2, 3]), for: "commandSigningKey")
        #expect(throws: RelayError.noSigningKey) { try key.sign(Data()) }
    }

    @Test func secretStoreSetAndDelete() {
        let store = InMemorySecretStore()
        store.set(Data([1]), for: "a")
        #expect(store.data(for: "a") == Data([1]))
        store.set(Data([2]), for: "a")
        #expect(store.data(for: "a") == Data([2]))
        store.set(nil, for: "a")
        #expect(store.data(for: "a") == nil)
    }
}

@Suite(.timeLimit(.minutes(1)))
struct CommandCounterTests {
    private let defaults = TemporaryDefaults()

    private func makeCounter(_ clock: WallClock) -> CommandCounter {
        CommandCounter(suiteName: defaults.suiteName, now: { clock.date })
    }

    @Test func followsTheClockAndNeverRepeats() {
        let clock = WallClock(Date(timeIntervalSince1970: 1_000))
        let counter = makeCounter(clock)
        #expect(counter.last == nil)
        #expect(counter.next() == 1_000_000)
        #expect(counter.next() == 1_000_001, "same millisecond")
        #expect(counter.next() == 1_000_002)
        clock.advance(by: 1_000)
        #expect(counter.next() == 2_000_000)
        clock.advance(by: -1_500) // the clock went backwards
        #expect(counter.next() == 2_000_001)
        #expect(counter.last == 2_000_001)
    }

    @Test func survivesANewInstance() {
        let clock = WallClock(Date(timeIntervalSince1970: 5))
        #expect(makeCounter(clock).next() == 5_000)
        #expect(makeCounter(clock).next() == 5_001)
    }

    @Test func concurrentCallsAreAllDifferent() async {
        let clock = WallClock(Date(timeIntervalSince1970: 0.042))
        let counter = makeCounter(clock)
        let values = await withTaskGroup(of: UInt64.self) { group in
            for _ in 0..<200 { group.addTask { counter.next() } }
            return await group.reduce(into: [UInt64]()) { $0.append($1) }
        }
        #expect(Set(values).count == 200)
        #expect(values.max() == 42 + 199)
    }
}
