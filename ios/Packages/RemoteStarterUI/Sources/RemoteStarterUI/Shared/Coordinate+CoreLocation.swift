import CoreLocation
import RemoteStarterKit

extension Coordinate {
    nonisolated var clCoordinate: CLLocationCoordinate2D {
        CLLocationCoordinate2D(latitude: latitude, longitude: longitude)
    }

    nonisolated var clLocation: CLLocation { CLLocation(latitude: latitude, longitude: longitude) }
}
