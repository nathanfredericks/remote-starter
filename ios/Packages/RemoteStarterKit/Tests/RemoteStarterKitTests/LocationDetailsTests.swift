import Foundation
import Synchronization
import Testing
@testable import RemoteStarterKit

private let t0 = Date(timeIntervalSince1970: 1_800_000_000)
private let halifax = Coordinate(latitude: 44.6488, longitude: -63.5752)

struct WeatherMappingTests {
    @Test func aReadingBecomesTheSnapshotTheAppShows() {
        let legal = URL(string: "https://example.com/legal")
        let snapshot = WeatherSnapshot(reading: WeatherReading(
            temperature: Measurement(value: 3.5, unit: .fahrenheit), conditionName: "Snow", symbolName: "cloud.snow", legalPageURL: legal
        ))
        #expect(snapshot.temperature == Measurement(value: 3.5, unit: .fahrenheit))
        #expect(snapshot.conditionName == "Snow")
        #expect(snapshot.symbolName == "cloud.snow")
        #expect(snapshot.attribution == WeatherAttribution(serviceName: "Weather", legalPageURL: legal))
    }

    @Test func aMissingAttributionFallsBackToApplesLegalPage() {
        let snapshot = WeatherSnapshot(reading: WeatherReading(
            temperature: Measurement(value: 4, unit: .celsius), conditionName: "Cloudy", symbolName: "", legalPageURL: nil
        ))
        #expect(snapshot.attribution.legalPageURL == URL(string: "https://weatherkit.apple.com/legal-attribution.html"))
        #expect(snapshot.symbolName == "cloud")
    }

    @Test func theMockUsesTheSameAttributionShape() {
        let live = WeatherSnapshot(reading: WeatherReading(
            temperature: Measurement(value: -18, unit: .celsius), conditionName: "Snow", symbolName: "cloud.snow", legalPageURL: nil
        ))
        #expect(live == MockWeatherProvider.snowy)
    }
}

@Suite(.timeLimit(.minutes(1)))
struct WeatherCacheTests {
    private func reading(_ celsius: Double) -> WeatherReading {
        WeatherReading(temperature: Measurement(value: celsius, unit: .celsius), conditionName: "Clear", symbolName: "sun.max", legalPageURL: nil)
    }

    @Test func theSamePlaceIsFetchedOnceEveryTenMinutes() async throws {
        let time = WallClock(t0)
        let calls = CallCounter()
        let provider = CachingWeatherProvider(now: { time.date }) { _ in
            self.reading(Double(calls.increment()))
        }
        #expect(try await provider.current(at: halifax).temperature.value == 1)
        time.advance(by: 9 * 60)
        // About 100 m away counts as the same place.
        let nearby = Coordinate(latitude: 44.6493, longitude: -63.5760)
        #expect(try await provider.current(at: nearby).temperature.value == 1)
        #expect(calls.value == 1)
        time.advance(by: 61)
        #expect(try await provider.current(at: halifax).temperature.value == 2)
        #expect(calls.value == 2)
    }

    @Test func anotherPlaceIsFetchedOnItsOwn() async throws {
        let calls = CallCounter()
        let provider = CachingWeatherProvider { _ in self.reading(Double(calls.increment())) }
        _ = try await provider.current(at: halifax)
        _ = try await provider.current(at: Coordinate(latitude: 44.7000, longitude: -63.6000))
        #expect(calls.value == 2)
    }

    @Test func aFailureIsNotCachedSoTheUIShowsNoWeatherAndTriesAgain() async throws {
        let calls = CallCounter()
        let provider = CachingWeatherProvider { _ in
            if calls.increment() == 1 { throw URLError(.notConnectedToInternet) }
            return self.reading(-2)
        }
        await #expect(throws: URLError.self) { try await provider.current(at: halifax) }
        #expect(try await provider.current(at: halifax).temperature.value == -2)
    }
}

struct StreetAddressTests {
    @Test func takesTheStreetLineOfTheFullAddress() {
        #expect(StreetAddress.short(
            multiLineAddress: "1 Infinite Loop\nCupertino, CA 95014", shortAddress: "1 Infinite Loop, Cupertino", name: "Apple"
        ) == "1 Infinite Loop")
    }

    @Test func fallsBackToTheShortAddressThenTheName() {
        #expect(StreetAddress.short(multiLineAddress: nil, shortAddress: "5 Main St, Halifax", name: nil) == "5 Main St")
        #expect(StreetAddress.short(multiLineAddress: "  \n", shortAddress: nil, name: " Highway 101 ") == "Highway 101")
        #expect(StreetAddress.short(multiLineAddress: nil, shortAddress: "", name: nil) == nil)
    }
}

