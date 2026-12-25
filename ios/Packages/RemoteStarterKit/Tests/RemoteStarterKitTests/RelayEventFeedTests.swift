import Foundation
import HTTPTypes
import Synchronization
import Testing
@testable import RemoteStarterKit

/// The WebSocket loop against a stub transport, fake sockets and a clock that only moves when told.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayEventFeedTests {
    private let now = Date(timeIntervalSince1970: 1_796_573_000)
    private let defaults = TemporaryDefaults()

    private struct Setup {
        let feed: RelayEventFeed
        let transport: StubTransport
        let opener: FakeSocketOpener
        let clock: ManualClock
        let configuration: ConfigurationBox
        let log: EventLog

        func socket(_ index: Int) -> FakeSocket? {
            let sockets = opener.sockets
            return sockets.indices.contains(index) ? sockets[index] : nil
        }

        /// Connected on socket `index`: it waits for frames and only the 60 s heartbeat (due at `heartbeatAt`) waits.
        func connected(_ index: Int, heartbeatAt: Duration) async -> Bool {
            await eventually { socket(index)?.isWaiting == true && clock.deadlines == [heartbeatAt] }
        }

        var statusRequests: Int { transport.requests("getStatus").count }
    }

    private func make(
        configuration: RelayConfiguration = .test, transport: StubTransport = StubTransport { RelayRoutes.ok($0) },
        openSocket: RelayWebSocketOpener? = nil
    ) -> Setup {
        let hub = EventHub()
        let log = EventLog(hub.stream())
        let clock = ManualClock()
        let opener = FakeSocketOpener()
        let box = ConfigurationBox(configuration)
        let feed = RelayEventFeed(.init(
            configuration: box.provider,
            http: RelayHTTP(transport: transport, clock: clock),
            openSocket: openSocket ?? opener.opener,
            hub: hub,
            now: { [now] in now }
        ))
        return Setup(feed: feed, transport: transport, opener: opener, clock: clock, configuration: box, log: log)
    }

    private func snapshot(_ json: String = RelayJSON.snapshot()) throws -> Snapshot {
        RelayMapping.snapshot(try RelayJSON.decode(RelaySchemas.TelemetrySnapshotDto.self, json), now: now)
    }

    private func frame(alert: String, raised: String = "null") -> String {
        #"{"type":"alert","device_id":"\#(RelayJSON.deviceID)","alert":\#(alert),"snapshot":\#(RelayJSON.snapshot()),"raised_unix":\#(raised)}"#
    }

    // MARK: Frames

    @Test func statusComesFirstThenFramesMap() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        let request = try #require(setup.opener.requests.first)
        #expect(request.url?.absoluteString == "wss://relay.test/v1/devices/\(RelayJSON.deviceID)/ws")
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer t0k")

        let socket = try #require(setup.socket(0))
        let last = RelayJSON.snapshot(vbatMv: 12_000)
        for text in [
            #"{"type":"telemetry","device_id":"\#(RelayJSON.deviceID)","snapshot":\#(RelayJSON.snapshot())}"#,
            "not json at all",
            #"{"type":"brand_new_frame","x":1}"#,
            frame(alert: #"{"kind":"ota_completed","firmware_version":66048}"#, raised: "1796572900"),
            frame(alert: #"{"kind":"fault","fault":"OtaRolledBack"}"#, raised: "1796572950"),
            frame(alert: #"{"kind":"teleported","distance_km":5}"#),
            #"{"type":"trip_recorded","device_id":"\#(RelayJSON.deviceID)","trip":\#(RelayJSON.trip)}"#,
            #"{"type":"refuel_detected","device_id":"\#(RelayJSON.deviceID)","refuel":\#(RelayJSON.refuel)}"#,
            #"{"type":"prices_updated","prices":\#(RelayJSON.prices)}"#,
            #"{"type":"operator_alert","message":"price scrape failed"}"#,
            #"{"type":"telemetry","device_id":"\#(RelayJSON.deviceID)","snapshot":\#(last)}"#,
        ] {
            socket.push(text)
        }

        let lastSnapshot = try snapshot(last)
        #expect(await eventually { setup.log.events.last == .telemetry(lastSnapshot) })
        let status = RelayMapping.status(try RelayJSON.decode(RelaySchemas.DeviceShadowDto.self, RelayJSON.status()), now: now)
        let parked = try snapshot()
        #expect(setup.log.events == [
            .status(status),
            .status(status),
            .telemetry(parked),
            .alert(.otaCompleted(version: FirmwareVersion(1, 2, 0)), parked, raisedAt: Date(timeIntervalSince1970: 1_796_572_900)),
            .firmware(.completed(FirmwareVersion(1, 2, 0))),
            .alert(.fault(.otaRolledBack), parked, raisedAt: Date(timeIntervalSince1970: 1_796_572_950)),
            .firmware(.rolledBack(to: FirmwareVersion(1, 2, 0))),
            .replayedAlert(.unknown),
            .fuelDataChanged,
            .fuelDataChanged,
            .fuelDataChanged,
            .telemetry(lastSnapshot),
        ])
        // Bad frames never close the connection.
        #expect(!socket.isClosed)
        #expect(setup.opener.sockets.count == 1)
    }

    @Test func aRollbackBeforeAnyCompletedUpdateReportsNoVersion() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        try #require(setup.socket(0)).push(frame(alert: #"{"kind":"fault","fault":"OtaRolledBack"}"#, raised: "1796572950"))
        #expect(await eventually { setup.log.events.last == .firmware(.rolledBack(to: nil)) })
    }

    @Test func aFailedVerificationEndsTheInstallWithoutARollback() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        try #require(setup.socket(0)).push(frame(alert: #"{"kind":"fault","fault":"OtaVerifyFailed"}"#, raised: "1796572950"))
        #expect(await eventually { setup.log.events.last == .firmware(.notInstalled) })
    }

    @Test func anAlertWithNoRaisedTimeIsAReplayAndNeverTouchesTheInstall() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        let socket = try #require(setup.socket(0))
        socket.push(frame(alert: #"{"kind":"ota_completed","firmware_version":66048}"#))
        socket.push(frame(alert: #"{"kind":"fault","fault":"OtaVerifyFailed"}"#))
        socket.push(frame(alert: #"{"kind":"teleported","distance_km":5}"#))
        #expect(await eventually { setup.log.events.count == 5 })
        #expect(setup.log.events.suffix(3) == [
            .replayedAlert(.otaCompleted(version: FirmwareVersion(1, 2, 0))),
            .replayedAlert(.fault(.otaVerifyFailed)),
            .replayedAlert(.unknown),
        ])
    }

    @Test func anOldAlertIsPassedOnWithItsTimeButDoesNotMoveTheInstall() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        let old = 1_796_573_000 - Int(AlertEvent.staleAge) - 60
        try #require(setup.socket(0)).push(frame(alert: #"{"kind":"ota_completed","firmware_version":66048}"#, raised: "\(old)"))
        #expect(await eventually { setup.log.events.count == 3 })
        #expect(setup.log.events.last == .alert(.otaCompleted(version: FirmwareVersion(1, 2, 0)), try snapshot(), raisedAt: Date(timeIntervalSince1970: Double(old))))
    }

    // MARK: A status on its way

    /// The relay sends nothing when the socket opens, so only a status asked for after that can show what changed before.
    @Test func whatChangedWhileTheSocketOpenedShowsAtOnce() async throws {
        let transport = StubTransport { RelayRoutes.ok($0) }
        let setup = make(transport: transport, openSocket: { _ in
            transport.respond { _ in (200, RelayJSON.status(snapshot: RelayJSON.snapshot(lockState: "Unlocked"))) }
            return FakeSocket()
        })
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await eventually { setup.log.statuses.map(\.latestSnapshot?.lockState) == [.locked, .unlocked] })
    }

    /// The relay may have answered before the car sent the frame, so the answer would put older news back.
    @Test func aStatusOvertakenByALiveFrameIsNotPassedOn() async throws {
        let telemetry = #"{"type":"telemetry","device_id":"\#(RelayJSON.deviceID)","snapshot":\#(RelayJSON.snapshot())}"#
        let knownAlert = frame(alert: #"{"kind":"fault","fault":"MidRunStall"}"#, raised: "1796572950")
        let unknownAlert = frame(alert: #"{"kind":"teleported","distance_km":5}"#, raised: "1796572950")
        for overtaking in [telemetry, knownAlert, unknownAlert] {
            // The relay did answer, so a lost connection still clears.
            #expect(try await eventAfterStatus(overtakenBy: overtaking) == .connection(.connected))
        }
    }

    /// The store only logs an old alert, so the status is still the newest there is.
    @Test func aStatusIsPassedOnWhenOnlyAnOldAlertCameIn() async throws {
        let raised = 1_796_573_000 - Int(AlertEvent.staleAge) - 60
        let old = frame(alert: #"{"kind":"fault","fault":"MidRunStall"}"#, raised: "\(raised)")
        let status = RelayMapping.status(try RelayJSON.decode(RelaySchemas.DeviceShadowDto.self, RelayJSON.status()), now: now)
        #expect(try await eventAfterStatus(overtakenBy: old) == .status(status))
    }

    /// Delivers `frame` while the heartbeat waits for its status, then lets the status in. Returns what the feed says then.
    private func eventAfterStatus(overtakenBy frame: String) async throws -> VehicleEvent? {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        let requests = setup.statusRequests
        try #require(await eventually { setup.log.events.count == requests })

        let reply = AsyncGate()
        setup.transport.respond { request in
            await reply.wait()
            return RelayRoutes.ok(request)
        }
        setup.clock.advance(by: .seconds(60))
        #expect(await eventually { setup.statusRequests == requests + 1 })
        try #require(setup.socket(0)).push(frame)
        #expect(await eventually { setup.log.events.count == requests + 1 })
        reply.open()
        #expect(await eventually { setup.log.events.count == requests + 2 })
        return setup.log.events.last
    }

    // MARK: Failures

    @Test func anUnknownDeviceIsReportedAndNoSocketOpens() async {
        let setup = make(transport: StubTransport(status: 404, body: #"{"error":"unknown device"}"#))
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await eventually { setup.clock.deadlines == [.seconds(1)] })
        #expect(await eventually { setup.log.events == [.connection(.deviceNotFound), .liveConnectionLost] })
        setup.clock.advance(by: .seconds(1))
        #expect(await eventually { setup.clock.deadlines == [.seconds(3)] })
        #expect(setup.statusRequests == 2)
        #expect(await eventually { setup.log.connectionStates == [.deviceNotFound, .deviceNotFound] })
        #expect(setup.opener.requests.isEmpty)
    }

    @Test func aBadTokenIsReportedWithoutOpeningTheSocket() async {
        let setup = make(transport: StubTransport(status: 401, body: #"{"error":"unauthorized"}"#))
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await eventually { setup.clock.deadlines == [.seconds(1)] })
        #expect(await eventually { setup.log.connectionStates == [.unauthorized] })
        #expect(setup.opener.requests.isEmpty)
    }

    /// The store may have reconnected on its own since the last failure, so every failure has to reach it.
    @Test func everyFailedStatusIsReportedAndRetriedWithGrowingBackoff() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        setup.transport.respond { request in
            request.operationID == "getStatus" ? (503, "") : RelayRoutes.ok(request)
        }
        try #require(setup.socket(0)).fail()
        #expect(await eventually { setup.clock.deadlines == [.seconds(1)] })
        #expect(setup.socket(0)?.isClosed == true)

        // 1, 2, 4, 8, 16, 30, 30 seconds between attempts, each failing.
        var elapsed: Duration = .seconds(1)
        for (attempt, delay) in [2, 4, 8, 16, 30, 30].enumerated() {
            setup.clock.advance(by: elapsed - setup.clock.now.offset)
            let wake = elapsed + .seconds(delay)
            #expect(await eventually { setup.clock.deadlines == [wake] }, "attempt \(attempt)")
            #expect(setup.statusRequests == attempt + 3)
            #expect(await eventually { setup.log.connectionStates == Array(repeating: .unreachable, count: attempt + 1) })
            elapsed = wake
        }

        // The relay is back: the next attempt connects, and once the connection has held the delay starts again from 1 s.
        setup.transport.respond { RelayRoutes.ok($0) }
        setup.clock.advance(by: elapsed - setup.clock.now.offset)
        #expect(await setup.connected(1, heartbeatAt: elapsed + .seconds(60)))
        #expect(await eventually { setup.log.statuses.count == 4 })
        setup.clock.advance(by: .seconds(10))
        try #require(setup.socket(1)).fail()
        #expect(await eventually { setup.clock.deadlines == [elapsed + .seconds(11)] })
    }

    @Test func losingOnlyTheLiveConnectionSaysSoAndReconnects() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        #expect(!setup.log.events.contains(.liveConnectionLost))
        try #require(setup.socket(0)).fail()
        #expect(await eventually { setup.clock.deadlines == [.seconds(1)] })
        setup.clock.advance(by: .seconds(1))
        #expect(await setup.connected(1, heartbeatAt: .seconds(61)))
        #expect(await eventually { setup.log.statuses.count == 4 })
        #expect(setup.log.events.count(where: { $0 == .liveConnectionLost }) == 1)
        #expect(setup.log.connectionStates.isEmpty, "the relay still answers")
    }

    /// The status goes over another connection, so it keeps answering.
    @Test func aLiveConnectionThatDiesWithoutASignIsReplaced() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        try #require(setup.socket(0)).goSilent()
        setup.clock.advance(by: .seconds(60))
        #expect(await eventually { setup.log.statuses.count == 3 && setup.clock.deadlines == [.seconds(70)] })
        setup.clock.advance(by: .seconds(10))
        #expect(await eventually { setup.clock.deadlines == [.seconds(71)] })
        #expect(setup.socket(0)?.isClosed == true)
        setup.clock.advance(by: .seconds(1))
        #expect(await setup.connected(1, heartbeatAt: .seconds(131)))
        #expect(setup.log.connectionStates.isEmpty)
    }

    /// The status still answers, so the state stays good, and the relay isn't asked again and again.
    @Test(arguments: [false, true])
    func aLiveConnectionThatNeverHoldsReportsNothingAndBacksOff(opens: Bool) async {
        let openings = CallCounter()
        let setup = make(openSocket: { _ in
            openings.increment()
            guard opens else { throw URLError(.badServerResponse) }
            let socket = FakeSocket()
            socket.fail()
            return socket
        })
        setup.feed.start()
        defer { setup.feed.stop() }

        for (attempt, wake) in [1, 3, 7, 15, 31, 61, 91].enumerated() {
            #expect(await eventually { setup.clock.deadlines == [.seconds(wake)] }, "attempt \(attempt)")
            #expect(openings.value == attempt + 1)
            setup.clock.advance(by: .seconds(wake) - setup.clock.now.offset)
        }
        #expect(await eventually { openings.value == 8 })
        #expect(setup.log.connectionStates.isEmpty)
    }

    @Test func aWaitBetweenTwoTriesCanBeCutShort() async {
        let setup = make(transport: StubTransport(status: 503))
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await eventually { setup.clock.deadlines == [.seconds(1)] })
        setup.clock.advance(by: .seconds(1))
        #expect(await eventually { setup.clock.deadlines == [.seconds(3)] })

        setup.transport.respond { RelayRoutes.ok($0) }
        setup.feed.retryNow()
        #expect(await setup.connected(0, heartbeatAt: .seconds(61)), "without the clock moving")
    }

    @Test func aConnectionThatWorksIsNotTriedAgain() async {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        setup.feed.retryNow()
        setup.clock.advance(by: .seconds(60))
        #expect(await setup.connected(0, heartbeatAt: .seconds(120)))
        #expect(setup.opener.sockets.count == 1)
    }

    @Test func theHeartbeatRepeatsTheStatusAndALostHeartbeatDropsTheConnection() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        setup.clock.advance(by: .seconds(60))
        #expect(await setup.connected(0, heartbeatAt: .seconds(120)))
        #expect(await eventually { setup.log.statuses.count == 3 })
        #expect(setup.statusRequests == 3)

        setup.transport.respond { request in
            request.operationID == "getStatus" ? (500, "") : RelayRoutes.ok(request)
        }
        setup.clock.advance(by: .seconds(60))
        #expect(await eventually { setup.clock.deadlines == [.seconds(121)] })
        #expect(await eventually { setup.log.connectionStates == [.unreachable] })
        #expect(setup.socket(0)?.isClosed == true)
    }

    // MARK: Configuration

    @Test func aChangedConfigurationSeenByTheHeartbeatReconnectsAtOnce() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        setup.configuration.set(RelayConfiguration(relayURL: "http://relay.lan:8080", token: "t1k", deviceIDHex: RelayJSON.deviceID))
        setup.clock.advance(by: .seconds(60))
        #expect(await setup.connected(1, heartbeatAt: .seconds(120)))
        #expect(setup.socket(0)?.isClosed == true)
        #expect(setup.opener.requests.last?.url?.absoluteString == "ws://relay.lan:8080/v1/devices/\(RelayJSON.deviceID)/ws")
        #expect(setup.opener.requests.last?.value(forHTTPHeaderField: "Authorization") == "Bearer t1k")
        #expect(setup.transport.requests.last?.request.headerFields[.authorization] == "Bearer t1k")
        #expect(setup.log.connectionStates.isEmpty)
    }

    @Test func aChangedConfigurationNoticedByARequestReconnectsAtOnce() async throws {
        let setup = make()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))

        // The same configuration changes nothing.
        setup.feed.noteConfiguration(.test)
        #expect(setup.opener.sockets.count == 1)

        let changed = RelayConfiguration(relayURL: "https://relay.test", token: "t2k", deviceIDHex: RelayJSON.deviceID)
        setup.configuration.set(changed)
        setup.feed.noteConfiguration(changed)
        #expect(await setup.connected(1, heartbeatAt: .seconds(60)))
        #expect(setup.socket(0)?.isClosed == true)
        #expect(setup.opener.requests.last?.value(forHTTPHeaderField: "Authorization") == "Bearer t2k")
        #expect(setup.log.connectionStates.isEmpty)
    }

    /// A frame of the old connection can still be on its way when the setup changes.
    @Test func aReplacedLoopSaysNothingMore() async throws {
        let hub = EventHub()
        let stream = hub.stream()
        let shared = RelayEventFeed.Shared()
        shared.values.withLock { $0.generation = 2 }
        let dependencies = RelayEventFeed.Dependencies(
            configuration: { .test }, http: RelayHTTP(transport: StubTransport(status: 500), clock: ManualClock()),
            openSocket: FakeSocketOpener().opener, hub: hub, now: { [now] in now }
        )
        for (generation, vbatMv) in [(1, 12_000), (2, 12_600)] {
            RelayEventFeed.Loop(dependencies: dependencies, shared: shared, generation: generation).handle(
                #"{"type":"telemetry","device_id":"\#(RelayJSON.deviceID)","snapshot":\#(RelayJSON.snapshot(vbatMv: vbatMv))}"#
            )
        }
        hub.finish()
        var events: [VehicleEvent] = []
        for await event in stream { events.append(event) }
        let current = try snapshot(RelayJSON.snapshot(vbatMv: 12_600))
        #expect(events == [.telemetry(current)])
        #expect(shared.values.withLock { $0.liveSnapshots } == 1)
    }

    @Test func anInvalidConfigurationWaitsQuietly() async {
        let setup = make(configuration: RelayConfiguration())
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await eventually { setup.clock.deadlines == [.seconds(5)] })
        setup.clock.advance(by: .seconds(5))
        #expect(await eventually { setup.clock.deadlines == [.seconds(10)] })
        #expect(setup.transport.requests.isEmpty)
        #expect(setup.log.events.isEmpty)

        setup.configuration.set(.test)
        setup.clock.advance(by: .seconds(5))
        #expect(await setup.connected(0, heartbeatAt: .seconds(70)))
    }

    // MARK: Lifetime

    @Test func stoppingEndsTheLoopAndClosesTheSocket() async throws {
        let setup = make()
        setup.feed.start()
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        setup.feed.stop()
        #expect(await eventually { setup.clock.deadlines.isEmpty && setup.socket(0)?.isClosed == true })
        setup.clock.advance(by: .seconds(600))
        #expect(setup.statusRequests == 2)
        #expect(setup.opener.sockets.count == 1)
        #expect(setup.log.connectionStates.isEmpty)
    }

    @Test func startingTwiceRunsOneLoop() async {
        let setup = make()
        setup.feed.start()
        setup.feed.start()
        defer { setup.feed.stop() }
        #expect(await setup.connected(0, heartbeatAt: .seconds(60)))
        #expect(setup.statusRequests == 2)
        #expect(setup.opener.sockets.count == 1)
    }

    @Test func theServiceStartsTheFeedOnTheFirstSubscriber() async {
        let transport = StubTransport { RelayRoutes.ok($0) }
        let opener = FakeSocketOpener()
        let service = RelayVehicleService(
            configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore()), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: transport, openWebSocket: opener.opener, clock: ManualClock()
        )
        #expect(transport.requests.isEmpty)
        let log = EventLog(service.events())
        #expect(await eventually { opener.sockets.count == 1 && log.statuses.count == 2 })
    }

    enum SignOfLife: CaseIterable { case status, tank, network }

    @Test("A good status or tank reading the app asked for ends the feed's wait, and so does the network coming back", arguments: SignOfLife.allCases)
    func theFeedTriesAgainAtOnce(after sign: SignOfLife) async throws {
        let transport = StubTransport(status: 503)
        let opener = FakeSocketOpener()
        let clock = ManualClock()
        let service = RelayVehicleService(
            configuration: { .test }, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore()), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: transport, openWebSocket: opener.opener, clock: clock
        )
        let log = EventLog(service.events())
        #expect(await eventually { clock.deadlines == [.seconds(1)] })
        transport.respond { RelayRoutes.ok($0) }
        switch sign {
        case .status: _ = try await service.status()
        case .tank: _ = try await service.fuelInventory()
        case .network: service.networkReturned()
        }
        #expect(await eventually { opener.sockets.count == 1 && log.statuses.count == 2 }, "without the clock moving")
    }
}
