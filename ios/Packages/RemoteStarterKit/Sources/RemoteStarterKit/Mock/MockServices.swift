#if DEBUG
import Foundation
import Synchronization

/// An `Authenticator` whose result the caller scripts.
public final class MockAuthenticator: Authenticator {
    private struct State {
        var result: AuthResult
        var reasons: [String] = []
    }

    private let state: Mutex<State>

    public init(result: AuthResult = .success) {
        state = Mutex(State(result: result))
    }

    public var result: AuthResult {
        get { state.withLock { $0.result } }
        set { state.withLock { $0.result = newValue } }
    }

    /// The prompts shown so far.
    public var reasons: [String] { state.withLock { $0.reasons } }

    public func authenticate(reason: String) async -> AuthResult {
        state.withLock { state in
            state.reasons.append(reason)
            return state.result
        }
    }
}

/// -18 degrees Celsius and snow, unless told otherwise.
public struct MockWeatherProvider: WeatherProvider {
    public var snapshot: WeatherSnapshot?

    public static let snowy = WeatherSnapshot(
        temperature: Measurement(value: -18, unit: .celsius),
        conditionName: "Snow",
        symbolName: "cloud.snow",
        attribution: WeatherAttribution(serviceName: "Weather", legalPageURL: URL(string: "https://weatherkit.apple.com/legal-attribution.html"))
    )

    public init(snapshot: WeatherSnapshot? = MockWeatherProvider.snowy) {
        self.snapshot = snapshot
    }

    public func current(at coordinate: Coordinate) async throws -> WeatherSnapshot {
        guard let snapshot else { throw RelayError.unreachable }
        return snapshot
    }
}

/// Returns a fixed street address, or throws when `address` is nil.
public struct MockGeocoder: Geocoder {
    public var address: String?

    public init(address: String? = "1 Infinite Loop") {
        self.address = address
    }

    public func address(for coordinate: Coordinate) async throws -> String {
        guard let address else { throw RelayError.unreachable }
        return address
    }
}

/// A fixed walking time, 6 minutes unless told otherwise, or nil.
public struct MockWalkingTimeProvider: WalkingTimeProvider {
    public var minutes: Double?

    public init(minutes: Double? = 6) {
        self.minutes = minutes
    }

    public func walkingTime(to coordinate: Coordinate) async -> TimeInterval? {
        minutes.map { $0 * 60 }
    }
}

/// Records what the store asks the Live Activity to do.
public actor RecordingLiveActivityController: LiveActivityController {
    public enum Call: Sendable, Hashable {
        case start(RunActivityState)
        case update(RunActivityState)
        case end(RunActivityState)
        case endLeftovers
    }

    public private(set) var calls: [Call] = []
    public let shownRun: RunActivityState?

    /// `shownRun`: what an earlier launch left on the Lock Screen.
    public init(shownRun: RunActivityState? = nil) { self.shownRun = shownRun }

    public func start(_ state: RunActivityState) { calls.append(.start(state)) }
    public func update(_ state: RunActivityState) { calls.append(.update(state)) }
    public func end(_ state: RunActivityState) { calls.append(.end(state)) }
    public func endLeftovers() { calls.append(.endLeftovers) }
}

/// Records posted alerts.
public actor RecordingNotificationPoster: NotificationPoster {
    public struct Posted: Sendable, Hashable {
        public var alert: AlertEvent
        public var snapshot: Snapshot
    }

    public private(set) var posted: [Posted] = []
    public private(set) var notifications: [AppNotification] = []
    /// The date each removal of the walk-away reminder was limited to.
    public private(set) var reminderRemovals: [Date] = []

    public init() {}

    public func post(alert: AlertEvent, snapshot: Snapshot) {
        posted.append(Posted(alert: alert, snapshot: snapshot))
    }

    public func post(notification: AppNotification) {
        notifications.append(notification)
    }

    public func removeWalkAwayReminder(before date: Date) { reminderRemovals.append(date) }
}