@Suite(.timeLimit(.minutes(1)))
struct ThrottledGeocoderTests {
    /// Records each requested wait instead of sleeping.
    private final class Sleeps: Sendable {
        private let waits = Mutex<[TimeInterval]>([])
        var recorded: [TimeInterval] { waits.withLock { $0 } }
        func sleep(_ seconds: TimeInterval) { waits.withLock { $0.append(seconds) } }
    }

    @Test func anAddressIsLookedUpOncePerSpot() async throws {
        let calls = CallCounter()
        let geocoder = ThrottledGeocoder(spacing: 0) { _ in
            calls.increment()
            return "1 Infinite Loop"
        }
        #expect(try await geocoder.address(for: halifax) == "1 Infinite Loop")
        // About 5 m away rounds to the same spot.
        #expect(try await geocoder.address(for: Coordinate(latitude: 44.64883, longitude: -63.57522)) == "1 Infinite Loop")
        #expect(calls.value == 1)
        _ = try await geocoder.address(for: Coordinate(latitude: 44.6600, longitude: -63.5752))
        #expect(calls.value == 2)
    }

    @Test func lookupsAreSpacedOut() async throws {
        let time = WallClock(t0)
        let sleeps = Sleeps()
        let geocoder = ThrottledGeocoder(spacing: 1.5, now: { time.date }, sleep: { sleeps.sleep($0) }) { coordinate in
            "\(coordinate.latitude)"
        }
        _ = try await geocoder.address(for: halifax)
        _ = try await geocoder.address(for: Coordinate(latitude: 45, longitude: -63))
        _ = try await geocoder.address(for: Coordinate(latitude: 46, longitude: -63))
        #expect(sleeps.recorded == [1.5, 3.0])
        // After a quiet spell the next lookup starts at once.
        time.advance(by: 60)
        _ = try await geocoder.address(for: Coordinate(latitude: 47, longitude: -63))
        #expect(sleeps.recorded == [1.5, 3.0])
    }

    @Test func noAddressOrAFailureIsNotCached() async throws {
        let calls = CallCounter()
        let geocoder = ThrottledGeocoder(spacing: 0) { _ in
            switch calls.increment() {
            case 1: nil
            case 2: throw URLError(.timedOut)
            default: "5 Main St"
            }
        }
        await #expect(throws: GeocodingError.noAddress) { try await geocoder.address(for: halifax) }
        await #expect(throws: URLError.self) { try await geocoder.address(for: halifax) }
        #expect(try await geocoder.address(for: halifax) == "5 Main St")
    }
}

private func clearSky(_ celsius: Double) -> WeatherReading {
    WeatherReading(temperature: Measurement(value: celsius, unit: .celsius), conditionName: "Clear", symbolName: "sun.max", legalPageURL: nil)
}

