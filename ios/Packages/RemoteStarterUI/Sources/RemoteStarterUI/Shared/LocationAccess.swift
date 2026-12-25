import CoreLocation
import RemoteStarterKit
import MapKit
import Observation

/// Whether the app may use the user's location, and the one place it asks.
/// The user's location only shows on the map and times the walk to the car, so When In Use is all it needs.
@Observable
public final class LocationAccess: NSObject, CLLocationManagerDelegate {
    /// When In Use or Always. False while undecided, denied or restricted.
    public private(set) var isAuthorized: Bool
    /// Always. The walk-away reminder needs it, so the app can tell when you leave the car with it in your pocket.
    public private(set) var isAlways: Bool

    @ObservationIgnored private let manager = CLLocationManager()
    @ObservationIgnored private var session: CLServiceSession?
    @ObservationIgnored private var alwaysSession: CLServiceSession?
    @ObservationIgnored private var usesAlways = false

    public override init() {
        isAuthorized = Self.isAuthorized(manager.authorizationStatus)
        isAlways = manager.authorizationStatus == .authorizedAlways
        super.init()
        manager.delegate = self
    }

    /// Asks for When In Use the first time. Later calls do nothing. Home calls this when it appears.
    public func requestIfNeeded() {
        guard session == nil else { return }
        // A service session declares the need, and the system shows the prompt while the status is undecided.
        session = CLServiceSession(authorization: .whenInUse)
    }

    /// Asks for Always. Only the walk-away reminder needs it, so its setting calls this.
    public func requestAlways() {
        guard alwaysSession == nil else { return }
        alwaysSession = CLServiceSession(authorization: .always)
    }

    /// Uses Always as soon as the app has it, without asking. A session ends with the app, so each launch with the walk-away
    /// reminder on calls this, also one in the background.
    public func useAlwaysIfAllowed() {
        usesAlways = true
        if isAlways { requestAlways() }
    }

    nonisolated static func isAuthorized(_ status: CLAuthorizationStatus) -> Bool {
        status == .authorizedWhenInUse || status == .authorizedAlways
    }

    public nonisolated func locationManagerDidChangeAuthorization(_ manager: CLLocationManager) {
        let status = manager.authorizationStatus
        Task { @MainActor in
            isAuthorized = Self.isAuthorized(status)
            isAlways = status == .authorizedAlways
            if usesAlways { useAlwaysIfAllowed() }
        }
    }
}

/// How long it takes to walk from where the user is to the car, from Apple Maps.
/// Never asks for permission. Without When In Use or Always it answers nil, and the button reads "Directions".
public struct LiveWalkingTimeProvider: WalkingTimeProvider {
    public init() {}

    public func walkingTime(to coordinate: Coordinate) async -> TimeInterval? {
        guard LocationAccess.isAuthorized(CLLocationManager().authorizationStatus) else { return nil }
        let request = MKDirections.Request()
        request.source = MKMapItem.forCurrentLocation()
        request.destination = MKMapItem(
            location: CLLocation(latitude: coordinate.latitude, longitude: coordinate.longitude), address: nil
        )
        request.transportType = .walking
        do {
            return try await MKDirections(request: request).calculateETA().expectedTravelTime
        } catch {
            return nil
        }
    }
}
