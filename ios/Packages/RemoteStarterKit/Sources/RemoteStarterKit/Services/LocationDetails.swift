import Foundation
import Synchronization

// The pure halves of the live weather and address providers. The app wraps WeatherKit and MapKit in a closure each and
// hands it to these types, so the caching, throttling and mapping are tested without the network.

/// A coordinate rounded to a grid, so nearby fixes share one cache entry. 2 decimals is about 1 km, 4 about 11 m.
public struct RoundedCoordinate: Sendable, Hashable {
    public let latitude: Int
    public let longitude: Int

    public init(_ coordinate: Coordinate, decimals: Int) {
        let scale = pow(10, Double(decimals))
        latitude = Int((coordinate.latitude * scale).rounded())
        longitude = Int((coordinate.longitude * scale).rounded())
    }
}

/// What the app reads off WeatherKit's current weather, before it becomes a `WeatherSnapshot`.
public struct WeatherReading: Sendable, Hashable {
    public var temperature: Measurement<UnitTemperature>
    /// WeatherKit's localized condition, for example "Snow".
    public var conditionName: String
    /// WeatherKit's SF Symbol for the condition, for example "cloud.snow".
    public var symbolName: String
    /// The attribution's legal page. nil when the attribution could not be loaded.
    public var legalPageURL: URL?

    public init(temperature: Measurement<UnitTemperature>, conditionName: String, symbolName: String, legalPageURL: URL?) {
        self.temperature = temperature
        self.conditionName = conditionName
        self.symbolName = symbolName
        self.legalPageURL = legalPageURL
    }
}

extension WeatherSnapshot {
    /// Apple's legal attribution page, used when WeatherKit's own attribution could not be loaded.
    public static let appleWeatherLegalPageURL = URL(string: "https://weatherkit.apple.com/legal-attribution.html")

    /// The snapshot for a WeatherKit reading. The More menu shows the Apple logo before the service name, so the name is
    /// "Weather", which reads as the Apple Weather mark.
    public init(reading: WeatherReading) {
        self.init(
            temperature: reading.temperature,
            conditionName: reading.conditionName,
            symbolName: reading.symbolName.isEmpty ? "cloud" : reading.symbolName,
            attribution: WeatherAttribution(
                serviceName: "Weather",
                legalPageURL: reading.legalPageURL ?? Self.appleWeatherLegalPageURL
            )
        )
    }
}

/// Current weather with a cache: the same place (about 1 km) is fetched at most once per `lifetime`. A failure is not
/// cached, so the next call tries again, and the caller shows no weather meanwhile.
public final class CachingWeatherProvider: WeatherProvider {
    public typealias Fetch = @Sendable (Coordinate) async throws -> WeatherReading

    private let fetch: Fetch
    private let lifetime: TimeInterval
    private let now: @Sendable () -> Date
    private let cache = Mutex<[RoundedCoordinate: (snapshot: WeatherSnapshot, at: Date)]>([:])

    public init(lifetime: TimeInterval = 10 * 60, now: @escaping @Sendable () -> Date = { Date() }, fetch: @escaping Fetch) {
        self.fetch = fetch
        self.lifetime = lifetime
        self.now = now
    }

    public func current(at coordinate: Coordinate) async throws -> WeatherSnapshot {
        let key = RoundedCoordinate(coordinate, decimals: 2)
        let current = now()
        let lifetime = lifetime
        if let hit = cache.withLock({ $0[key] }), current.timeIntervalSince(hit.at) < lifetime, current >= hit.at {
            return hit.snapshot
        }
        let snapshot = WeatherSnapshot(reading: try await fetch(coordinate))
        cache.withLock { $0[key] = (snapshot, now()) }
        return snapshot
    }
}

public enum GeocodingError: Error, Sendable, Hashable {
    /// The lookup answered but had no usable street address.
    case noAddress
}

/// The street line of an address, the same shape as `MockGeocoder`'s "1 Infinite Loop".
public enum StreetAddress {
    /// Takes the first line of the multi-line address without the region, then the first part of MapKit's short
    /// address, then the place's name. nil when none has text.
    public static func short(multiLineAddress: String?, shortAddress: String?, name: String?) -> String? {
        let candidates = [
            multiLineAddress?.split(whereSeparator: \.isNewline).first.map(String.init),
            shortAddress?.split(separator: ",").first.map(String.init),
            name,
        ]
        for candidate in candidates {
            if let text = candidate?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty { return text }
        }
        return nil
    }
}

/// Reverse geocoding that is gentle with Apple's throttle: one answer per spot (about 11 m) for the life of the app,
/// one lookup in flight per spot, and lookups started at least `spacing` apart. A failure is not cached.
public actor ThrottledGeocoder: Geocoder {
    public typealias Lookup = @Sendable (Coordinate) async throws -> String?

    private let lookup: Lookup
    private let spacing: TimeInterval
    private let now: @Sendable () -> Date
    private let sleep: @Sendable (TimeInterval) async throws -> Void
    private var cache: [RoundedCoordinate: String] = [:]
    private var inFlight: [RoundedCoordinate: Task<String, any Error>] = [:]
    private var nextStart: Date?

    /// `spacing` defaults to 1.5 s, which stays under the geocoder's limit of about 50 requests a minute.
    public init(
        spacing: TimeInterval = 1.5,
        now: @escaping @Sendable () -> Date = { Date() },
        sleep: @escaping @Sendable (TimeInterval) async throws -> Void = { try await Task.sleep(for: .seconds($0)) },
        lookup: @escaping Lookup
    ) {
        self.lookup = lookup
        self.spacing = spacing
        self.now = now
        self.sleep = sleep
    }

    public func address(for coordinate: Coordinate) async throws -> String {
        let key = RoundedCoordinate(coordinate, decimals: 4)
        if let cached = cache[key] { return cached }
        if let pending = inFlight[key] { return try await pending.value }
        // Reserve a start time before suspending, so calls that arrive together are spaced out in order.
        let current = now()
        let start = max(current, nextStart ?? current)
        nextStart = start.addingTimeInterval(spacing)
        let wait = start.timeIntervalSince(current)
        let lookup = lookup
        let sleep = sleep
        let task = Task<String, any Error> {
            if wait > 0 { try await sleep(wait) }
            guard let address = try await lookup(coordinate) else { throw GeocodingError.noAddress }
            return address
        }
        inFlight[key] = task
        defer { inFlight[key] = nil }
        let address = try await task.value
        cache[key] = address
        return address
    }
}