/// A geofence that does nothing until a test or DEBUG scenario says the user left the circle.
public final class MockParkedGeofence: ParkedGeofence, Sendable {
    public struct Circle: Sendable, Hashable {
        public var center: Coordinate
        public var radiusM: Double
    }

    private struct State {
        var circle: Circle?
        var continuations: [UUID: AsyncStream<Coordinate>.Continuation] = [:]
    }

    private let state = Mutex(State())

    public init() {}

    public var circle: Circle? { state.withLock { $0.circle } }

    public func arm(around coordinate: Coordinate, radiusM: Double) async {
        state.withLock { $0.circle = Circle(center: coordinate, radiusM: radiusM) }
    }

    public func disarm() async {
        state.withLock { $0.circle = nil }
    }

    public func exits() -> AsyncStream<Coordinate> {
        let id = UUID()
        return AsyncStream { continuation in
            state.withLock { $0.continuations[id] = continuation }
            continuation.onTermination = { [weak self] _ in
                self?.state.withLock { $0.continuations[id] = nil }
            }
        }
    }

    /// The user leaves the circle.
    public func simulateExit() {
        let (circle, all) = state.withLock { ($0.circle, Array($0.continuations.values)) }
        guard let circle else { return }
        for continuation in all { continuation.yield(circle.center) }
    }
}

/// Tests and previews end long before iOS would stop them, so they ask for no time.
public enum MockBackgroundTime {
    public static let hold: HoldBackgroundTime = { _ in {} }
}

final class CallCounter: Sendable {
    private let count = Mutex(0)
    /// Returns the new count.
    @discardableResult
    func increment() -> Int { count.withLock { $0 += 1; return $0 } }
    var value: Int { count.withLock { $0 } }
}

/// Gas stations of the mock's Nova Scotia towns. Finds the nearest one within a few kilometres of the fix.
public struct MockGasStationLookup: GasStationLookup {
    struct Entry {
        var name: String
        var id: String
        var coordinate: Coordinate
    }

    static let stations = [
        Entry(name: "Petro-Canada Citadel Hill", id: "mock.petro.citadel", coordinate: Coordinate(latitude: 44.6476, longitude: -63.5806)),
        Entry(name: "Irving Bedford", id: "mock.irving.bedford", coordinate: Coordinate(latitude: 44.7325, longitude: -63.6556)),
        Entry(name: "Esso Halifax Airport", id: "mock.esso.airport", coordinate: Coordinate(latitude: 44.8808, longitude: -63.5086)),
        Entry(name: "Ultramar Bridgewater", id: "mock.ultramar.bridgewater", coordinate: Coordinate(latitude: 44.3780, longitude: -64.5190)),
        Entry(name: "Co-op Truro", id: "mock.coop.truro", coordinate: Coordinate(latitude: 45.3647, longitude: -63.2802)),
    ]

    public var maxDistanceM: Double
    /// Counts calls, so tests can check the lookup runs once per fill-up.
    private let calls = CallCounter()

    public init(maxDistanceM: Double = 5_000) {
        self.maxDistanceM = maxDistanceM
    }

    public var callCount: Int { calls.value }

    public func nearestStation(to coordinate: Coordinate) async -> GasStation? {
        calls.increment()
        func metres(_ a: Coordinate, _ b: Coordinate) -> Double {
            let dLat = (a.latitude - b.latitude) * 111_320
            let dLon = (a.longitude - b.longitude) * 111_320 * cos(a.latitude * .pi / 180)
            return (dLat * dLat + dLon * dLon).squareRoot()
        }
        let nearest = Self.stations.min { metres($0.coordinate, coordinate) < metres($1.coordinate, coordinate) }
        guard let nearest, metres(nearest.coordinate, coordinate) <= maxDistanceM else { return nil }
        return GasStation(name: nearest.name, identifier: nearest.id)
    }
}
#endif
