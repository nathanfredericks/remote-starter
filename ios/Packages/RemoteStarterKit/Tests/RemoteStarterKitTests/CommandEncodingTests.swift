import CryptoKit
import Foundation
import Testing
@testable import RemoteStarterKit

private let deviceID = CommandEncoding.bytes(hex: "0102030405060708")!
private let nonce = Data(0..<16)
private let counter: UInt64 = 0x0102_0304_0506_0708
/// device id + nonce + counter (little endian), the prefix of every body below.
private let headerHex = "0102030405060708" + "000102030405060708090a0b0c0d0e0f" + "0807060504030201"

private let manifest = FirmwareManifest(
    version: FirmwareVersion(wireValue: 0x0001_0300),
    sizeBytes: 123_456,
    sha256: Data(0..<32),
    signature: Data(64..<128)
)

/// Every command with the arguments the relay's golden file uses, by the name the relay gives it.
private let commandsByName: [String: VehicleCommand] = [
    "start": .start(runMinutes: 15),
    "stop": .stop,
    "lock": .lock,
    "unlock": .unlock,
    "requeststatus": .requestStatus,
    "otabegin": .otaBegin(manifest),
    "otaabort": .otaAbort,
    "panicpress": .panicPress,
    "trunkrelease": .trunkRelease,
    "enablebleota": .enableBleOta,
    "extendrun": .extendRun(minutes: 5),
]

/// "OtaBegin", "ota_begin" and "otaBegin" all become "otabegin".
private func normalized(_ name: String) -> String {
    name.lowercased().filter { $0.isLetter }
}

private func hex(_ data: Data) -> String { SigningKeyFormat.hex(data) }

private func body(_ command: VehicleCommand) throws -> Data {
    try CommandEncoding.body(deviceID: deviceID, nonce: nonce, counter: counter, command: command)
}

struct CommandEncodingTests {
    /// Expected bytes worked out by hand from `write_auth_command` and `write_command` in rstart-proto.
    @Test(arguments: [
        ("start", "008403"), // 900 s = 0x0384
        ("stop", "01"),
        ("lock", "02"),
        ("unlock", "03"),
        ("requeststatus", "04"),
        ("otaabort", "06"),
        ("panicpress", "07"),
        ("trunkrelease", "09"),
        ("enablebleota", "0b"),
        ("extendrun", "0c2c01"), // 300 s = 0x012c
    ])
    func bodyMatchesTheRustLayout(name: String, commandHex: String) throws {
        let command = try #require(commandsByName[name])
        #expect(hex(try body(command)) == headerHex + commandHex)
    }

    @Test func otaBeginCarriesTheWholeManifest() throws {
        let expected = headerHex
            + "05"
            + "00030100" // version 0x00010300
            + "40e20100" // 123456 bytes
            + hex(Data(0..<32))
            + hex(Data(64..<128))
        #expect(hex(try body(.otaBegin(manifest))) == expected)
    }

    @Test func signingMessageIsTheDomainSeparatorThenTheBody() throws {
        let body = try body(.lock)
        let message = CommandEncoding.signingMessage(body: body)
        #expect(message == Data("RSTART-CMD-V1".utf8) + body)
        #expect(hex(message) == "5253544152542d434d442d5631" + headerHex + "02")
    }

    @Test func wireIsTheBodyThenTheSignature() throws {
        let body = try body(.start(runMinutes: 10))
        let signature = Data(repeating: 0xAB, count: 64)
        let wire = CommandEncoding.wire(body: body, signature: signature)
        #expect(wire.count == body.count + 64)
        #expect(wire.prefix(body.count) == body)
        #expect(wire.suffix(64) == signature)
    }

    @Test func signatureFromTheStoredKeyVerifies() throws {
        let key = KeychainSigningKey(store: InMemorySecretStore())
        let publicKey = try Curve25519.Signing.PublicKey(rawRepresentation: #require(key.generatePublicKey()))
        let body = try body(.unlock)
        let message = CommandEncoding.signingMessage(body: body)
        let signature = try key.sign(message)
        #expect(signature.count == 64)
        #expect(publicKey.isValidSignature(signature, for: message))
        #expect(!publicKey.isValidSignature(signature, for: body), "the domain separator is part of what is signed")
        #expect(CommandEncoding.wire(body: body, signature: signature).count == body.count + 64)
    }

    @Test func badLengthsAndValuesThrow() {
        #expect(throws: RelayError.invalidConfiguration) {
            try CommandEncoding.body(deviceID: Data(count: 7), nonce: nonce, counter: 1, command: .lock)
        }
        #expect(throws: RelayError.invalidConfiguration) {
            try CommandEncoding.body(deviceID: deviceID, nonce: Data(count: 15), counter: 1, command: .lock)
        }
        // 1093 minutes is 65580 s, past u16. Negative minutes and an overflowing multiply must throw, not trap.
        for minutes in [1093, -1, Int.max] {
            #expect(throws: RelayError.invalidConfiguration) { try body(.start(runMinutes: minutes)) }
            #expect(throws: RelayError.invalidConfiguration) { try body(.extendRun(minutes: minutes)) }
        }
        #expect(throws: Never.self) { try body(.start(runMinutes: 1092)) } // 65520 s still fits

