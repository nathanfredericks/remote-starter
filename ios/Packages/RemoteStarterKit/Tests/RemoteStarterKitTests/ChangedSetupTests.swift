import Foundation
import Testing
@testable import RemoteStarterKit

/// Another relay, token or car, or a reset: nothing of the old car stays, and nothing about it comes back.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ChangedSetupTests {
    private struct Rig {
        let store: VehicleStore
        let service: RelayVehicleService
        let configuration: ConfigurationBox
        let transport: StubTransport
        let opener: FakeSocketOpener
        let live: RecordingLiveActivityController
        let poster: RecordingNotificationPoster
        let geofence: MockParkedGeofence
        let settings: InMemorySettingsPersistence
        let caches: URL

        var cachedFiles: [String] { (try? FileManager.default.contentsOfDirectory(atPath: caches.path(percentEncoded: false))) ?? [] }
    }

    private let defaults = TemporaryDefaults()
    private let mine = AppSettings(run: RunSettings(minutes: 7), reminders: ReminderSettings(walkAway: .remind))

    private func make(stations: any GasStationLookup = MockGasStationLookup()) throws -> Rig {
        let configuration = ConfigurationBox()
        let transport = StubTransport { request in
            request.operationID == "getDistanceHistory" ? (200, #"{"trips":[]}"#) : RelayRoutes.ok(request)
        }
        let opener = FakeSocketOpener()
        let live = RecordingLiveActivityController()
        let poster = RecordingNotificationPoster()
        let geofence = MockParkedGeofence()
        let settings = InMemorySettingsPersistence()
        settings.saveAppSettings(mine)
        let caches = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        let signer = KeychainSigningKey(store: InMemorySecretStore(), key: "setup")
        _ = signer.generatePublicKey()
        let service = RelayVehicleService(
            configuration: configuration.provider, localSettings: { .default },
            signer: signer, counter: CommandCounter(suiteName: defaults.suiteName),
            transport: transport, openWebSocket: opener.opener
        )
        let store = VehicleStore.test(
            service: service, liveActivity: live, notifications: poster, settings: settings, geofence: geofence, stations: stations,
            caches: caches
        )
        return Rig(
            store: store, service: service, configuration: configuration, transport: transport, opener: opener,
            live: live, poster: poster, geofence: geofence, settings: settings, caches: caches
        )
    }

    private var otherCar: RelayConfiguration {
        RelayConfiguration(relayURL: "https://relay.test", token: "t0k", deviceIDHex: "a1b2c3d4e5f60718")
    }

    /// Answers `operation` with `status` only once the gate opens.
    private func hold(_ operation: String, status: Int = 200, in rig: Rig) -> AsyncGate {
        let gate = AsyncGate()
        rig.transport.respond { request in
            guard request.operationID == operation else { return RelayRoutes.ok(request) }
            await gate.wait()
            return status == 200 ? RelayRoutes.ok(request) : (status, "")
        }
        return gate
    }

    // MARK: Forgetting the car

    @Test func aResetLeavesNothingOfTheCarBehind() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let store = rig.store
        store.start()
        #expect(await eventually { store.status != nil && rig.opener.sockets.first?.isWaiting == true })
        await store.fuel.load()
        await store.distance.load()
        rig.service.hub.yield(.alert(.fault(.midRunStall), PreviewFixtures.baseSnapshot(), raisedAt: nil))
        #expect(await eventually { store.lastFault != nil && store.address != nil && store.weather != nil && rig.geofence.circle != nil })
        await store.drainSideEffects()
        #expect(!store.fuel.trips.isEmpty && !store.fuel.refuels.isEmpty && !store.fuel.prices.isEmpty && store.distance.history != nil)
        #expect(rig.cachedFiles.count == 2)
        try Data().write(to: rig.caches.appending(path: "other.json"))

        let liveCalls = await rig.live.calls
        rig.settings.reset()
        rig.configuration.set(.empty)
        await store.forgetCar()
        await store.drainSideEffects()
        #expect(store.status == nil && store.lastFault == nil && store.address == nil && store.weather == nil)
        #expect(store.fuel.trips.isEmpty && store.fuel.refuels.isEmpty && store.fuel.prices.isEmpty && store.distance.history == nil)
        #expect(!store.fuel.hasLoaded)
        #expect(store.appSettings == .default)
        #expect(rig.geofence.circle == nil)
        #expect(rig.cachedFiles == ["other.json"])
        #expect(await rig.live.calls == liveCalls + [.endLeftovers])
        #expect(await eventually { rig.opener.sockets.first?.isClosed == true }, "without waiting for the heartbeat")
        #expect(rig.opener.sockets.count == 1)
    }

    @Test func aChangedSetupStartsAgainWithThePhonesOwnSettings() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let store = rig.store
        store.start()
        defer { store.stop() }
        #expect(await eventually { store.status != nil && rig.geofence.circle != nil && rig.opener.sockets.first?.isWaiting == true })

        rig.configuration.set(otherCar)
        await store.forgetCar()
        #expect(store.status == nil)
        #expect(rig.geofence.circle == nil)
        #expect(store.appSettings == mine)
        #expect(await eventually { rig.opener.sockets.first?.isClosed == true })
        #expect(await eventually { rig.opener.requests.last?.url?.path().contains(otherCar.deviceIDHex) == true })

        store.start()
        #expect(await eventually { store.status != nil && rig.geofence.circle != nil })
    }

    /// It has left the feed, but the store hasn't come round to it yet.
    @Test func anEventStillWaitingIsDropped() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let store = rig.store
        store.start()
        #expect(await eventually { store.status != nil })
        rig.configuration.set(.empty)
        rig.service.hub.yield(.telemetry(PreviewFixtures.baseSnapshot()))
        await store.forgetCar()
        await store.drainSideEffects()
        #expect(store.status == nil)
    }

    @Test func theNextCarDoesNotStartWithTheOldOnesFailures() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let store = rig.store
        func failures() -> [Bool] {
            [
                store.fuel.inventoryLoadFailed, store.fuel.historyLoadFailed, store.fuel.idleSessionsLoadFailed,
                store.fuel.tripsLoadFailed, store.fuel.refuelsLoadFailed, store.fuel.pricesLoadFailed,
            ]
        }
        rig.transport.respond { _ in (500, "") }
        await store.fuel.load()
        #expect(failures() == Array(repeating: true, count: 6))
        rig.configuration.set(otherCar)
        await store.forgetCar()
        #expect(failures() == Array(repeating: false, count: 6))
    }

    /// The same relay and car set up again right after a reset have the same fill-ups.
    @Test func aStationLookupStopsWhenTheCarIsForgotten() async throws {
        let stations = GatedStations()
        let rig = try make(stations: stations)
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let store = rig.store
        let second = RelayJSON.refuel.replacingOccurrences(of: #""refuel_id":1"#, with: #""refuel_id":2"#)
        rig.transport.respond { request in
            guard request.operationID == "getRefuels" else { return RelayRoutes.ok(request) }
            return (200, #"{"refuels":[\#(RelayJSON.refuel),\#(second)],"calibration_factor":1.0,"calibration_samples":0}"#)
        }
        let loading = Task { await store.fuel.load() }
        try #require(await eventually { await stations.lookups == 1 })
        await store.forgetCar()
        stations.gate.open()
        await loading.value
        #expect(await stations.lookups == 1)
        await store.fuel.load()
        #expect(store.fuel.refuels.count == 2)
        #expect(store.fuel.refuels.allSatisfy { $0.stationName != nil })
    }

    // MARK: Late replies

    @Test("A status about the old car is dropped, and so is its error", arguments: [200, 401])
    func aLateStatusIsDropped(status: Int) async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let gate = hold("getStatus", status: status, in: rig)
        let refresh = Task { await rig.store.refresh() }
        try #require(await eventually { rig.transport.requests("getStatus").count == 1 })
        rig.configuration.set(otherCar)
        gate.open()
        await refresh.value
        #expect(rig.store.status == nil)
        #expect(rig.store.connection == .loading)
    }

    @Test("A command's late answer says nothing about the new car", arguments: [200, 504])
    func aLateCommandAnswerIsDropped(status: Int) async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        await rig.store.refresh()
        let gate = hold("postCommand", status: status, in: rig)
        let sending = rig.store.perform(.lock)
        try #require(await eventually { rig.transport.requests("postCommand").count == 1 })
        rig.configuration.set(otherCar)
        gate.open()
        await sending.value
        #expect(rig.store.phase == .idle)
        #expect(rig.store.completed == nil)
        #expect(rig.store.lastResult == nil)
        #expect(rig.store.activity.isEmpty)
    }

    /// Siri and the Lock Screen buttons take no failure as done.
    @Test func aLateAnswerToAnOutsideCommandIsUnknown() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let outside = OutsideCommands(
            store: rig.store, notifications: rig.poster, phoneLock: { .unlocked }, holdBackgroundTime: MockBackgroundTime.hold
        )
        let gate = hold("postCommand", in: rig)
        let sending = Task { await outside.send(.lock, from: .siri) }
        try #require(await eventually { rig.transport.requests("postCommand").count == 1 })
        rig.configuration.set(otherCar)
        gate.open()
        #expect(await sending.value?.mayHaveWorked == true)
    }

    /// Otherwise the Lock Screen shows a car again right after the reset.
    @Test func aLateAnswerToAButtonLeavesTheLockScreenClear() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let storage = GlanceStorage(suiteName: defaults.suiteName)
        let glance = GlancePublisher(storage: storage, reload: {})
        let outside = OutsideCommands(
            store: rig.store, notifications: rig.poster, glance: glance, phoneLock: { .unlocked },
            holdBackgroundTime: MockBackgroundTime.hold
        )
        let gate = hold("postCommand", in: rig)
        let sending = Task { await outside.send(.lock, from: .button) }
        try #require(await eventually { rig.transport.requests("postCommand").count == 1 })
        #expect(storage.load()?.state.press?.status == .sending)
        // What the app does after a reset.
        rig.configuration.set(.empty)
        await rig.store.forgetCar()
        glance.clear()
        gate.open()
        _ = await sending.value
        #expect(storage.load() == nil)
    }

    @Test func aLateAnswerToAnAutomaticLockSaysNothing() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        let gate = AsyncGate()
        let unlocked = RelayJSON.status(snapshot: RelayJSON.snapshot(doorsMask: 0, lockState: "Unlocked"))
        rig.transport.respond { request in
            if request.operationID == "getStatus" { return (200, unlocked) }
            if request.operationID == "postCommand" { await gate.wait() }
            return RelayRoutes.ok(request)
        }
        rig.store.saveSettings(AppSettings(reminders: ReminderSettings(walkAway: .lock)))
        let walkingAway = Task { await rig.store.handleWalkedAway() }
        try #require(await eventually { rig.transport.requests("postCommand").count == 1 })
        rig.configuration.set(otherCar)
        gate.open()
        await walkingAway.value
        #expect(await rig.poster.notifications.isEmpty)
    }

    @Test("Firmware uploaded to the old relay is not installed on the new car, and a failed upload says nothing about it", arguments: [200, 401])
    func aLateFirmwareUploadIsDropped(status: Int) async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        await rig.store.refresh()
        let gate = hold("postOta", status: status, in: rig)
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))
        let installing = Task { await rig.store.installFirmware(data: Data(count: 4), manifest: manifest) }
        try #require(await eventually { rig.transport.requests("postOta").count == 1 })
        rig.configuration.set(otherCar)
        gate.open()
        await installing.value
        #expect(rig.transport.requests("postCommand").isEmpty)
        #expect(rig.store.firmwareOutcome == nil)
        #expect(rig.store.connection == .connected)
    }

    @Test func aLateFirmwareCancelIsDropped() async throws {
        let rig = try make()
        defer { try? FileManager.default.removeItem(at: rig.caches) }
        await rig.store.refresh()
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))
        await rig.store.installFirmware(data: Data(count: 4), manifest: manifest)
        let gate = hold("postCommand", in: rig)
        let cancelling = Task { await rig.store.abortFirmware() }
        try #require(await eventually { rig.transport.requests("postCommand").count == 2 })
        rig.configuration.set(otherCar)
        gate.open()
        await cancelling.value
        #expect(rig.store.firmwareOutcome == nil, "or the new car's firmware news would be ignored")
    }
}

/// Finds a station for every fill-up, once the gate is open.
private actor GatedStations: GasStationLookup {
    nonisolated let gate = AsyncGate()
    private(set) var lookups = 0

    func nearestStation(to coordinate: Coordinate) async -> GasStation? {
        lookups += 1
        await gate.wait()
        return GasStation(name: "Irving")
    }
}
