import Foundation
import Synchronization
import Testing
@testable import RemoteStarterKit

/// Polls until `condition` holds, or 30 real seconds pass: a busy Mac can hold a test up for a long time.
/// Use `#require` when the test then waits for something, or a failure leaves it waiting for good.
@MainActor
func eventually(_ condition: @MainActor () async -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + .seconds(30)
    while ContinuousClock.now < deadline {
        if await condition() { return true }
        try? await Task.sleep(for: .milliseconds(1))
    }
    return await condition()
}

actor EventRecorder {
    private(set) var events: [VehicleEvent] = []
    private var task: Task<Void, Never>?

    /// Subscribes to `service`. The stream is created before this returns, so no event is missed.
    static func start(on service: MockVehicleService) -> EventRecorder {
        let recorder = EventRecorder()
        let stream = service.events()
        Task { await recorder.consume(stream) }
        return recorder
    }

    private func consume(_ stream: AsyncStream<VehicleEvent>) {
        task = Task { [weak self] in
            for await event in stream { await self?.append(event) }
        }
    }

    private func append(_ event: VehicleEvent) { events.append(event) }

    var states: [VehicleState] {
        events.compactMap { event in
            if case .telemetry(let snapshot) = event { snapshot.vehicleState } else { nil }
        }
    }

    var alerts: [AlertEvent] {
        events.compactMap { event in
            if case .alert(let alert, _, _) = event { alert } else { nil }
        }
    }

    func stop() { task?.cancel() }
}

extension VehicleStore {
    /// A store on mocks. A test passes only the parts it looks at.
    static func test(
        service: any VehicleService,
        authenticator: any Authenticator = MockAuthenticator(),
        weather: any WeatherProvider = MockWeatherProvider(),
        geocoder: any Geocoder = MockGeocoder(),
        walkingTime: any WalkingTimeProvider = MockWalkingTimeProvider(),
        liveActivity: any LiveActivityController = RecordingLiveActivityController(),
        notifications: any NotificationPoster = RecordingNotificationPoster(),
        activityLog: any ActivityLogging = InMemoryActivityLog(),
        settings: (any SettingsPersistence)? = nil,
        geofence: (any ParkedGeofence)? = nil,
        savedState: GlanceStorage? = nil,
        stations: any GasStationLookup = MockGasStationLookup(),
        caches: URL = .temporaryDirectory.appending(path: UUID().uuidString),
        now: @escaping @Sendable () -> Date = { Date() },
        clock: any Clock<Duration> = ContinuousClock(),
        holdBackgroundTime: @escaping HoldBackgroundTime = MockBackgroundTime.hold
    ) -> VehicleStore {
        VehicleStore(
            service: service, authenticator: authenticator, weather: weather, geocoder: geocoder, walkingTime: walkingTime,
            liveActivity: liveActivity, notifications: notifications, activityLog: activityLog, settings: settings,
            geofence: geofence, savedState: savedState, stations: stations, caches: caches, now: now, clock: clock,
            holdBackgroundTime: holdBackgroundTime
        )
    }
}

extension FuelStore {
    /// The fuel store on its own, on mocks. A test passes only the parts it looks at.
    static func test(
        service: any VehicleService = MockVehicleService(timeScale: 2000),
        geocoder: any Geocoder = MockGeocoder(),
        stations: any GasStationLookup = MockGasStationLookup(),
        caches: URL = .temporaryDirectory.appending(path: UUID().uuidString),
        now: @escaping @Sendable () -> Date = { Date() },
        clock: any Clock<Duration> = ContinuousClock()
    ) -> FuelStore {
        FuelStore(service: service, geocoder: geocoder, stations: stations, caches: caches, now: now, clock: clock)
    }
}

/// A store wired to a fast mock service.
@MainActor
struct Harness {
    let store: VehicleStore
    /// What the Lock Screen, notification buttons and Siri use.
    let outside: OutsideCommands
    let service: MockVehicleService
    let authenticator: MockAuthenticator
    let live: RecordingLiveActivityController
    let poster: RecordingNotificationPoster
    let log: InMemoryActivityLog

    init(
        initial: Snapshot = PreviewFixtures.baseSnapshot(), auth: AuthResult = .success,
        timings: MockVehicleService.Timings = .init(), service: MockVehicleService? = nil,
        clock: any Clock<Duration> = ContinuousClock(), now: @escaping @Sendable () -> Date = { Date() }
    ) {
        let service = service ?? MockVehicleService(initial: initial, timings: timings, timeScale: 2000)
        self.service = service
        authenticator = MockAuthenticator(result: auth)
        live = RecordingLiveActivityController()
        poster = RecordingNotificationPoster()
        log = InMemoryActivityLog()
        store = .test(
            service: service, authenticator: authenticator, liveActivity: live, notifications: poster, activityLog: log,
            now: now, clock: clock
        )
        outside = OutsideCommands(
            store: store, notifications: poster, phoneLock: { .unlocked }, holdBackgroundTime: MockBackgroundTime.hold, now: now
        )
    }

