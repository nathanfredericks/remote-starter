import Foundation

/// The link to the car. `RelayVehicleService` talks to the relay; `MockVehicleService` stands in for fixtures, scenarios
/// and tests. Every call throws `RelayError`: 401 `.unauthorized`, 404 `.deviceNotFound`, 400 `.rejected`,
/// a transport failure or 5xx `.unreachable`, an unreadable body `.invalidResponse`, and an empty or malformed
/// configuration `.invalidConfiguration` before any request. A command, or a change to a fill-up, that may have been
/// carried out all the same throws `.timeoutUnknown` instead of `.unreachable` or `.invalidResponse`.
public protocol VehicleService: Sendable {
    /// Names the files that keep this relay's lists for this car and token. nil keeps nothing.
    var cacheScope: String? { get }
    /// For when the setup has changed. Closes the connection to the old relay at once, without waiting for the next
    /// request.
    func forgetOldSetup()
    /// Every trip's distance. Throws `DistanceHistoryUnavailable` when the relay is too old to keep them.
    func distanceHistory() async throws -> [DistanceSample]
    func fuelInventory() async throws -> FuelInventory
    func fuelHistory() async throws -> [FuelHistoryEntry]
    func idleSessions() async throws -> [IdleSession]
    func addRefuel(date: Date, actualLitres: Double?, actualTotal: Decimal?, requestID: UUID) async throws -> Refuel
    /// GET /v1/devices/{id}/status.
    func status() async throws -> DeviceStatus
    /// POST challenge, sign, POST command. Never retried. Throws `RelayError.timeoutUnknown` on 504.
    func send(_ command: VehicleCommand) async throws -> CommandResult
    /// The WebSocket feed plus connection changes. Each call returns an independent stream.
    func events() -> AsyncStream<VehicleEvent>
    /// POST /v1/devices/{id}/ota with the version and the base64 image. The manifest's hash and signature go to the
    /// car later, in `OtaBegin`.
    func uploadFirmware(data: Data, manifest: FirmwareManifest) async throws
    /// GET /v1/devices/{id}/maintenance.
    func maintenance() async throws -> Maintenance
    /// POST /v1/devices/{id}/maintenance/log-oil-change. A nil interval keeps the current one.
    func logOilChange(odometerKm: Int, intervalKm: Int?) async throws -> Maintenance
    /// GET /v1/devices/{id}/trips?from=&to=. The trips that started inside `interval`. The relay returns them oldest first, so callers sort.
    func trips(in interval: DateInterval) async throws -> [Trip]
    /// GET /v1/devices/{id}/refuels. The relay returns them oldest first, so callers sort.
    func refuels() async throws -> [Refuel]
    /// DELETE /v1/devices/{id}/refuels/{refuel_id}, addressed by `refuel.relayID`. One already deleted is no error.
    func deleteRefuel(_ refuel: Refuel) async throws
    /// PATCH /v1/devices/{id}/refuels/{refuel_id}, addressed by `refuel.relayID`. Either value can be sent alone.
    /// A nil value clears that receipt value, and both nil goes back to the estimate. A fill-up the relay doesn't
    /// know (404) throws `RelayError.rejected`.
    func updateRefuel(_ refuel: Refuel, actualLitres: Double?, actualTotal: Decimal?) async throws -> Refuel
    /// GET /v1/devices/{id}/fuel-prices. The current zone prices (`current`).
    func fuelPrices() async throws -> [FuelPrice]
    /// GET /v1/devices/{id}/settings.
    func settings() async throws -> AppSettings
    /// PUT /v1/devices/{id}/settings.
    func saveSettings(_ settings: AppSettings) async throws
    /// PUT /v1/devices/{id}/push-token, so the relay can reach the phone while the app is closed.
    func registerPushToken(_ token: Data, kind: PushTokenKind) async throws
}

/// What a push token is good for. Each part of the system hands out its own.
public enum PushTokenKind: Sendable, Hashable, CaseIterable {
    /// The app's own token: notifications, and the silent push when the car parks.
    case alert
    /// One run on the Lock Screen.
    case liveActivity
    case widgets
    /// One Control Center button.
    case controls
}

public enum AuthResult: Sendable, Hashable {
    case success
    /// The user dismissed the prompt. The app does nothing.
    case cancelled
    case failed
    /// No Face ID or passcode is set up.
    case unavailable
}

public protocol Authenticator: Sendable {
    func authenticate(reason: String) async -> AuthResult
}

public protocol WeatherProvider: Sendable {
    func current(at coordinate: Coordinate) async throws -> WeatherSnapshot
}

public protocol Geocoder: Sendable {
    func address(for coordinate: Coordinate) async throws -> String
}

/// How long it takes the user to walk to a place. nil when it can't be worked out, for example without location access.
public protocol WalkingTimeProvider: Sendable {
    func walkingTime(to coordinate: Coordinate) async -> TimeInterval?
}

/// Drives the remote run Live Activity.
public protocol LiveActivityController: Sendable {
    func start(_ state: RunActivityState) async
    func update(_ state: RunActivityState) async
    func end(_ state: RunActivityState) async
    /// Removes any run activity an earlier launch left behind, at once and with no final state.
    func endLeftovers() async
    /// The run on the Lock Screen now, which an earlier launch or the relay may have put there.
    var shownRun: RunActivityState? { get }
}

public protocol NotificationPoster: Sendable {
    func post(alert: AlertEvent, snapshot: Snapshot) async
    /// Notifications that don't come from a car alert: the walk-away reminder, the climate reminder, refuels and trip summaries.
    func post(notification: AppNotification) async
    /// Takes "Your car is unlocked" off the Lock Screen, whether the phone or the relay said it, and "Couldn't lock your
    /// car", if they came before `date`.
    func removeWalkAwayReminder(before date: Date) async
}

/// Finds the gas station near a fill-up. The real one asks MapKit for gas stations within 150 m and picks the nearest.
public protocol GasStationLookup: Sendable {
    /// The nearest gas station to `coordinate`. nil when there is none or the search failed, so the caller can fall
    /// back to the address.
    func nearestStation(to coordinate: Coordinate) async -> GasStation?
}

/// Watches a circle around where the car is parked. The real one wraps `CLMonitor`.
public protocol ParkedGeofence: Sendable {
    /// Starts watching a circle of `radiusM` metres around `coordinate`, replacing any earlier one. A circle that is
    /// already there stays as it is.
    func arm(around coordinate: Coordinate, radiusM: Double) async
    func disarm() async
    /// Yields the circle's centre each time the user leaves it, also one armed by an earlier launch. Only someone seen
    /// inside the circle can leave it. Each call returns an independent stream.
    func exits() -> AsyncStream<Coordinate>
}

/// Activity log storage. Main actor because the SwiftData implementation uses a main context.
@MainActor
public protocol ActivityLogging: AnyObject {
    func entries() -> [ActivityEntry]
    func append(_ entry: ActivityEntry)
    func removeAll()
}
