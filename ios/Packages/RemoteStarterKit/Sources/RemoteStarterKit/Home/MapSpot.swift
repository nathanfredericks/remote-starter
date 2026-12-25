import Foundation

/// Where the Home map shows the car. Without one the map has no car and Show car has nowhere to go.
public struct MapSpot: Sendable, Equatable {
    public var coordinate: Coordinate
    public var accuracyMeters: Double?
    /// When the fix was observed, for the spoken age. Nil for the spot a moving car left.
    public var observedAt: Date?
    /// Stale fixes and the spot a moving car left are grey.
    public var isGrey: Bool

    /// The label on the map. The car may have left a grey spot, so there it isn't called the car.
    public var title: String { isGrey ? LocationCopy.lastKnownLocation : LocationCopy.marker }

    /// The fix, or where the car was before it left.
    public static func make(_ location: LocationReport, _ departure: Departure?) -> MapSpot? {
        switch location {
        case .parkedFix(let fix): MapSpot(coordinate: fix.coordinate, accuracyMeters: fix.accuracyMeters, observedAt: fix.observedAt, isGrey: false)
        case .staleGarageFix(let fix): MapSpot(coordinate: fix.coordinate, accuracyMeters: fix.accuracyMeters, observedAt: fix.observedAt, isGrey: true)
        case .movingHidden: departure.map { MapSpot(coordinate: $0.coordinate, isGrey: true) }
        case .unknown: nil
        }
    }
}