        var shortHash = manifest
        shortHash.sha256 = Data(count: 31)
        var shortSignature = manifest
        shortSignature.signature = Data(count: 63)
        var tooBig = manifest
        tooBig.sizeBytes = Int(UInt32.max) + 1
        for bad in [shortHash, shortSignature, tooBig] {
            #expect(throws: RelayError.invalidConfiguration) { try body(.otaBegin(bad)) }
        }
    }

    @Test func hexParsing() {
        #expect(CommandEncoding.bytes(hex: "00ffA0") == Data([0x00, 0xFF, 0xA0]))
        #expect(CommandEncoding.bytes(hex: "") == Data())
        #expect(CommandEncoding.bytes(hex: "abc") == nil)
        #expect(CommandEncoding.bytes(hex: "zz") == nil)
    }
}

// MARK: - Golden file from the relay

/// `crates/relay-server/tests/fixtures/command_wire.json`, written by the relay's tests from rstart-proto itself.
private let goldenURL = URL(filePath: #filePath)
    .deletingLastPathComponent() // RemoteStarterKitTests
    .deletingLastPathComponent() // Tests
    .deletingLastPathComponent() // RemoteStarterKit
    .deletingLastPathComponent() // Packages
    .deletingLastPathComponent() // ios
    .deletingLastPathComponent() // repository root
    .appending(path: "crates/relay-server/tests/fixtures/command_wire.json")

private func golden() throws -> [String: Any] {
    try #require(JSONSerialization.jsonObject(with: Data(contentsOf: goldenURL)) as? [String: Any])
}

private func bytes(_ object: [String: Any], _ key: String) throws -> Data {
    let text = try #require(object[key] as? String, "missing \(key)")
    return try #require(CommandEncoding.bytes(hex: text), "\(key) is not hex")
}

struct CommandEncodingGoldenTests {
    @Test func everyCommandMatchesTheRelay() throws {
        let entries = try #require(golden()["commands"] as? [[String: Any]])
        let names = try entries.map { try #require($0["name"] as? String) }
        #expect(Set(names.map(normalized)) == Set(commandsByName.keys), "the file covers exactly the 11 commands")
        for entry in entries {
            let name = try #require(entry["name"] as? String)
            let command = try #require(commandsByName[normalized(name)], "unknown command \(name)")
            let body = try body(command)
            #expect(hex(body) == hex(try bytes(entry, "wire_body_hex")), "\(name) body")
            #expect(hex(CommandEncoding.signingMessage(body: body)) == hex(try bytes(entry, "signing_preimage_hex")), "\(name) preimage")
        }
    }

    /// CryptoKit signs with a random nonce, so the signature cannot be compared byte for byte. Instead: the public key
    /// from the same seed matches, the signed body matches ours, and the relay's signature verifies here.
    @Test func signedExampleVerifiesWithCryptoKit() throws {
        let file = try golden()
        let example = try #require(
            file.values.compactMap { $0 as? [String: Any] }.first { $0["wire_hex"] != nil } ?? (file["wire_hex"] != nil ? file : nil),
            "no object with wire_hex"
        )
        let seed = Data(repeating: 0x5A, count: 32)
        let publicKey = try Curve25519.Signing.PrivateKey(rawRepresentation: seed).publicKey
        #expect(hex(publicKey.rawRepresentation) == hex(try bytes(example, "public_key_hex")))

        let wire = try bytes(example, "wire_hex")
        let body = wire.dropLast(64)
        let signature = wire.suffix(64)
        #expect(body.prefix(32) == (try self.body(.lock)).prefix(32), "same device id, nonce and counter")
        #expect(body.last == 2, "Lock")
        #expect(publicKey.isValidSignature(signature, for: CommandEncoding.signingMessage(body: Data(body))))
    }

    private func body(_ command: VehicleCommand) throws -> Data {
        try CommandEncoding.body(deviceID: deviceID, nonce: nonce, counter: counter, command: command)
    }
}
