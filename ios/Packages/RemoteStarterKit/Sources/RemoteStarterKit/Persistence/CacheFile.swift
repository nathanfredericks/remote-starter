import CryptoKit
import Foundation

extension RelayEndpoint {
    /// Different for each relay address, device and token, so a new pairing never shows an old one's lists.
    var cacheScope: String {
        let setup = [baseURL.absoluteString, deviceID, token].joined(separator: "\n")
        return SigningKeyFormat.hex(Data(SHA256.hash(data: Data(setup.utf8))))
    }
}

/// Reads and writes the lists that the relay sent last. A file that is missing or unreadable is the same as no cache.
enum CacheFile {
    static func url(_ name: String, scope: String, in directory: URL) -> URL {
        directory.appending(path: "\(name)-\(scope).json")
    }

    static func read<Value: Decodable>(_ url: URL) -> Value? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(Value.self, from: data)
    }

    static func save(_ value: some Encodable, to url: URL) {
        try? JSONEncoder().encode(value).write(to: url, options: [.atomic, .completeFileProtection])
    }

    /// Deletes the lists of every relay, car and token the app has had. The trips among them say where the car has been.
    static func removeAll(in directory: URL) {
        let files = try? FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        for file in files ?? [] where file.pathExtension == "json" {
            let name = file.lastPathComponent
            guard name.hasPrefix("\(FuelCache.name)-") || name.hasPrefix("\(DistanceCache.name)-") else { continue }
            try? FileManager.default.removeItem(at: file)
        }
    }
}
