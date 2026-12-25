import Foundation

struct DistanceCache: Codable, Sendable {
    let samples: [DistanceSample]
    let updatedAt: Date

    static let name = "distance"
}