/// The weather and address on Home while the car stays where it is parked.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ParkedCarDetailsTests {
    private let time = WallClock(t0)

    private func make(
        weather: @escaping CachingWeatherProvider.Fetch, address: @escaping ThrottledGeocoder.Lookup = { _ in "5 Main St" }
    ) -> (VehicleStore, StubVehicleService) {
        let service = StubVehicleService(
            status: DeviceStatus(online: true, lastSeen: time.date, latestSnapshot: PreviewFixtures.baseSnapshot(now: time.date))
        )
        let store = VehicleStore.test(
            service: service, weather: CachingWeatherProvider(now: { [time] in time.date }, fetch: weather),
            geocoder: ThrottledGeocoder(spacing: 0, lookup: address), now: { [time] in time.date }
        )
        return (store, service)
    }

    private func loadStatus(_ store: VehicleStore) async {
        await store.refresh()
        await store.drainLocationDetails()
    }

    @Test func theWeatherIsLookedUpAgainOnceItIsOld() async {
        let calls = CallCounter()
        let (store, _) = make(weather: { _ in clearSky(Double(calls.increment())) })
        await loadStatus(store)
        #expect(store.weather?.temperature.value == 1)
        time.advance(by: 60)
        await loadStatus(store)
        #expect(calls.value == 1)
        time.advance(by: 3600)
        await loadStatus(store)
        #expect(store.weather?.temperature.value == 2)
        #expect(store.address == "5 Main St")
    }

    @Test func aFailedLookupIsTriedAgainWithTheNextStatus() async {
        let weatherCalls = CallCounter()
        let addressCalls = CallCounter()
        let (store, _) = make(
            weather: { _ in
                if weatherCalls.increment() == 1 { throw URLError(.timedOut) }
                return clearSky(-2)
            },
            address: { _ in addressCalls.increment() == 1 ? nil : "5 Main St" }
        )
        await loadStatus(store)
        #expect(store.weather == nil && store.address == nil)
        await loadStatus(store)
        #expect(store.weather?.temperature.value == -2)
        #expect(store.address == "5 Main St")
    }

    @Test func thePlaceRowWaitsForTheAddressWithoutShowingCoordinates() async throws {
        let answer = AsyncGate()
        let (store, _) = make(weather: { _ in clearSky(4) }, address: { _ in
            await answer.wait()
            return "5 Main St"
        })
        await store.refresh()
        let waiting = try #require(store.home.rows.last)
        #expect(waiting.kind == .place && waiting.title == Message("Parked"))
        #expect(waiting.subtitle?.text(now: time.date) == "2 hours ago")
        answer.open()
        await store.drainLocationDetails()
        let found = try #require(store.home.rows.last)
        #expect(found.title == Message("5 Main St"))
        #expect(found.subtitle?.text(now: time.date) == "Parked 2 hours ago")
    }

    @Test func thePlaceRowShowsCoordinatesOnceTheLookupHasFailed() async {
        let calls = CallCounter()
        let answer = AsyncGate()
        let (store, _) = make(weather: { _ in clearSky(4) }, address: { _ in
            if calls.increment() > 1 { await answer.wait() }
            return nil
        })
        await loadStatus(store)
        let parts = Formatting.coordinateParts(PreviewFixtures.parkedCoordinate)
        let coordinates = Message(parts.latitude, detail: parts.longitude)
        #expect(store.home.rows.last?.title == coordinates)
        // They stay while the next status asks again.
        await store.refresh()
        #expect(store.home.rows.last?.title == coordinates)
        answer.open()
        await store.drainLocationDetails()
        #expect(calls.value == 2)
    }

    @Test func anOldTemperatureGoesWhenALaterLookupFails() async {
        let calls = CallCounter()
        let (store, _) = make(weather: { _ in
            if calls.increment() > 1 { throw URLError(.timedOut) }
            return clearSky(4)
        })
        await loadStatus(store)
        #expect(store.weather != nil)
        time.advance(by: 3600)
        await loadStatus(store)
        #expect(store.weather == nil)
        #expect(store.address == "5 Main St")
    }

    @Test func theWeatherStaysUntilTheNewSpotsIsIn() async {
        let calls = CallCounter()
        let answer = AsyncGate()
        let (store, service) = make(weather: { _ in
            let call = calls.increment()
            if call > 1 { await answer.wait() }
            return clearSky(Double(call))
        })
        await loadStatus(store)
        #expect(store.weather?.temperature.value == 1)
        var moved = PreviewFixtures.baseSnapshot(now: time.date)
        moved.location = .parkedFix(Fix(coordinate: halifax, accuracyMeters: 8, observedAt: time.date))
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: time.date, latestSnapshot: moved)))
        await store.refresh()
        #expect(store.address == nil)
        #expect(store.weather?.temperature.value == 1)
        answer.open()
        await store.drainLocationDetails()
        #expect(store.address == "5 Main St")
        #expect(store.weather?.temperature.value == 2)
    }

    /// The car reports every few seconds during a run, and a lookup that fails isn't cached.
    @Test func aReportFromTheCarDoesNotTryAgain() async {
        let calls = CallCounter()
        let (store, service) = make(weather: { _ in
            calls.increment()
            throw URLError(.timedOut)
        })
        store.start()
        #expect(await eventually { store.status != nil })
        await store.drainLocationDetails()
        var report = PreviewFixtures.baseSnapshot(now: time.date)
        report.batteryVolts = 12.1
        service.hub.yield(.telemetry(report))
        #expect(await eventually { store.snapshot?.batteryVolts == 12.1 })
        await store.drainLocationDetails()
        #expect(calls.value == 1)
    }

    @Test func nothingIsLookedUpWhileTheCarMoves() async {
        let calls = CallCounter()
        let (store, service) = make(weather: { _ in clearSky(Double(calls.increment())) })
        await loadStatus(store)
        time.advance(by: 3600)
        var moving = PreviewFixtures.baseSnapshot(now: time.date)
        moving.vehicleState = .drivingHidden
        moving.location = .movingHidden
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: time.date, latestSnapshot: moving)))
        await loadStatus(store)
        #expect(store.snapshot?.location == .movingHidden)
        #expect(calls.value == 1)
    }
}

