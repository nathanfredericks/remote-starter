import Foundation

public enum DistanceQuality: String, Codable, Sendable {
    case legacy, odometer, estimated, incomplete, unavailable
}

public struct DistanceSample: Sendable, Identifiable, Hashable, Codable {
    public let id: UInt32
    public let start: Date
    public let metres: Int
    public let quality: DistanceQuality
    public var distanceText: String { Formatting.distance(km: Double(metres) / 1000, quality: quality) }

    public init(id: UInt32, start: Date, metres: Int, quality: DistanceQuality) {
        self.id = id
        self.start = start
        self.metres = metres
        self.quality = quality
    }
}

enum DistanceHistoryUnavailable: Error { case unsupportedRelay }
