import Foundation

/// Turns a `VehicleCommand` into the bytes the car checks, following `rstart_proto::auth` and `rstart_proto::wire`.
///
/// body = device id (8) + challenge nonce (16) + counter (u64 little endian) + command tag + arguments.
/// The signed message is `"RSTART-CMD-V1"` + body, and the wire form is body + the 64-byte Ed25519 signature.
/// Every number is little endian.
enum CommandEncoding {
    /// Domain separator in front of every signed command (`CMD_DOMAIN_SEPARATOR`).
    static let domainSeparator = Data("RSTART-CMD-V1".utf8)

    static let deviceIDLength = 8
    static let nonceLength = 16
    static let signatureLength = 64

    /// The unsigned command body. Throws `RelayError.invalidConfiguration` for a device id that is not 8 bytes,
    /// a nonce that is not 16 bytes, a run time that does not fit `u16` seconds, or a firmware manifest without
    /// a 32-byte hash and a 64-byte signature.
    static func body(deviceID: Data, nonce: Data, counter: UInt64, command: VehicleCommand) throws -> Data {
        guard deviceID.count == deviceIDLength, nonce.count == nonceLength else {
            throw RelayError.invalidConfiguration
        }
        var out = Data()
        out.append(deviceID)
        out.append(nonce)
        out.appendLittleEndian(counter)
        try out.append(commandBytes(command))
        return out
    }

    /// The bytes the phone signs: the domain separator followed by the body.
    static func signingMessage(body: Data) -> Data {
        domainSeparator + body
    }

    /// The bytes sent to the relay: the body followed by its signature.
    static func wire(body: Data, signature: Data) -> Data {
        body + signature
    }

    /// The tag and arguments of one command (`write_command`).
    static func commandBytes(_ command: VehicleCommand) throws -> Data {
        var out = Data()
        switch command {
        case .start(let minutes):
            out.append(0)
            out.appendLittleEndian(try seconds(minutes))
        case .stop: out.append(1)
        case .lock: out.append(2)
        case .unlock: out.append(3)
        case .requestStatus: out.append(4)
        case .otaBegin(let manifest):
            out.append(5)
            try out.append(manifestBytes(manifest))
        case .otaAbort: out.append(6)
        case .panicPress: out.append(7)
        case .trunkRelease: out.append(9)
        // Tag 10 (the old rear defrost) is reserved and never sent.
        case .enableBleOta: out.append(11)
        case .extendRun(let minutes):
            out.append(12)
            out.appendLittleEndian(try seconds(minutes))
        }
        return out
    }

    /// `write_ota_manifest`: version u32, size u32, SHA-256 (32), signature (64).
    private static func manifestBytes(_ manifest: FirmwareManifest) throws -> Data {
        // Typed as optional so this reads the same whether the manifest's signature is optional or not.
        let signature: Data? = manifest.signature
        guard manifest.sha256.count == 32,
              let signature, signature.count == signatureLength,
              let size = UInt32(exactly: manifest.sizeBytes)
        else { throw RelayError.invalidConfiguration }
        var out = Data()
        out.appendLittleEndian(manifest.version.wireValue)
        out.appendLittleEndian(size)
        out.append(manifest.sha256)
        out.append(signature)
        return out
    }

    /// Minutes as `u16` seconds. Throws instead of trapping when the value is negative or too large.
    private static func seconds(_ minutes: Int) throws -> UInt16 {
        let (product, overflow) = minutes.multipliedReportingOverflow(by: 60)
        guard !overflow, let value = UInt16(exactly: product) else { throw RelayError.invalidConfiguration }
        return value
    }

    /// Parses hex digits (either case, no separators) into bytes. nil for an odd length or a non-hex digit.
    static func bytes(hex: String) -> Data? {
        let digits = Array(hex.utf8)
        guard digits.count.isMultiple(of: 2) else { return nil }
        var out = Data(capacity: digits.count / 2)
        var index = 0
        while index < digits.count {
            guard let high = nibble(digits[index]), let low = nibble(digits[index + 1]) else { return nil }
            out.append(high << 4 | low)
            index += 2
        }
        return out
    }

    private static func nibble(_ digit: UInt8) -> UInt8? {
        switch digit {
        case UInt8(ascii: "0")...UInt8(ascii: "9"): digit - UInt8(ascii: "0")
        case UInt8(ascii: "a")...UInt8(ascii: "f"): digit - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A")...UInt8(ascii: "F"): digit - UInt8(ascii: "A") + 10
        default: nil
        }
    }
}

extension Data {
    fileprivate mutating func appendLittleEndian<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.littleEndian) { append(contentsOf: $0) }
    }
}
