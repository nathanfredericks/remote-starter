import Foundation

/// A WGS84 coordinate. Kept free of CoreLocation so RemoteStarterKit builds on any host.
public struct Coordinate: Sendable, Hashable, Codable {
    public var latitude: Double
    public var longitude: Double

    public init(latitude: Double, longitude: Double) {
        self.latitude = latitude
        self.longitude = longitude
    }

    /// Metres to `other`, treating the ground as flat, which is right to well under 1% within a city.
    func distance(to other: Coordinate) -> Double {
        let metresPerDegree = 111_320.0
        let north = (other.latitude - latitude) * metresPerDegree
        let east = (other.longitude - longitude) * metresPerDegree * cos(latitude * .pi / 180)
        return (north * north + east * east).squareRoot()
    }

    /// Decodes the wire representation (degrees multiplied by 10^7).
    public init(latE7: Int32, lonE7: Int32) {
        self.init(latitude: Double(latE7) / 1e7, longitude: Double(lonE7) / 1e7)
    }
}

/// A GPS fix reported by the car, with a real observation date.
public struct Fix: Sendable, Hashable {
    public var coordinate: Coordinate
    public var accuracyMeters: Double
    public var observedAt: Date

    public init(coordinate: Coordinate, accuracyMeters: Double, observedAt: Date) {
        self.coordinate = coordinate
        self.accuracyMeters = accuracyMeters
        self.observedAt = observedAt
    }
}

/// Mirrors `rstart_proto::LocationReport`. `age_min` is decoded into `Fix.observedAt`.
public enum LocationReport: Sendable, Hashable {
    case movingHidden
    case parkedFix(Fix)
    case staleGarageFix(Fix)
    case unknown

    public var fix: Fix? {
        switch self {
        case .parkedFix(let fix), .staleGarageFix(let fix): fix
        case .movingHidden, .unknown: nil
        }
    }
}