/// The relay's trips carry coordinates but no names, like `RelayMapping.trip`.
private final class UnnamedTripsService: VehicleService {
    let base: MockVehicleService
    init(base: MockVehicleService) { self.base = base }

    var cacheScope: String? { base.cacheScope }
    func forgetOldSetup() { base.forgetOldSetup() }

    func trips(in interval: DateInterval) async throws -> [Trip] {
        try await base.trips(in: interval).map { trip in
            var copy = trip
            copy.startPlace = nil
            copy.endPlace = nil
            return copy
        }
    }

    func status() async throws -> DeviceStatus { try await base.status() }
    func send(_ command: VehicleCommand) async throws -> CommandResult { try await base.send(command) }
    func events() -> AsyncStream<VehicleEvent> { base.events() }
    func uploadFirmware(data: Data, manifest: FirmwareManifest) async throws { try await base.uploadFirmware(data: data, manifest: manifest) }
    func maintenance() async throws -> Maintenance { try await base.maintenance() }
    func logOilChange(odometerKm: Int, intervalKm: Int?) async throws -> Maintenance {
        try await base.logOilChange(odometerKm: odometerKm, intervalKm: intervalKm)
    }
    func distanceHistory() async throws -> [DistanceSample] { try await base.distanceHistory() }
    func fuelInventory() async throws -> FuelInventory { try await base.fuelInventory() }
    func fuelHistory() async throws -> [FuelHistoryEntry] { try await base.fuelHistory() }
    func idleSessions() async throws -> [IdleSession] { try await base.idleSessions() }
    func refuels() async throws -> [Refuel] { try await base.refuels() }
    func addRefuel(date: Date, actualLitres: Double?, actualTotal: Decimal?, requestID: UUID) async throws -> Refuel {
        try await base.addRefuel(date: date, actualLitres: actualLitres, actualTotal: actualTotal, requestID: requestID)
    }
    func deleteRefuel(_ refuel: Refuel) async throws { try await base.deleteRefuel(refuel) }
    func updateRefuel(_ refuel: Refuel, actualLitres: Double?, actualTotal: Decimal?) async throws -> Refuel {
        try await base.updateRefuel(refuel, actualLitres: actualLitres, actualTotal: actualTotal)
    }
    func fuelPrices() async throws -> [FuelPrice] { try await base.fuelPrices() }
    func settings() async throws -> AppSettings { try await base.settings() }
    func saveSettings(_ settings: AppSettings) async throws { try await base.saveSettings(settings) }
    func registerPushToken(_ token: Data, kind: PushTokenKind) async throws { try await base.registerPushToken(token, kind: kind) }
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct TripPlaceTests {
    private let defaults = TemporaryDefaults()

    private func store(geocoder: any Geocoder) -> FuelStore {
        .test(
            service: UnnamedTripsService(base: MockVehicleService(initial: PreviewFixtures.baseSnapshot(), timeScale: 2000)),
            geocoder: geocoder
        )
    }

    /// A new launch of the app, with the lists the last one saved in `caches`.
    private func launch(address: String?, stations: MockGasStationLookup, caches: URL) -> FuelStore {
        let service = RelayVehicleService(
            configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore()), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: StubTransport { RelayRoutes.ok($0) }, openWebSocket: FakeSocketOpener().opener
        )
        return .test(service: service, geocoder: MockGeocoder(address: address), stations: stations, caches: caches)
    }

    @Test func tripsAreNamedWithTheSameGeocoderAsHome() async throws {
        let store = store(geocoder: MockGeocoder(address: "1 Infinite Loop"))
        await store.load()
        await store.drain()
        #expect(!store.trips.isEmpty)
        #expect(store.trips.allSatisfy { $0.startPlace == "1 Infinite Loop" && $0.endPlace == "1 Infinite Loop" })
        // A reload keeps the names without asking again.
        await store.load()
        #expect(store.trips.allSatisfy { $0.startPlace == "1 Infinite Loop" })
    }

