import MapKit

extension MKCoordinateRegion {
    /// The province the car is in: what a map shows when it has no closer place to show.
    static let novaScotia = MKCoordinateRegion(
        center: CLLocationCoordinate2D(latitude: 45.1, longitude: -63.0),
        span: MKCoordinateSpan(latitudeDelta: 5.2, longitudeDelta: 8)
    )
}
