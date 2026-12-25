import Foundation
import HTTPTypes
import Testing
@testable import RemoteStarterKit

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct DistanceTests {
    private let defaults = TemporaryDefaults()

    @Test func mockRangeExcludesEnd() async throws {
        let store = Harness().store
        await store.distance.load()
        let samples = try #require(store.distance.history).sorted { $0.start < $1.start }
        let first = try #require(samples.first)
        let next = try #require(samples.first { $0.start > first.start })
        let rows = try await store.distance.trips(in: .init(start: first.start, end: next.start))
        #expect(rows.contains { $0.relayID == first.id })
        #expect(rows.allSatisfy { $0.start == first.start })
        #expect(!store.fuel.hasLoaded)
    }

    /// The Distance screen is reviewed on the mock car, so it has to reach every state.
    @Test func theMockShowsEveryStateOfTheDistanceHistory() async throws {
        let now = Date(timeIntervalSinceReferenceDate: 785_000_000)
        func samples(_ fuelLoad: FuelLoadBehavior) async throws -> [DistanceSample] {
            try await MockVehicleService(timeScale: 2000, now: { now }, fuelLoad: fuelLoad).distanceHistory()
        }
        let history = try await samples(.normal)
        let month = DistancePeriod(history, date: now, yearly: false, now: now)
        let year = DistancePeriod(history, date: now, yearly: true, now: now)
        #expect(month.comparison != nil && year.comparison != nil)
        #expect(Set(history.map(\.quality)) == [.odometer, .estimated, .legacy])
        let previous = try #require(year.previous)
        let lastYear = DistancePeriod(history, date: previous, yearly: true, now: now)
        #expect(lastYear.buckets.contains { $0.selectable && $0.samples.isEmpty }, "a month without trips")
        let oldest = try #require(lastYear.previous)
        #expect(DistancePeriod(history, date: oldest, yearly: true, now: now).trackingStart != nil)
        let doubtful = try await samples(.uncertain)
        #expect(Set(doubtful.map(\.quality)).isSuperset(of: [.incomplete, .unavailable]))
    }

    @Test func authenticatedHistoryCacheAndRecovery() async throws {
        let token = UUID().uuidString
        let config = RelayConfiguration(relayURL: "https://relay.test", token: token, deviceIDHex: RelayJSON.deviceID)
        let transport = StubTransport(status: 200, body: #"{"trips":[{"trip_id":1,"start_unix":123,"distance_m":500,"distance_quality":"estimated"}]}"#)
        let service = RelayVehicleService(configuration: { config }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore(), key: "distance"),
            counter: CommandCounter(suiteName: defaults.suiteName), transport: transport,
            openWebSocket: FakeSocketOpener().opener)
        let otherScope = try RelayEndpoint(.test).cacheScope
        #expect(service.cacheScope != nil && service.cacheScope != otherScope)
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: caches) }
        let first = VehicleStore.test(service: service, caches: caches)
        await first.distance.load()
        let request = try #require(transport.requests.first?.request)
        #expect(request.path == "/v1/devices/\(RelayJSON.deviceID)/distance-history")
        #expect(request.headerFields[.authorization] == "Bearer \(token)")
        #expect(first.distance.history == [DistanceSample(id: 1, start: Date(timeIntervalSince1970: 123),
                                                        metres: 500, quality: .estimated)])
        let store = VehicleStore.test(service: service, caches: caches)
        transport.respond { _ in (500, "") }
        await store.distance.load()
        #expect(store.distance.loadFailed)
        #expect(store.distance.updatedAt == first.distance.updatedAt)
        #expect(store.distance.history == first.distance.history)
        transport.respond { _ in (404, "") }
        await store.distance.load()
        #expect(!store.distance.unsupported)
        #expect(store.distance.loadFailed)
        transport.respond { request in
            request.operationID == "getDistanceHistory" ? (404, "") : (200, RelayJSON.status())
        }
        await store.distance.load()
        #expect(store.distance.unsupported)
        #expect(!store.distance.loadFailed)
        let (started, signal) = AsyncStream<Void>.makeStream()
        let (release, gate) = AsyncStream<Void>.makeStream()
        transport.respond { _ in
            signal.finish()
            for await _ in release {}
            return (200, #"{"trips":[{"trip_id":2,"start_unix":456,"distance_m":1,"distance_quality":"legacy"}]}"#)
        }
        let (finished, end) = AsyncStream<Void>.makeStream()
        Task {
            await store.distance.load()
            end.finish()
        }
        for await _ in started {}
        transport.respond { request in
            request.operationID == "getDistanceHistory" ? (200, #"{"trips":[]}"#) : (200, RelayJSON.status())
        }
        await store.refresh()
        await store.drainSideEffects()
        gate.finish()
        // A task's `value` ignores the time limit, so this waits on a stream.
        for await _ in finished {}
        let saved: DistanceCache? = store.distance.url.flatMap(CacheFile.read)
        #expect(saved?.samples == [])
        #expect(store.distance.history == [])
        #expect(!store.distance.unsupported)
    }
}