    /// The relay sends no names, and Apple allows only so many lookups.
    @Test func namesAreStillThereAfterTheNextLaunch() async throws {
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: caches) }
        let first = launch(address: "1 Infinite Loop", stations: MockGasStationLookup(), caches: caches)
        await first.load()
        await first.drain()

        let stations = MockGasStationLookup()
        let second = launch(address: nil, stations: stations, caches: caches)
        await second.load()
        await second.drain()
        #expect(second.trips.map(\.startPlace) == ["1 Infinite Loop"])
        #expect(second.refuels.map(\.stationName) == ["Petro-Canada Citadel Hill"])
        #expect(second.refuels.map(\.stationID) == ["mock.petro.citadel"])
        #expect(stations.callCount == 0)
    }

    /// A search that failed looks the same as no station nearby, so an address is only shown until a station is found.
    @Test func aStationReplacesTheAddressAtTheNextLaunch() async throws {
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: caches) }
        let first = launch(address: "1 Infinite Loop", stations: MockGasStationLookup(maxDistanceM: -1), caches: caches)
        await first.load()
        await first.drain()
        #expect(first.refuels.map(\.stationName) == ["1 Infinite Loop"])

        let second = launch(address: "1 Infinite Loop", stations: MockGasStationLookup(), caches: caches)
        await second.load()
        await second.drain()
        #expect(second.refuels.map(\.stationName) == ["Petro-Canada Citadel Hill"])
        #expect(second.refuels.map(\.stationID) == ["mock.petro.citadel"])
    }

    /// A station without an identifier looks like an address, so an address must not take the place of any saved name.
    @Test func anAddressNeverReplacesASavedName() async throws {
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: caches) }
        let nowhereNear = MockGasStationLookup(maxDistanceM: -1)
        let first = launch(address: "1 Infinite Loop", stations: nowhereNear, caches: caches)
        await first.load()
        await first.drain()

        let second = launch(address: "5 Main St", stations: nowhereNear, caches: caches)
        await second.load()
        await second.drain()
        #expect(second.refuels.map(\.stationName) == ["1 Infinite Loop"])
    }

    /// Apple allows only so many lookups, so the rest of the trips wait as well.
    @Test func aLookupWithoutAnAnswerIsTriedAgainWithTheNextLoad() async {
        let calls = CallCounter()
        let store = store(geocoder: ThrottledGeocoder(spacing: 0, lookup: { _ in
            if calls.increment() == 1 { throw URLError(.notConnectedToInternet) }
            return "5 Main St"
        }))
        await store.load()
        await store.drain()
        #expect(calls.value == 1)
        await store.load()
        await store.drain()
        #expect(!store.trips.isEmpty)
        #expect(store.trips.allSatisfy { $0.startPlace == "5 Main St" && $0.endPlace == "5 Main St" })
    }

    @Test func aSpotWithoutAnAddressIsAnAnswer() async {
        let calls = CallCounter()
        let store = store(geocoder: ThrottledGeocoder(spacing: 0, lookup: { _ in
            calls.increment()
            return nil
        }))
        await store.load()
        await store.drain()
        let first = calls.value
        #expect(first == store.trips.count * 2)
        await store.load()
        await store.drain()
        #expect(calls.value == first)
    }

    @Test func aFillUpWhoseLookupGotNoAnswerIsTriedAgainWithTheNextLoad() async {
        let calls = CallCounter()
        let stations = MockGasStationLookup(maxDistanceM: -1)
        let store = FuelStore.test(
            geocoder: ThrottledGeocoder(spacing: 0, lookup: { _ in
                if calls.increment() == 1 { throw URLError(.notConnectedToInternet) }
                return "5 Main St"
            }),
            stations: stations
        )
        await store.load()
        #expect(stations.callCount == 1)
        #expect(store.refuels.allSatisfy { $0.stationName == nil })
        await store.load()
        let located = store.refuels.filter { $0.location != nil }
        #expect(!located.isEmpty)
        #expect(located.allSatisfy { $0.stationName == "5 Main St" })
    }

    @Test func aFailedLookupLeavesTheUnknownPlace() async throws {
        let store = store(geocoder: MockGeocoder(address: nil))
        await store.load()
        await store.drain()
        #expect(!store.trips.isEmpty)
        #expect(store.trips.allSatisfy { $0.startPlace == nil && $0.endPlace == nil })
    }
}
