import Foundation
import HTTPTypes
import Testing
@testable import RemoteStarterKit

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct FuelInventoryTests {
    private let defaults = TemporaryDefaults()

    private func service(_ transport: StubTransport) -> RelayVehicleService {
        RelayVehicleService(configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore(), key: "fuel"),
            counter: CommandCounter(suiteName: defaults.suiteName), transport: transport,
            openWebSocket: FakeSocketOpener().opener)
    }

    @Test func authenticatedPurchaseRemoval() async throws {
        let transport = StubTransport { request in
            request.operationID == "deleteRefuel" ? (200, "true") : (200, RelayJSON.refuel)
        }
        let client = service(transport)
        let row = try await client.addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: UUID())
        let id = try #require(row.relayID)
        try await client.deleteRefuel(row)
        let request = try #require(transport.requests.last?.request)
        #expect(request.method == .delete)
        #expect(request.path == "/v1/devices/\(RelayJSON.deviceID)/refuels/\(id)")
        #expect(request.headerFields[.authorization] == "Bearer t0k")
    }

    /// nil drops the connection. The text is a reply that broke off.
    @Test(arguments: [nil, "{"] as [String?])
    func aFillUpChangeWhoseReplyIsLostIsSentOnceMore(lostReply: String?) async throws {
        let transport = StubTransport(status: 200)
        transport.respond { [unowned transport] request in
            if transport.requests(request.operationID).count == 1 {
                guard let lostReply else { throw URLError(.networkConnectionLost) }
                return (200, lostReply)
            }
            return (200, request.operationID == "deleteRefuel" ? "true" : RelayJSON.refuel)
        }
        let client = service(transport)
        let id = UUID()
        let row = try await client.addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: id)
        _ = try await client.updateRefuel(row, actualLitres: 30, actualTotal: nil)
        try await client.deleteRefuel(row)
        #expect(transport.requests.map(\.operationID)
            == ["postRefuel", "postRefuel", "patchRefuel", "patchRefuel", "deleteRefuel", "deleteRefuel"])
        #expect(transport.requests("postRefuel").allSatisfy { $0.json?["request_id"] as? String == id.uuidString })
    }

    /// The first try may have saved it, so a second try that never left the phone doesn't make it a failure.
    @Test(arguments: [URLError.Code.networkConnectionLost, .notConnectedToInternet])
    func twoLostRepliesLeaveTheFillUpUnknown(second: URLError.Code) async {
        let transport = StubTransport(status: 200)
        transport.respond { [unowned transport] _ in
            throw URLError(transport.requests.count == 1 ? .networkConnectionLost : second)
        }
        let client = service(transport)
        await #expect(throws: RelayError.timeoutUnknown) {
            _ = try await client.addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: UUID())
        }
        #expect(transport.requests.count == 2)
    }

    /// A proxy in front of the relay can answer with one after the relay has saved the fill-up.
    @Test func aServerErrorIsSentOnceMoreAndLeavesTheFillUpUnknown() async {
        let transport = StubTransport(status: 500, body: #"{"error":"x"}"#)
        let id = UUID()
        await #expect(throws: RelayError.timeoutUnknown) {
            _ = try await service(transport).addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: id)
        }
        #expect(transport.requests.count == 2)
        #expect(transport.requests.allSatisfy { $0.json?["request_id"] as? String == id.uuidString })
    }

    @Test func aRefusedOrUnsentFillUpIsNotSentAgain() async {
        let refusing = StubTransport(status: 400, body: #"{"error":"x"}"#)
        await #expect(throws: RelayError.rejected) {
            _ = try await service(refusing).addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: UUID())
        }
        #expect(refusing.requests.count == 1)
        let offline = StubTransport { _ in throw URLError(.notConnectedToInternet) }
        await #expect(throws: RelayError.unreachable) {
            _ = try await service(offline).addRefuel(date: .now, actualLitres: nil, actualTotal: 20, requestID: UUID())
        }
        #expect(offline.requests.count == 1)
    }

    /// Trying again can't help against any of these, so the form says what is wrong.
    @Test(arguments: [
        (status: 400, error: RelayError.rejected), (status: 401, error: RelayError.unauthorized), (status: 404, error: RelayError.deviceNotFound),
    ])
    func aFillUpThatIsNotSavedSaysWhy(status: Int, error: RelayError) async throws {
        let (store, caches) = try relayStore(StubTransport(status: status, body: #"{"error":"x"}"#))
        defer { try? FileManager.default.removeItem(at: caches) }
        #expect(await store.addRefuel(date: .now, draft: RefuelEditDraft(totalText: "20")) == .failed(error))
    }

    /// For a fill-up already in the list, "refused" can also mean that the relay no longer has it.
    @Test func onlyARefusedNewFillUpMayAlreadyBeInTheList() {
        #expect(FuelCopy.saveFailed(.rejected, isNew: true) == FuelCopy.alreadyListed)
        #expect(FuelCopy.saveFailed(.rejected, isNew: false) == RelayError.rejected.message.title)
        #expect(FuelCopy.saveFailed(.unauthorized, isNew: true) == RelayError.unauthorized.message.title)
    }

    @Test func authenticatedInventoryReadsAndOptionalPurchases() async throws {
        let session = #"{"session_id":1796573000000,"start_unix":100,"duration_ms":332500,"fuel_used_ml":160,"coverage_pct":95,"outcome":"running","cost_millicents":24001,"average_price_tenths_cent_per_l":1500}"#
        let transport = StubTransport { request in
            switch request.operationID {
            case "getFuelInventory":
                return (200, #"{"tank_litres":60,"litres_ml":36800,"value_millicents":5667000,"average_price_tenths_cent_per_l":1540,"current_price_tenths_cent_per_l":1599,"confidence":"estimated","active":\#(session)}"#)
            case "getIdleSessions": return (200, #"{"sessions":[\#(session)]}"#)
            case "getFuelHistory":
                return (200, #"{"entries":[{"kind":"idle","id":2,"unix":100,"delta_ml":-160,"delta_millicents":-24001,"balance_ml":10000}]}"#)
            case "postRefuel": return (200, RelayJSON.refuel)
            default: return (500, "")
            }
        }
        let client = service(transport)
        let inventory = try await client.fuelInventory()
        #expect(inventory.litres == 36.8)
        #expect(inventory.tankLitres == 60)
        #expect(inventory.valueCAD == 56.67)
        #expect(inventory.averageCentsPerLitre == 154)
        #expect(inventory.currentCentsPerLitre == 159.9)
        let active = try #require(inventory.active)
        #expect(active.id == 1_796_573_000_000)
        #expect(active.duration == 332.5)
        #expect(active.fuelUsedL == 0.16)
        #expect(active.costCAD == Decimal(string: "0.24001"))
        #expect(try await client.idleSessions() == [active])
        let rows = try await client.fuelHistory()
        #expect(rows.first?.deltaLitres == -0.16)
        #expect(rows.first?.deltaCAD == Decimal(string: "-0.24001"))
        #expect(rows.first?.balanceCAD == nil)
        let id = UUID()
        _ = try await client.addRefuel(date: Date(timeIntervalSince1970: 123), actualLitres: nil, actualTotal: 20, requestID: id)
        _ = try await client.addRefuel(date: Date(timeIntervalSince1970: 123), actualLitres: 12.51, actualTotal: nil, requestID: UUID())
        let requests = transport.requests
        #expect(requests.map { $0.request.path } == ["fuel-inventory", "idle-sessions", "fuel-inventory/history", "refuels", "refuels"].map { "/v1/devices/\(RelayJSON.deviceID)/\($0)" })
        #expect(requests.allSatisfy { $0.request.headerFields[.authorization] == "Bearer t0k" })
        #expect(requests[3].request.method == .post)
        #expect(requests[3].json?["request_id"] as? String == id.uuidString)
        #expect(requests[3].json?["actual_total_millicents"] as? Int == 2_000_000)
        #expect(requests[3].json?["actual_litres_ml"] == nil)
        #expect(requests[4].json?["actual_litres_ml"] as? Int == 12510)
        #expect(requests[4].json?["actual_total_millicents"] == nil)
    }

    private func tank(litres: Double?) -> FuelInventory {
        FuelInventory(litres: litres, confidence: .estimated, tankLitres: 51.1)
    }

    @Test("The Tank tab and Home agree on low fuel, whatever the relay's litres say", arguments: [
        (gauge: 14.0, litres: 9.0), (gauge: 14.6, litres: 9.0), (gauge: 17.5, litres: 9.0), (gauge: 17.5, litres: 7.0), (gauge: 62.0, litres: 31.7),
    ])
    func lowFuelMatchesHome(gauge: Double, litres: Double) {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.fuel = FuelReading(percent: gauge, observedAt: .now)
        let home = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: .now))
        let low = tank(litres: litres).isLow(gauge: snapshot.fuel)
        #expect(home.card.facts[0] == .fuel(percent: Int(gauge.rounded()), flagged: low))
    }

    @Test func theRelaysLitresDecideWithoutAReading() {
        #expect(tank(litres: 7).isLow(gauge: nil), "13.7 percent")
        #expect(!tank(litres: 9).isLow(gauge: nil), "17.6 percent")
        #expect(!tank(litres: nil).isLow(gauge: nil))
    }

    @Test func theTankIsNeverLessThanEmptyOrMoreThanFull() {
        #expect(tank(litres: 51.1 / 2).fraction == 0.5)
        #expect(tank(litres: -1).fraction == 0)
        #expect(tank(litres: 55).fraction == 1)
        #expect(tank(litres: nil).fraction == nil)
    }

    @Test func theRelaysTankSizeSetsTheFraction() throws {
        let sized = try RelayJSON.decode(FuelInventory.self, #"{"litres":20,"confidence":"estimated","tankLitres":40}"#)
        #expect(sized.fraction == 0.5)
        let unsized = try RelayJSON.decode(FuelInventory.self, #"{"litres":25.55,"confidence":"estimated"}"#)
        #expect(unsized.fraction == nil)
    }

    @Test("The clock runs on for 90 seconds after a reading, then goes back to what the car last said", arguments: [
        (sinceReading: 0.0, elapsed: 120, stale: false), (sinceReading: 45.0, elapsed: 165, stale: false),
        (sinceReading: 90.0, elapsed: 210, stale: false), (sinceReading: 91.0, elapsed: 120, stale: true),
        // The phone's clock is behind the relay's.
        (sinceReading: -30.0, elapsed: 120, stale: false),
    ])
    func theClockOfARunningCar(sinceReading: TimeInterval, elapsed: Int, stale: Bool) {
        let run = idleRun(.running)
        let now = run.end.addingTimeInterval(sinceReading)
        #expect(run.isRunning)
        #expect(run.isStale(at: now) == stale)
        #expect(run.elapsed(at: now) == elapsed)
    }

    @Test(arguments: IdleOutcome.allCases.filter { $0 != .running })
    func theClockOfARunThatEndedStandsStill(outcome: IdleOutcome) {
        let run = idleRun(outcome)
        let now = run.end.addingTimeInterval(3600)
        #expect(!run.isRunning)
        #expect(!run.isStale(at: now))
        #expect(run.elapsed(at: now) == 120)
    }

    private func idleRun(_ outcome: IdleOutcome) -> IdleSession {
        IdleSession(id: 1, start: Date(timeIntervalSince1970: 1000), duration: 120, coveragePct: 100, outcome: outcome)
    }

    /// The words in `crates/relay-server/src/fuel.rs` and `inventory.rs`. `unknown` is the app's own, except for the confidence.
    @Test func theRelaysWordsAreMirrored() {
        #expect(IdleOutcome.allCases.map(\.rawValue) == ["running", "takeover", "expired", "aborted", "stopped", "stalled", "fault", "unknown"])
        #expect(FuelEntryKind.allCases.map(\.rawValue) == ["trip", "idle", "refuel", "opening", "adjustment", "unknown"])
        #expect(InventoryConfidence.allCases.map(\.rawValue) == ["initial", "estimated", "uncertain", "unknown"])
    }

    @Test func aNewRelayWordReadsAsUnknownAndLosesNothingElse() throws {
        let inventory = RelayMapping.fuelInventory(try RelayJSON.decode(RelaySchemas.InventoryResponse.self, #"{"tank_litres":51.1,"litres_ml":36800,"confidence":"guessed","active":{"session_id":1,"start_unix":100,"duration_ms":800,"coverage_pct":0,"outcome":"paused"}}"#))
        #expect(inventory.confidence == .unknown)
        #expect(inventory.active?.outcome == .unknown)
        #expect(inventory.litres == 36.8)
        let history = try RelayJSON.decode(RelaySchemas.HistoryResponse.self, #"{"entries":[{"kind":"leak","id":2,"unix":100,"delta_ml":-160}]}"#)
        #expect(history.entries.map { RelayMapping.fuelHistoryEntry($0).kind } == [.unknown])
        // The saved lists hold the same words.
        let cache = try RelayJSON.decode(FuelCache.self, #"{"history":[{"kind":"leak","relayID":2,"date":0}],"sessions":[],"trips":[],"refuels":[]}"#)
        #expect(cache.history.map(\.kind) == [.unknown])
    }

    /// Otherwise the oldest months on the Fuel chart show no driving cost although the car was driven.
    @Test func tripsReachBackToTheChartsOldestMonth() async throws {
        let transport = StubTransport { RelayRoutes.ok($0) }
        let (store, caches) = try relayStore(transport)
        defer { try? FileManager.default.removeItem(at: caches) }
        await store.load()
        let oldest = try #require(store.buckets(series: .totalUsed, period: .month).first?.start)
        let path = try #require(transport.requests("getTrips").first?.request.path)
        #expect(path.contains("/trips?from=\(Int(oldest.timeIntervalSince1970))&"))
    }

    @Test("A list that won't load affects only its own totals, and they are unavailable only with nothing saved", arguments: [
        (failing: "getRefuels", affected: [FuelSeries.fillUps]),
        (failing: "getTrips", affected: [FuelSeries.drivingCost, FuelSeries.totalUsed]),
        (failing: "getIdleSessions", affected: [FuelSeries.idling, FuelSeries.totalUsed]),
    ])
    func aFailedListAffectsOnlyItsTotals(failing: String, affected: [FuelSeries]) async throws {
        let sessions = #"{"sessions":[{"session_id":7,"start_unix":100,"duration_ms":332500,"coverage_pct":95,"outcome":"takeover"}]}"#
        let good: @Sendable (StubTransport.Request) -> (Int, String) = { request in
            request.operationID == "getIdleSessions" ? (200, sessions) : RelayRoutes.ok(request)
        }
        let oneFails: StubTransport.Responder = { request in
            request.operationID == failing ? (500, "") : good(request)
        }
        let transport = StubTransport(oneFails)
        let (store, caches) = try relayStore(transport)
        defer { try? FileManager.default.removeItem(at: caches) }

        await store.load()
        for series in FuelSeries.allCases {
            #expect(store.loadFailed(series) == affected.contains(series), "\(series)")
            #expect(store.isUnavailable(series) == affected.contains(series), "\(series)")
        }

        transport.respond { good($0) }
        await store.load()
        for series in FuelSeries.allCases {
            #expect(!store.loadFailed(series), "\(series)")
            #expect(!store.isUnavailable(series), "\(series)")
        }

        transport.respond(oneFails)
        await store.load()
        for series in FuelSeries.allCases {
            #expect(store.loadFailed(series) == affected.contains(series), "\(series)")
            #expect(!store.isUnavailable(series), "\(series)")
        }
    }

    @Test func theNextLaunchShowsWhatWasSavedForThisCarOnly() async throws {
        let caches = try makeCachesFolder()
        defer { try? FileManager.default.removeItem(at: caches) }
        let refuel = Refuel(date: Date(timeIntervalSince1970: 1_796_572_000), pctBefore: 20, pctAfter: 80, estimatedLitres: 30,
                            priceZone: .zone(1), centsPerLitre: nil)
        func launch(scope: String?, refuelsError: RelayError? = nil) async -> FuelStore {
            let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: .now, latestSnapshot: Snapshot()), cacheScope: scope)
            await service.setRefuels([refuel])
            await service.setRefuelsError(refuelsError)
            let store = store(on: service, caches: caches)
            await store.load()
            return store
        }
        let first = await launch(scope: "mine")
        #expect(first.refuels == [refuel])
        let offline = await launch(scope: "mine", refuelsError: .unreachable)
        #expect(offline.refuelsLoadFailed && offline.refuels == [refuel])
        let otherCar = await launch(scope: "other", refuelsError: .unreachable)
        #expect(otherCar.refuelsLoadFailed && otherCar.refuels.isEmpty)
    }

    /// A store on the relay service, with a caches folder of its own, which the test removes.
    private func relayStore(_ transport: StubTransport) throws -> (store: FuelStore, caches: URL) {
        let caches = try makeCachesFolder()
        return (store(on: service(transport), caches: caches), caches)
    }

    private func makeCachesFolder() throws -> URL {
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        return caches
    }

    private func store(on service: any VehicleService, caches: URL) -> FuelStore {
        FuelStore.test(service: service, caches: caches, now: { Date(timeIntervalSince1970: 1_796_572_900) })
    }

    /// The zone price is known for both, and decides neither.
    @Test func aTripCostsWhatItsFuelCost() async throws {
        let cost = #""inventory_cost_millicents":154600"#
        let unknown = RelayJSON.trip.replacingOccurrences(of: cost, with: #""inventory_cost_millicents":null"#)
        let known = RelayJSON.trip.replacingOccurrences(
            of: cost, with: #""inventory_cost_millicents":150001,"average_price_tenths_cent_per_l":1500"#
        )
        let transport = StubTransport(status: 200, body: #"{"trips":[\#(unknown),\#(known)]}"#)
        let trips = try await service(transport).trips(in: .init(start: .now, duration: 1))
        #expect(trips[0].costCAD == nil)
        #expect(trips[1].costCAD == Decimal(string: "1.50001"))
        #expect(trips[1].averageCentsPerLitre == 150)
        #expect(trips[1].centsPerLitre == 154.6)
    }

    @Test func pollingDoesNotRequireFuelViewAndCacheStripsActive() async throws {
        var initial = PreviewFixtures.baseSnapshot()
        initial.vehicleState = .remoteRunning(endsAt: Date().addingTimeInterval(300))
        let clock = ManualClock()
        let h = Harness(initial: initial, clock: clock)
        await h.boot()
        defer { h.store.stop() }
        #expect(await eventually { h.store.fuel.activeIdleSession != nil })
        let url = URL.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: url) }
        let sessions = try await h.service.idleSessions()
        let history = try await h.service.fuelHistory()
        FuelCache(inventory: h.store.fuel.inventory, history: history, sessions: sessions, trips: [], refuels: []).save(url)
        let copy: FuelCache = try #require(CacheFile.read(url))
        #expect(copy.inventory?.active == nil)
        #expect(copy.sessions == sessions)
        #expect(copy.history == history)
        let prior = h.store.fuel.activeIdleSession
        await h.service.setConnection(.unreachable)
        await h.store.fuel.refreshInventory()
        #expect(h.store.fuel.inventoryLoadFailed)
        #expect(h.store.fuel.activeIdleSession == prior)
        await h.service.setConnection(.connected)
        await h.service.simulateKeyTakeover()
        #expect(await eventually { h.store.fuel.activeIdleSession == nil })
        #expect(await eventually { clock.sleeperCount > 0 })
        clock.advance(by: .seconds(1))
        #expect(await eventually { h.store.fuel.hasLoaded })
        #expect(!h.store.fuel.idleSessions.isEmpty)
        #expect(h.store.fuel.activeIdleSession == nil)
    }

    /// The time is up a few seconds before the car reports the end, and the card changes only then.
    @Test func aRunKeepsItsLastReadingUntilTheCarReportsTheEnd() async {
        let run = idleRun(.running)
        let time = WallClock(run.end)
        let clock = ManualClock()
        let service = StubVehicleService(status: DeviceStatus(online: true))
        await service.setInventory(FuelInventory(litres: 30, confidence: .estimated, active: run))
        let store = FuelStore.test(service: service, now: { time.date }, clock: clock)
        defer { store.stop() }
        let endsAt = time.date.addingTimeInterval(4)
        store.runChanged(endsAt: endsAt)
        #expect(await eventually { store.activeIdleSession == run && clock.sleeperCount == 1 })

        time.advance(by: 5)
        clock.advance(by: .seconds(5))
        for _ in 0..<20 { await Task.yield() }
        #expect(store.activeIdleSession == run)
        #expect(clock.sleeperCount == 0, "the relay is no longer asked every few seconds")

        // The relay already has the finished run, and hands out the car's last snapshot once more.
        await service.setInventory(FuelInventory(litres: 29.8, confidence: .estimated))
        await store.refreshInventory()
        store.runChanged(endsAt: endsAt)
        #expect(store.inventory?.litres == 29.8)
        #expect(store.activeIdleSession == run)

        store.runChanged(endsAt: nil)
        #expect(store.activeIdleSession == nil)
    }

    /// The relay couldn't be asked during the run, so there is no reading to say which run it was.
    @Test func aRunWithoutAReadingStillBringsItsRecord() async {
        let time = WallClock(Date(timeIntervalSince1970: 1_796_573_000))
        let clock = ManualClock()
        let store = FuelStore.test(service: StubVehicleService(status: DeviceStatus(online: true)), now: { time.date }, clock: clock)
        defer { store.stop() }
        store.runChanged(endsAt: time.date.addingTimeInterval(4))
        #expect(await eventually { clock.sleeperCount == 1 })
        time.advance(by: 5)
        clock.advance(by: .seconds(5))
        #expect(await eventually { clock.sleeperCount == 0 })

        store.runChanged(endsAt: nil)
        #expect(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: .seconds(1))
        #expect(await eventually { store.hasLoaded })
    }

    /// The demo launch `-DebugFixture running` never starts the store, so the fixture itself starts the readings.
    @Test func theRunningFixtureShowsWhatTheRunHasUsed() async {
        let store = PreviewStore.make(.running)
        defer { store.stop() }
        #expect(await eventually { store.fuel.activeIdleSession != nil })
        let parked = PreviewStore.make(.parkedLocked)
        await parked.fuel.refreshInventory()
        #expect(parked.fuel.inventory != nil && parked.fuel.activeIdleSession == nil)
    }

    @Test func missingTimestampIsUnknownAndOldResponsesDecode() throws {
        let json = #"{"sessions":[{"session_id":1,"start_unix":0,"duration_ms":800,"coverage_pct":0,"outcome":"expired","timestamp_estimated":true},{"session_id":2,"start_unix":123,"duration_ms":300,"coverage_pct":0,"outcome":"expired"}]}"#
        let runs = try RelayJSON.decode(RelaySchemas.SessionsResponse.self, json).sessions.map(RelayMapping.idleSession)
        #expect(!runs[0].hasKnownStart)
        #expect(runs[0].timestampEstimated == true)
        #expect(runs[1].hasKnownStart)
        #expect(runs[1].timestampEstimated == nil)
        #expect(runs.allSatisfy { $0.costCAD == nil && $0.fuelUsedL == nil })
    }

    @Test func retryAndRollups() async {
        let store = FuelStore.test()
        let id = UUID()
        let date = Date()
        for _ in 0..<2 {
            #expect(await store.addRefuel(date: date, draft: .init(litresText: "", totalText: "20"), requestID: id) == .done)
        }
        await store.drain()
        #expect(store.refuels.filter { $0.date == date }.count == 1)
        let driving = store.buckets(series: .drivingCost, period: .month)
        let idle = store.buckets(series: .idling, period: .month)
        let total = store.buckets(series: .totalUsed, period: .month)
        #expect(FuelRollup.total(idle) > 0)
        #expect(FuelRollup.total(total) == FuelRollup.total(idle) + FuelRollup.total(driving))
    }
}