    /// A car whose timers only move when the test moves `clock`, and the time of day with them.
    /// The store's own timers stand still: its 2 and 5 seconds are not sped up, so they would pass long before the car's.
    static func driven(by clock: ManualClock, scale: Double = 100) -> Harness {
        let start = Date()
        let now: @Sendable () -> Date = { start.addingTimeInterval(clock.now.offset.timeInterval) }
        let car = MockVehicleService(initial: PreviewFixtures.baseSnapshot(now: start), timeScale: scale, clock: clock, now: now)
        return Harness(service: car, clock: ManualClock(), now: now)
    }

    /// Subscribes to events and loads the first status.
    func boot() async {
        store.start()
        _ = await eventually { store.status != nil }
    }
}

/// Counts how often iOS is asked for background time, and how often it is given back.
@MainActor
final class RecordingBackgroundTime {
    private(set) var taken = 0
    private(set) var released = 0

    func hold(_ reason: String) -> @MainActor () -> Void {
        taken += 1
        return { self.released += 1 }
    }
}

/// A clock that only moves when a test says so.
final class ManualClock: Clock, Sendable {
    struct Instant: InstantProtocol, Sendable {
        var offset: Duration = .zero
        func advanced(by duration: Duration) -> Instant { Instant(offset: offset + duration) }
        func duration(to other: Instant) -> Duration { other.offset - offset }
        static func < (lhs: Instant, rhs: Instant) -> Bool { lhs.offset < rhs.offset }
    }

    private struct Sleeper {
        let id: UUID
        let deadline: Instant
        let continuation: CheckedContinuation<Void, Error>
    }

    private struct State {
        var now = Instant()
        var sleepers: [Sleeper] = []
    }

    private let state = Mutex(State())

    var now: Instant { state.withLock { $0.now } }
    var minimumResolution: Duration { .zero }
    /// How many tasks are waiting for the clock.
    var sleeperCount: Int { state.withLock { $0.sleepers.count } }
    /// When each waiting task wakes, counted from the clock's start, earliest first.
    var deadlines: [Duration] { state.withLock { $0.sleepers.map(\.deadline.offset).sorted() } }

    func sleep(until deadline: Instant, tolerance: Duration? = nil) async throws {
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                let outcome: Result<Void, Error>? = state.withLock { state in
                    if Task.isCancelled { return .failure(CancellationError()) }
                    if deadline <= state.now { return .success(()) }
                    state.sleepers.append(Sleeper(id: id, deadline: deadline, continuation: continuation))
                    return nil
                }
                if let outcome { continuation.resume(with: outcome) }
            }
        } onCancel: {
            let sleeper = state.withLock { state -> Sleeper? in
                guard let index = state.sleepers.firstIndex(where: { $0.id == id }) else { return nil }
                return state.sleepers.remove(at: index)
            }
            sleeper?.continuation.resume(throwing: CancellationError())
        }
    }

    func advance(by duration: Duration) {
        let due = state.withLock { state -> [Sleeper] in
            state.now = state.now.advanced(by: duration)
            let due = state.sleepers.filter { $0.deadline <= state.now }
            state.sleepers.removeAll { $0.deadline <= state.now }
            return due
        }
        for sleeper in due { sleeper.continuation.resume() }
    }

    /// Moves from one wake-up to the next until `condition` holds, so nothing waits on real time.
    /// False when the suite's time limit comes first.
    @MainActor
    func run(until condition: @MainActor () async -> Bool) async -> Bool {
        while !Task.isCancelled {
            if await condition() { return true }
            if let next = deadlines.first { advance(by: next - now.offset) }
            // The tasks just woken run on other threads. They get their turn before the clock moves again.
            for _ in 0..<3 { await Task.detached {}.value }
        }
        return false
    }
}

/// Settings in a folder that is deleted with this object. Keep it in a property of the suite, which lives for one test.
/// Settings with a plain name go to the Mac's Library, and even emptied ones leave a file there for good.
final class TemporaryDefaults: Sendable {
    private let folder = URL.temporaryDirectory.appending(path: "RemoteStarterKitTests-\(UUID().uuidString)")
    /// UserDefaults takes a path as a name, and saves there.
    var suiteName: String { folder.appending(path: "settings").path(percentEncoded: false) }

    init() { try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true) }
    deinit { try? FileManager.default.removeItem(at: folder) }
}

/// The time of day, moved by hand, for the store's `now`.
final class WallClock: Sendable {
    private let value: Mutex<Date>
    init(_ date: Date) { value = Mutex(date) }
    var date: Date { value.withLock { $0 } }
    func advance(by seconds: TimeInterval) { value.withLock { $0 = $0.addingTimeInterval(seconds) } }
}
