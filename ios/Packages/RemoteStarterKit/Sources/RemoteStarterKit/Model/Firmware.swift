import Foundation

/// A firmware version. The wire format is a single `u32`; this packs `major << 16 | minor << 8 | patch`,
/// with major taking the top 16 bits (0 to 65535) and minor and patch 8 bits each, so every `u32` the
/// car sends round-trips (the firmware's plain `FIRMWARE_VERSION = 1` reads as 0.0.1).
public struct FirmwareVersion: Sendable, Hashable, Comparable, Codable, CustomStringConvertible {
    public var major: Int
    public var minor: Int
    public var patch: Int

    public init(_ major: Int, _ minor: Int, _ patch: Int) {
        self.major = major
        self.minor = minor
        self.patch = patch
    }

    public init(wireValue: UInt32) {
        self.init(Int(wireValue >> 16), Int(wireValue >> 8) & 0xFF, Int(wireValue) & 0xFF)
    }

    /// The packed `u32`. Each part is clamped to its field (major 0 to 65535, minor and patch 0 to 255).
    public var wireValue: UInt32 {
        let major = UInt32(min(max(major, 0), 0xFFFF))
        let minor = UInt32(min(max(minor, 0), 0xFF))
        let patch = UInt32(min(max(patch, 0), 0xFF))
        return major << 16 | minor << 8 | patch
    }

    /// Parses "1.3.0".
    public init?(string: String) {
        let parts = string.split(separator: ".").compactMap { Int($0) }
        guard parts.count == 3, string.split(separator: ".").count == 3 else { return nil }
        self.init(parts[0], parts[1], parts[2])
    }

    public var description: String { "\(major).\(minor).\(patch)" }

    public static func < (lhs: FirmwareVersion, rhs: FirmwareVersion) -> Bool {
        (lhs.major, lhs.minor, lhs.patch) < (rhs.major, rhs.minor, rhs.patch)
    }
}

/// Mirrors `rstart_proto::OtaManifest`.
public struct FirmwareManifest: Sendable, Hashable, Codable {
    public var version: FirmwareVersion
    public var sizeBytes: Int
    public var sha256: Data
    /// The 64-byte Ed25519 signature over the manifest, made offline with the firmware signing key.
    /// The car refuses an install without a valid one.
    public var signature: Data

    /// `signature` comes from the manifest file picked with the image (see `FirmwareImage.read`).
    public init(version: FirmwareVersion, sizeBytes: Int, sha256: Data, signature: Data) {
        self.version = version
        self.sizeBytes = sizeBytes
        self.sha256 = sha256
        self.signature = signature
    }

    /// First eight hex digits of the SHA-256, for the manifest summary.
    public var sha256Prefix: String {
        SigningKeyFormat.hex(sha256.prefix(4))
    }
}

/// Install progress, reported by the service so the Firmware screen can show each stage.
public enum FirmwareProgress: Sendable, Hashable {
    case uploadingToRelay
    /// The relay has the file, and the car is asked to begin.
    case waitingForCar
    /// nil when the percentage is unknown (the relay doesn't report one); the screen shows a spinner.
    case carDownloading(percent: Int?)
    case restarting
    case completed(FirmwareVersion)
    /// nil when the version the car went back to is unknown (the relay doesn't report the installed version).
    case rolledBack(to: FirmwareVersion?)
    /// The download or its check failed, so the car never left its old firmware.
    case notInstalled

    /// The update is over, whether or not it worked.
    var isFinished: Bool {
        switch self {
        case .completed, .rolledBack, .notInstalled: true
        case .uploadingToRelay, .waitingForCar, .carDownloading, .restarting: false
        }
    }
}
