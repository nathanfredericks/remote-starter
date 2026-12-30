import CryptoKit
import Foundation
import HTTPTypes
import OpenAPIRuntime
import Testing
@testable import RemoteStarterKit

/// `RelayVehicleService` against a stub transport: status codes, headers, paths, bodies, the command flow and timing.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayVehicleServiceTests {
    private let now = Date(timeIntervalSince1970: 1_796_573_000)
    private let defaults = TemporaryDefaults()

    private struct Setup {
        let service: RelayVehicleService
        let transport: StubTransport
        let signer: KeychainSigningKey
        let counter: CommandCounter
        let clock: ManualClock
        let configuration: ConfigurationBox
    }

    private func make(
        configuration: RelayConfiguration = .test,
        local: AppSettings = .default,
        transport: StubTransport = StubTransport { RelayRoutes.ok($0) }
    ) -> Setup {
        let signer = KeychainSigningKey(store: InMemorySecretStore(), key: "test")
        _ = signer.generatePublicKey()
        let counter = CommandCounter(suiteName: defaults.suiteName, now: { [now] in now })
        let clock = ManualClock()
        let box = ConfigurationBox(configuration)
        let service = RelayVehicleService(
            configuration: box.provider,
            localSettings: { local },
            signer: signer,
            counter: counter,
            transport: transport,
            openWebSocket: FakeSocketOpener().opener,
            now: { [now] in now },
            clock: clock
        )
        return Setup(service: service, transport: transport, signer: signer, counter: counter, clock: clock, configuration: box)
    }

    private static let refuel = Refuel(
        id: UUID(), relayID: 1, date: Date(timeIntervalSince1970: 1_796_573_100), place: "Halifax",
        pctBefore: 20, pctAfter: 80, estimatedLitres: 30.66, priceZone: .zone(2), centsPerLitre: 154.6,
        stationName: "Irving", stationID: "station-1"
    )

    /// One call per operation, by the operation id the relay's spec gives it.
    private static let operations: [(String, @Sendable (RelayVehicleService) async throws -> Void)] = [
        ("getStatus", { _ = try await $0.status() }),
        ("postChallenge", { _ = try await $0.send(.lock) }),
        ("postOta", { try await $0.uploadFirmware(data: Data([1, 2, 3, 4]), manifest: FirmwareManifest(version: FirmwareVersion(1, 1, 1), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))) }),
        ("getMaintenance", { _ = try await $0.maintenance() }),
        ("logOilChange", { _ = try await $0.logOilChange(odometerKm: 1000, intervalKm: nil) }),
        ("getTrips", { _ = try await $0.trips(in: DateInterval(start: Date(timeIntervalSince1970: 0), duration: 60)) }),
        ("getRefuels", { _ = try await $0.refuels() }),
        ("patchRefuel", { _ = try await $0.updateRefuel(Self.refuel, actualLitres: 33, actualTotal: 51) }),
        ("getFuelPrices", { _ = try await $0.fuelPrices() }),
        ("getSettings", { _ = try await $0.settings() }),
        ("putSettings", { try await $0.saveSettings(.default) }),
        ("putPushToken", { try await $0.registerPushToken(Data(repeating: 0xAB, count: 32), kind: .alert) }),
    ]

    private func error(of call: () async throws -> Void) async -> (any Error)? {
        do {
            try await call()
            return nil
        } catch {
            return error
        }
    }

    // MARK: Errors

    @Test func everyStatusCodeMapsToTheSameErrorForEveryOperation() async {
        let expected: [(Int, RelayError)] = [
            (400, .rejected), (401, .unauthorized), (404, .deviceNotFound), (504, .unreachable),
            (500, .unreachable), (502, .unreachable), (503, .unreachable), (418, .unreachable), (403, .unreachable),
        ]
        for (operationID, call) in Self.operations {
            for (code, relayError) in expected {
                let setup = make(transport: StubTransport { request in
                    request.operationID == operationID ? (code, #"{"error":"x"}"#) : RelayRoutes.ok(request)
                })
                let thrown = await error { try await call(setup.service) }
                let wanted: RelayError = switch (operationID, code) {
                // The refuel edit answers 404 for an unknown fill-up, not an unknown device.
                case ("patchRefuel", 404): .rejected
                // It may have been saved before a proxy gave this answer.
                case ("patchRefuel", _) where relayError == .unreachable, ("logOilChange", _) where relayError == .unreachable: .timeoutUnknown
                // Only a command waits for the car.
                case ("postChallenge", 504): .timeoutUnknown
                default: relayError
                }
                #expect(thrown as? RelayError == wanted, "\(operationID) \(code)")
            }
        }
    }

    @Test func aTransportFailureIsUnreachableAndABadBodyIsInvalidResponse() async {
        for (operationID, call) in Self.operations {
            let offline = make(transport: StubTransport { _ in throw URLError(.notConnectedToInternet) })
            #expect(await error { try await call(offline.service) } as? RelayError == .unreachable, "\(operationID)")

            let garbled = make(transport: StubTransport { request in
                request.operationID == operationID ? (200, "[1,2]") : RelayRoutes.ok(request)
            })
            // A changed fill-up or an oil change with an unreadable answer may have been saved.
            let wanted: RelayError = ["patchRefuel", "logOilChange"].contains(operationID) ? .timeoutUnknown : .invalidResponse
            #expect(await error { try await call(garbled.service) } as? RelayError == wanted, "\(operationID)")
        }
    }

    @Test func anInvalidConfigurationThrowsBeforeAnyRequest() async {
        let bad: [RelayConfiguration] = [
            RelayConfiguration(),
            RelayConfiguration(relayURL: "relay.test", token: "t", deviceIDHex: RelayJSON.deviceID),
            RelayConfiguration(relayURL: "ftp://relay.test", token: "t", deviceIDHex: RelayJSON.deviceID),
            RelayConfiguration(relayURL: "https://relay.test", token: "  ", deviceIDHex: RelayJSON.deviceID),
            RelayConfiguration(relayURL: "https://relay.test", token: "t", deviceIDHex: "010203040506070"),
            RelayConfiguration(relayURL: "https://relay.test", token: "t", deviceIDHex: "01020304050607zz"),
        ]
        for configuration in bad {
            let setup = make(configuration: configuration)
            for (operationID, call) in Self.operations {
                #expect(await error { try await call(setup.service) } as? RelayError == .invalidConfiguration, "\(operationID)")
            }
            #expect(setup.transport.requests.isEmpty)
        }
    }

    @Test func cancellationPropagates() async {
        let hold = ManualClock()
        let setup = make(transport: StubTransport { _ in
            try await hold.sleep(for: .seconds(1000))
            return (200, RelayJSON.status())
        })
        let task = Task { try await setup.service.status() }
        #expect(await eventually { setup.transport.requests.count == 1 })
        task.cancel()
        let result = await task.result
        #expect(throws: CancellationError.self) { try result.get() }
    }

    @Test func requestsTimeOutOnTheInjectedClock() async throws {
        let hold = ManualClock()
        let setup = make(transport: StubTransport { _ in
            try await hold.sleep(for: .seconds(1000))
            return (200, "")
        })
        let task = Task { try await setup.service.status() }
        try #require(await eventually { setup.clock.sleeperCount == 1 })
        setup.clock.advance(by: .seconds(9))
        #expect(setup.clock.sleeperCount == 1)
        setup.clock.advance(by: .seconds(1))
        await #expect(throws: RelayError.unreachable) { try await task.value }
    }

    /// A slow answer would otherwise shorten the countdown for the rest of the run.
    @Test func aRunsEndCountsFromWhenTheStatusArrives() async throws {
        let time = WallClock(now)
        let running = RelayJSON.snapshot(vehicleState: #"{"type":"RemoteRunning","remaining_s":600}"#)
        let slow = StubTransport { _ in
            time.advance(by: 8)
            return (200, RelayJSON.status(lastSeenMsAgo: "0", snapshot: running))
        }
        let status = try await RelayHTTP(transport: slow, clock: ManualClock()).status(RelayEndpoint(.test), now: { time.date })
        #expect(status.latestSnapshot?.vehicleState == .remoteRunning(endsAt: now.addingTimeInterval(608)))
    }

    // MARK: Requests

    @Test func requestsCarryTheBearerTokenAndTheDevicePath() async throws {
        let setup = make(configuration: RelayConfiguration(relayURL: "https://relay.test/base/", token: "t0k", deviceIDHex: "01020304050607AB"))
        _ = try await setup.service.status()
        _ = try await setup.service.trips(in: DateInterval(start: Date(timeIntervalSince1970: 1_796_000_000), end: Date(timeIntervalSince1970: 1_796_600_000)))
        let requests = setup.transport.requests
        #expect(requests.map(\.request.headerFields[.authorization]) == ["Bearer t0k", "Bearer t0k"])
        #expect(requests.map(\.baseURL.absoluteString) == ["https://relay.test/base", "https://relay.test/base"])
        #expect(requests[0].request.path == "/v1/devices/01020304050607ab/status")
        #expect(requests[1].request.path == "/v1/devices/01020304050607ab/trips?from=1796000000&to=1796600000")
    }

    @Test func eachOperationMapsItsBody() async throws {
        let setup = make(local: AppSettings(run: RunSettings(minutes: 9), reminders: ReminderSettings(walkAway: .remind)))
        let service = setup.service
        #expect(try await service.status().latestSnapshot?.batteryVolts == 12.6)
        #expect(try await service.trips(in: DateInterval(start: now, duration: 1)).map(\.relayID) == [5])
        #expect(try await service.refuels().map(\.relayID) == [1])
        #expect(try await service.fuelPrices().count == 2)
        #expect(try await service.maintenance() == Maintenance(lastOilChangeKm: 123_456, oilIntervalKm: 8000))
        let settings = try await service.settings()
        #expect(settings.run.minutes == 9)
        #expect(settings.reminders.walkAwayUnlocked)
        #expect(settings.reminders.stillUnlockedAfterMinutes == 10)
    }

    /// The relay reads an omitted `unlocked_reminder_min` as off, so Off is sent by leaving the key out.
    @Test func saveSettingsLeavesOutAnOffReminder() async throws {
        let setup = make()
        var settings = AppSettings.default
        settings.reminders.stillUnlockedAfterMinutes = nil
        try await setup.service.saveSettings(settings)
        let body = try #require(setup.transport.requests("putSettings").first?.json)
        #expect(body.keys.contains("unlocked_reminder_min") == false)
        #expect(body["manual_price_tenths_cent"] == nil)
        #expect((body["climate"] as? [String: Any])?["heat_below_c"] as? Int == -5)

        settings.reminders.stillUnlockedAfterMinutes = 10
        settings.manualFuelPrice = ManualFuelPrice(centsPerLitre: 162.5)
        try await setup.service.saveSettings(settings)
        let second = try #require(setup.transport.requests("putSettings").last?.json)
        #expect(second["unlocked_reminder_min"] as? Int == 10)
        #expect(second["manual_price_tenths_cent"] as? Int == 1625)
    }

    @Test func updateRefuelReplacesBothValuesAndKeepsLocalFields() async throws {
        let setup = make()
        let updated = try await setup.service.updateRefuel(Self.refuel, actualLitres: 33, actualTotal: Decimal(string: "51.00"))
        let request = try #require(setup.transport.requests("patchRefuel").first)
        #expect(request.request.path == "/v1/devices/\(RelayJSON.deviceID)/refuels/1")
        let body = try #require(request.json)
        #expect(body["actual_litres_ml"] as? Int == 33_000)
        #expect(body["actual_total_millicents"] as? Int == 5_100_000)
        #expect(body["replace"] as? Bool == true)
        #expect(updated.id == Self.refuel.id)
        #expect(updated.place == "Halifax")
        #expect(updated.stationName == "Irving")
        #expect(updated.stationID == "station-1")
        #expect(updated.relayID == 1)

        // A cleared value is left out, which `replace` turns into a clear on the relay.
        _ = try await setup.service.updateRefuel(Self.refuel, actualLitres: nil, actualTotal: 40)
        let cleared = try #require(setup.transport.requests("patchRefuel").last?.json)
        #expect(cleared["actual_litres_ml"] == nil)
        #expect(cleared["replace"] as? Bool == true)
    }

    @Test func updateRefuelWithoutARelayIDIsRejectedWithoutARequest() async {
        let setup = make()
        var local = Self.refuel
        local.relayID = nil
        await #expect(throws: RelayError.rejected) { try await setup.service.updateRefuel(local, actualLitres: 30, actualTotal: nil) }
        #expect(setup.transport.requests.isEmpty)
    }

    @Test func uploadFirmwareSendsTheVersionAndImage() async throws {
        let setup = make()
        let log = EventLog(setup.service.hub.stream())
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 2, 3), sizeBytes: 3, sha256: Data(count: 32), signature: Data(count: 64))
        try await setup.service.uploadFirmware(data: Data([1, 2, 3]), manifest: manifest)
        let body = try #require(setup.transport.requests("postOta").first?.json)
        #expect(body["version"] as? Int == 0x01_02_03)
        #expect(body["image_base64"] as? String == "AQID")
        #expect(await eventually { log.events == [.firmware(.uploadingToRelay)] })
    }

    @Test func registerPushTokenSendsHex() async throws {
        let setup = make()
        try await setup.service.registerPushToken(Data([0xAB, 0x01]), kind: .liveActivity)
        #expect(setup.transport.requests("putPushToken").first?.json?["token_hex"] as? String == "ab01")
    }

    // MARK: Commands

    @Test func sendSignsTheCommandAndMapsTheResult() async throws {
        let setup = make(transport: StubTransport { request in
            if request.operationID == "postCommand" {
                return (200, RelayJSON.commandResponse(#"{"status":"refused","reason":"NotParked"}"#))
            }
            return RelayRoutes.ok(request)
        })
        let result = try await setup.service.send(.start(runMinutes: 15))
        #expect(result.outcome == .refused(.notParked))
        #expect(result.snapshot.batteryVolts == 12.6)

        let request = try #require(setup.transport.requests("postCommand").first?.json)
        #expect(request["req_id"] as? Int == 7)
        let wireHex = try #require(request["authenticated_command_hex"] as? String)
        let wire = try #require(CommandEncoding.bytes(hex: wireHex))
        let body = wire.dropLast(64)
        let signature = wire.suffix(64)
        let counter = try #require(setup.counter.last)
        #expect(counter == UInt64(now.timeIntervalSince1970 * 1000))
        let deviceID = try #require(CommandEncoding.bytes(hex: RelayJSON.deviceID))
        let nonce = try #require(CommandEncoding.bytes(hex: "000102030405060708090a0b0c0d0e0f"))
        let expected = try CommandEncoding.body(
            deviceID: deviceID,
            nonce: nonce,
            counter: counter,
            command: .start(runMinutes: 15)
        )
        #expect(Data(body) == expected)
        let rawKey = try #require(setup.signer.publicKey())
        let publicKey = try Curve25519.Signing.PublicKey(rawRepresentation: rawKey)
        #expect(publicKey.isValidSignature(Data(signature), for: CommandEncoding.signingMessage(body: Data(body))))
    }

    @Test func aFastAnswerAnnouncesNoWaiting() async throws {
        let setup = make()
        let log = EventLog(setup.service.hub.stream())
        _ = try await setup.service.send(.lock)
        // The 3 s timer ended with the command, so nothing is left to fire later.
        #expect(await eventually { setup.clock.sleeperCount == 0 })
        setup.clock.advance(by: .seconds(3))
        setup.service.hub.yield(.liveConnectionLost)
        #expect(await eventually { log.events == [.liveConnectionLost] })
    }

    @Test("A slow answer announces waiting once, 3 s after the command was sent", arguments: ["postChallenge", "postCommand"])
    func aSlowAnswerAnnouncesWaiting(_ slow: String) async throws {
        let gate = AsyncGate()
        let setup = make(transport: StubTransport { request in
            if request.operationID == slow { await gate.wait() }
            return RelayRoutes.ok(request)
        })
        let log = EventLog(setup.service.hub.stream())
        let task = Task { try await setup.service.send(.lock) }
        // The request's own limit and the 3 s announcement.
        try #require(await eventually { setup.transport.requests.last?.operationID == slow && setup.clock.sleeperCount == 2 })
        setup.clock.advance(by: .seconds(2))
        #expect(log.waitingForCarCount == 0)
        setup.clock.advance(by: .seconds(1))
        try #require(await eventually { log.waitingForCarCount == 1 })
        gate.open()
        #expect(try await task.value.outcome == .confirmed)
        #expect(log.waitingForCarCount == 1)
    }

    @Test func aFailedChallengeIsNeverRetriedAndAnnouncesNothing() async {
        let setup = make(transport: StubTransport { request in
            request.operationID == "postChallenge" ? (503, "") : RelayRoutes.ok(request)
        })
        let log = EventLog(setup.service.hub.stream())
        await #expect(throws: RelayError.unreachable) { try await setup.service.send(.unlock) }
        #expect(setup.transport.requests.map(\.operationID) == ["postChallenge"])
        #expect(log.waitingForCarCount == 0)
    }

    @Test func aTimedOutCommandIsNeverRetried() async {
        let setup = make(transport: StubTransport { request in
            request.operationID == "postCommand" ? (504, #"{"error":"timeout_unknown"}"#) : RelayRoutes.ok(request)
        })
        await #expect(throws: RelayError.timeoutUnknown) { try await setup.service.send(.unlock) }
        #expect(setup.transport.requests.map(\.operationID) == ["postChallenge", "postCommand"])
    }

    @Test func aConnectionLostAfterTheCommandWasSentIsUnknown() async {
        for code in [URLError.Code.networkConnectionLost, .timedOut] {
            let setup = make(transport: StubTransport { request in
                if request.operationID == "postCommand" { throw URLError(code) }
                return RelayRoutes.ok(request)
            })
            await #expect(throws: RelayError.timeoutUnknown, "\(code.rawValue)") { try await setup.service.send(.lock) }
        }
    }

    /// The app needs https and the relay doesn't do that itself, so a proxy sits in front of it.
    @Test("A proxy's error after the command was sent is unknown", arguments: [500, 502, 503, 522])
    func aProxyErrorForTheCommandIsUnknown(_ code: Int) async {
        let setup = make(transport: StubTransport { request in
            request.operationID == "postCommand" ? (code, "") : RelayRoutes.ok(request)
        })
        await #expect(throws: RelayError.timeoutUnknown) { try await setup.service.send(.start(runMinutes: 10)) }
        #expect(setup.transport.requests.map(\.operationID) == ["postChallenge", "postCommand"])
    }

    @Test("A reply to the command that can't be read is unknown", arguments: [200, 202])
    func anUnreadableReplyToTheCommandIsUnknown(_ code: Int) async {
        let setup = make(transport: StubTransport { request in
            request.operationID == "postCommand" ? (code, "[1,2]") : RelayRoutes.ok(request)
        })
        await #expect(throws: RelayError.timeoutUnknown) { try await setup.service.send(.lock) }
    }

    @Test func aCommandThatCouldNotLeaveThePhoneIsUnreachable() async {
        for code in [URLError.Code.notConnectedToInternet, .cannotFindHost, .dnsLookupFailed, .cannotConnectToHost] {
            let setup = make(transport: StubTransport { request in
                if request.operationID == "postCommand" { throw URLError(code) }
                return RelayRoutes.ok(request)
            })
            await #expect(throws: RelayError.unreachable, "\(code.rawValue)") { try await setup.service.send(.lock) }
        }
    }

    @Test func aLostConnectionOnTheChallengeIsStillUnreachable() async {
        let setup = make(transport: StubTransport { request in
            if request.operationID == "postChallenge" { throw URLError(.networkConnectionLost) }
            return RelayRoutes.ok(request)
        })
        await #expect(throws: RelayError.unreachable) { try await setup.service.send(.lock) }
        #expect(setup.transport.requests.map(\.operationID) == ["postChallenge"])
    }

    /// iOS ends a background command after about 30 seconds, and a sleeping car can take longer to wake. The relay holds
    /// the challenge all that time, so it is there, and the next press goes out.
    @Test func runningOutOfTimeWhileTheCarWakesUpDoesNotBlameTheRelay() async throws {
        let setup = make(transport: StubTransport { request in
            if request.operationID == "postChallenge" { try await Task.sleep(for: .seconds(3600)) }
            return RelayRoutes.ok(request)
        })
        let store = VehicleStore.test(service: setup.service, now: { [now] in now })
        let clock = ManualClock()
        let outside = OutsideCommands(
            store: store, notifications: RecordingNotificationPoster(), phoneLock: { .unlocked },
            holdBackgroundTime: MockBackgroundTime.hold, now: { [now] in now }, clock: clock
        )
        let sending = Task { await outside.send(.lock, from: .button) }
        try #require(await eventually { setup.transport.requests("postChallenge").count == 1 && clock.sleeperCount == 1 })
        clock.advance(by: OutsideCommands.timeLimit)
        #expect(await sending.value?.reason == CommandFeedback.timeoutUnknown.message)
        #expect(store.connection == .connected)
        #expect(setup.transport.requests("postCommand").isEmpty)

        setup.transport.respond { RelayRoutes.ok($0) }
        #expect(await outside.send(.lock, from: .button) == nil)
        #expect(setup.transport.requests("postCommand").count == 1)
    }

    @Test func aCommandThatOutlivesItsLimitIsUnknown() async throws {
        let hold = ManualClock()
        let setup = make(transport: StubTransport { request in
            if request.operationID == "postCommand" { try await hold.sleep(for: .seconds(1000)) }
            return RelayRoutes.ok(request)
        })
        let task = Task { try await setup.service.send(.lock) }
        // The command's own limit and the 3 s announcement.
        try #require(await eventually { setup.transport.requests("postCommand").count == 1 && setup.clock.sleeperCount == 2 })
        setup.clock.advance(by: .seconds(20))
        await #expect(throws: RelayError.timeoutUnknown) { try await task.value }
    }

    @Test func anUnsignedManifestThrowsTheEncodersErrorBeforeAnyRequest() async {
        let setup = make()
        let unsigned = FirmwareManifest(version: FirmwareVersion(1, 0, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data())
        await #expect(throws: RelayError.invalidConfiguration) { try await setup.service.send(.otaBegin(unsigned)) }
        #expect(setup.transport.requests.isEmpty)
    }

    @Test func aMissingSigningKeyThrowsBeforeAnyRequest() async {
        let transport = StubTransport { RelayRoutes.ok($0) }
        let service = RelayVehicleService(
            configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore()), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: transport, openWebSocket: FakeSocketOpener().opener, clock: ManualClock()
        )
        await #expect(throws: RelayError.noSigningKey) { try await service.send(.lock) }
        #expect(transport.requests.isEmpty)
    }
}

/// `RelayConnectionTester` against a stub transport.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayConnectionTesterTests {
    private func check(status: Int, deviceID: String?) async -> (ConnectionTestResult, StubTransport) {
        let transport = StubTransport(status: status, body: status == 200 ? RelayJSON.status() : #"{"error":"x"}"#)
        let tester = RelayConnectionTester(transport: transport, clock: ManualClock())
        let result = await tester.check(ConnectionCheck(relayURL: URL(string: "https://relay.test")!, token: "t0k", deviceIDHex: deviceID))
        return (result, transport)
    }

    @Test func withoutADeviceIDOnlyTheTokenMatters() async {
        #expect(await check(status: 401, deviceID: nil).0 == .unauthorized)
        #expect(await check(status: 200, deviceID: nil).0 == .ok)
        #expect(await check(status: 404, deviceID: nil).0 == .ok)
        #expect(await check(status: 500, deviceID: nil).0 == .unreachable)
        #expect(await check(status: 400, deviceID: nil).0 == .unreachable)
        let (_, transport) = await check(status: 404, deviceID: nil)
        #expect(transport.requests.first?.request.path == "/v1/devices/0000000000000000/status")
        #expect(transport.requests.first?.request.headerFields[.authorization] == "Bearer t0k")
    }

    @Test func withADeviceIDTheDeviceMatters() async {
        #expect(await check(status: 200, deviceID: RelayJSON.deviceID).0 == .ok)
        #expect(await check(status: 404, deviceID: RelayJSON.deviceID).0 == .deviceNotFound)
        #expect(await check(status: 401, deviceID: RelayJSON.deviceID).0 == .unauthorized)
        #expect(await check(status: 504, deviceID: RelayJSON.deviceID).0 == .unreachable)
        let (_, transport) = await check(status: 200, deviceID: RelayJSON.deviceID)
        #expect(transport.requests.first?.request.path == "/v1/devices/\(RelayJSON.deviceID)/status")
    }

    @Test func noAnswerIsUnreachable() async {
        let tester = RelayConnectionTester(transport: StubTransport { _ in throw URLError(.cannotConnectToHost) }, clock: ManualClock())
        #expect(await tester.check(ConnectionCheck(relayURL: URL(string: "http://relay.test")!, token: "t")) == .unreachable)
    }

    @Test func itGivesUpAfterTenSeconds() async throws {
        let clock = ManualClock()
        let hold = ManualClock()
        let tester = RelayConnectionTester(transport: StubTransport { _ in
            try await hold.sleep(for: .seconds(1000))
            return (200, "")
        }, clock: clock)
        let task = Task { await tester.check(ConnectionCheck(relayURL: URL(string: "https://relay.test")!, token: "t")) }
        try #require(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: .seconds(10))
        #expect(await task.value == .unreachable)
    }
}
