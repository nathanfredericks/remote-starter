import CryptoKit
import Foundation

/// One file from the picker: its name and contents.
public struct FirmwareFile: Sendable, Hashable {
    public var name: String
    public var data: Data

    public init(name: String, data: Data) {
        self.name = name
        self.data = data
    }

    /// True when this file is the manifest rather than the image: its extension is `.json`, or its contents
    /// parse as a JSON object. An ESP32 image starts with 0xE9 and never parses as JSON, so which of the
    /// two picked files is which never depends on the order they were picked in.
    var isManifest: Bool {
        if (name as NSString).pathExtension.lowercased() == "json" { return true }
        return (try? JSONSerialization.jsonObject(with: data)) is [String: Any]
    }
}

/// The manifest file written by `rstart-ble-ota sign-manifest`, read exactly as that tool writes it:
/// `{"firmware_version": u32, "image_size": u32, "sha256_hex": "<64 hex>", "signature_hex": "<128 hex>"}`.
struct FirmwareManifestFile: Decodable, Sendable {
    var firmwareVersion: UInt32
    var imageSize: UInt32
    var sha256Hex: String
    var signatureHex: String

    enum CodingKeys: String, CodingKey {
        case firmwareVersion = "firmware_version"
        case imageSize = "image_size"
        case sha256Hex = "sha256_hex"
        case signatureHex = "signature_hex"
    }

    /// The decoded manifest, or nil when the JSON is malformed or the hash or signature has the wrong length.
    static func decode(_ data: Data) -> FirmwareManifest? {
        guard let file = try? JSONDecoder().decode(FirmwareManifestFile.self, from: data),
              let sha256 = CommandEncoding.bytes(hex: file.sha256Hex), sha256.count == 32,
              let signature = CommandEncoding.bytes(hex: file.signatureHex), signature.count == CommandEncoding.signatureLength
        else { return nil }
        return FirmwareManifest(
            version: FirmwareVersion(wireValue: file.firmwareVersion),
            sizeBytes: Int(file.imageSize),
            sha256: sha256,
            signature: signature
        )
    }
}

/// A firmware image the user picked together with its signed manifest.
public struct FirmwareImage: Sendable, Hashable {
    public var manifest: FirmwareManifest
    public var data: Data

    public enum ReadError: Error, Sendable, Hashable {
        /// No image among the picked files, or the image is too small to be one.
        case notAFirmwareFile
        case tooLarge
        /// Only an image was picked.
        case noManifest
        /// More than one image or more than one manifest was picked.
        case tooManyFiles
        /// The manifest isn't the JSON `rstart-ble-ota sign-manifest` writes, or its hash or signature has the wrong length.
        case manifestUnreadable
        /// The manifest's `image_size` isn't the image's byte count.
        case sizeMismatch
        /// The manifest's `sha256_hex` isn't the image's SHA-256.
        case hashMismatch
    }

    /// A smaller file can't be firmware.
    public static let minimumBytes = 1_024
    /// The size of one of the car's two firmware slots (`partitions.csv`).
    public static let maximumBytes = 0x180000

    public init(manifest: FirmwareManifest, data: Data) {
        self.manifest = manifest
        self.data = data
    }

    /// Reads the image and its manifest from the picked files, in any order. The version shown and sent is the
    /// manifest's `firmware_version`; the file names are never read for it.
    public static func read(_ files: [FirmwareFile]) throws(ReadError) -> FirmwareImage {
        let manifests = files.filter(\.isManifest)
        let images = files.filter { !$0.isManifest }
        guard let image = images.first else { throw .notAFirmwareFile }
        guard images.count == 1, manifests.count <= 1 else { throw .tooManyFiles }
        let data = image.data
        guard data.count >= minimumBytes else { throw .notAFirmwareFile }
        guard data.count <= maximumBytes else { throw .tooLarge }
        guard let manifestFile = manifests.first else { throw .noManifest }
        guard let manifest = FirmwareManifestFile.decode(manifestFile.data) else { throw .manifestUnreadable }
        guard manifest.sizeBytes == data.count else { throw .sizeMismatch }
        guard manifest.sha256 == Data(SHA256.hash(data: data)) else { throw .hashMismatch }
        return FirmwareImage(manifest: manifest, data: data)
    }
}

extension FirmwareImage.ReadError {
    public var message: Message {
        switch self {
        case .notAFirmwareFile: Message(FirmwareCopy.notAFirmwareFile)
        case .tooLarge: Message(FirmwareCopy.fileTooLarge)
        case .noManifest, .tooManyFiles: Message(FirmwareCopy.chooseImageAndManifest)
        case .manifestUnreadable: Message(FirmwareCopy.manifestUnreadable)
        case .sizeMismatch: Message(FirmwareCopy.manifestSizeMismatch)
        case .hashMismatch: Message(FirmwareCopy.manifestHashMismatch)
        }
    }
}
