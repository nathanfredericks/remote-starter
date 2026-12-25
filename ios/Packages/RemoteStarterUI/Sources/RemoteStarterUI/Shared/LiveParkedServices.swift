import CoreLocation
import RemoteStarterKit
import MapKit
import Synchronization

/// Watches a circle around the parked car with `CLMonitor`, and yields each time you walk out of it.
/// It needs Always authorization, which the walk-away setting asks for.
///
/// iOS launches the app in the background when you leave the circle. The circle, and whether you were seen inside it, are
/// saved, so that new launch knows the exit is real.
public final class CLMonitorParkedGeofence: ParkedGeofence {
    private struct Circle: Codable {
        var center: Coordinate
        var radiusM: Double
        var isInside: Bool
    }

    private actor Watcher {
        private static let circleKey = "parkedCircle"
        private static let conditionID = "parked"
        /// The car's fix can move this much between two reports from the same spot.
        private static let sameSpotMetres = 30.0

        private let onExit: @Sendable (Coordinate) -> Void
        /// One monitor per name, or the behaviour is undefined, so every caller waits for the same one.
        private var opening: Task<CLMonitor, Never>?

        init(onExit: @escaping @Sendable (Coordinate) -> Void) { self.onExit = onExit }

        private var circle: Circle? {
            get { UserDefaults.standard.data(forKey: Self.circleKey).flatMap { try? JSONDecoder().decode(Circle.self, from: $0) } }
            set { UserDefaults.standard.set(try? newValue.map { try JSONEncoder().encode($0) }, forKey: Self.circleKey) }
        }

        /// Goes on with a circle from an earlier launch.
        func resume() async {
            guard circle != nil else { return }
            _ = await monitor()
        }

        func arm(around center: Coordinate, radiusM: Double) async {
            let monitor = await monitor()
            if let current = circle, current.radiusM == radiusM,
               current.center.clLocation.distance(from: center.clLocation) < Self.sameSpotMetres,
               await monitor.record(for: Self.conditionID) != nil {
                return
            }
            await monitor.remove(Self.conditionID)
            circle = Circle(center: center, radiusM: radiusM, isInside: false)
            let condition = CLMonitor.CircularGeographicCondition(center: center.clCoordinate, radius: radiusM)
            // Someone else may have parked it, so nothing is assumed: Core Location says whether the user is inside.
            await monitor.add(condition, identifier: Self.conditionID, assuming: .unknown)
        }

        func disarm() async {
            guard circle != nil else { return }
            circle = nil
            await monitor().remove(Self.conditionID)
        }

        private func monitor() async -> CLMonitor {
            if let opening { return await opening.value }
            let opening = Task { await CLMonitor("parkedCar") }
            self.opening = opening
            let monitor = await opening.value
            Task { [weak self] in
                do {
                    for try await event in await monitor.events where event.identifier == Self.conditionID {
                        await self?.handle(event.state)
                    }
                } catch {}
            }
            return monitor
        }

        /// Only going from inside to outside counts. Removing the circle, or not knowing, is neither.
        private func handle(_ state: CLMonitor.Event.State) {
            guard var current = circle, state == .satisfied || state == .unsatisfied else { return }
            let left = current.isInside && state == .unsatisfied
            current.isInside = state == .satisfied
            circle = current
            if left { onExit(current.center) }
        }
    }

    private let watcher: Watcher
    private let listeners: Listeners

    /// The streams handed out by `exits()`.
    private final class Listeners: Sendable {
        let continuations = Mutex<[UUID: AsyncStream<Coordinate>.Continuation]>([:])
        func emit(_ center: Coordinate) { for continuation in continuations.withLock({ Array($0.values) }) { continuation.yield(center) } }
    }

    public init() {
        let listeners = Listeners()
        self.listeners = listeners
        watcher = Watcher { listeners.emit($0) }
    }

    public func arm(around coordinate: Coordinate, radiusM: Double) async {
        await watcher.arm(around: coordinate, radiusM: radiusM)
    }

    public func disarm() async {
        await watcher.disarm()
    }

    public func exits() -> AsyncStream<Coordinate> {
        let id = UUID()
        let (stream, continuation) = AsyncStream<Coordinate>.makeStream()
        let listeners = listeners
        listeners.continuations.withLock { $0[id] = continuation }
        continuation.onTermination = { _ in
            listeners.continuations.withLock { _ = $0.removeValue(forKey: id) }
        }
        Task { [watcher] in await watcher.resume() }
        return stream
    }
}

/// The gas station nearest a fill-up: MapKit's gas stations within 150 m, nearest first.
public struct MapKitGasStationLookup: GasStationLookup {
    public init() {}

    public func nearestStation(to coordinate: Coordinate) async -> GasStation? {
        let request = MKLocalPointsOfInterestRequest(center: coordinate.clCoordinate, radius: 150)
        request.pointOfInterestFilter = MKPointOfInterestFilter(including: [.gasStation])
        guard let response = try? await MKLocalSearch(request: request).start() else { return nil }
        let origin = CLLocation(latitude: coordinate.latitude, longitude: coordinate.longitude)
        let nearest = response.mapItems.min { origin.distance(from: $0.location) < origin.distance(from: $1.location) }
        guard let item = nearest, let name = item.name else { return nil }
        return GasStation(name: name, identifier: item.identifier?.rawValue)
    }
}
