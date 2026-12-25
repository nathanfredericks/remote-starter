import Foundation
import OpenAPIRuntime

/// The real link to the car, through the relay's HTTP API and WebSocket.
///
/// The configuration is read on every call, so a change in Settings needs no rewiring; a call that sees a different
/// configuration than the event feed's restarts the feed. An empty or malformed configuration throws
/// `RelayError.invalidConfiguration` before any request. Each call has a time limit: 10 s, the challenge 100 s (the
/// relay holds it up to 90 s for a sleeping car), the command 20 s and the firmware upload 60 s. Only the event feed
/// reconnects by itself, and only a change to a fill-up is sent again when its reply is lost.
public actor RelayVehicleService: VehicleService {
    /// How long each kind of call may take.
    public enum Limit {
        public static let request: Duration = .seconds(10)
        public static let challenge: Duration = .seconds(100)
        public static let command: Duration = .seconds(20)
        public static let firmwareUpload: Duration = .seconds(60)
        /// A held challenge shows "Waiting for car" after this, even before the relay answers.
        public static let waitingForCarAfter: Duration = .seconds(3)
    }

    private nonisolated let configuration: @Sendable () -> RelayConfiguration
    private let localSettings: @Sendable () -> AppSettings
    private let signer: KeychainSigningKey
    private let counter: CommandCounter
    private let http: RelayHTTP
    private let now: @Sendable () -> Date
    /// Internal, not private, so tests can listen without starting the feed.
    nonisolated let hub: EventHub
    private nonisolated let feed: RelayEventFeed

    /// - Parameters:
    ///   - configuration: Read on every call.
    ///   - localSettings: The phone's settings, which `settings()` merges the relay's document into.
    ///   - transport: nil uses URLSession over an ephemeral session. Tests pass a stub.
    ///   - openWebSocket: nil uses `URLSessionWebSocketTask`. Tests pass a fake.
    ///   - clock: Every time limit and every wait of the event feed.
    public init(
        configuration: @escaping @Sendable () -> RelayConfiguration,
        localSettings: @escaping @Sendable () -> AppSettings,
        signer: KeychainSigningKey,
        counter: CommandCounter,
        transport: (any ClientTransport)? = nil,
        openWebSocket: RelayWebSocketOpener? = nil,
        now: @escaping @Sendable () -> Date = { Date() },
        clock: any Clock<Duration> = ContinuousClock()
    ) {
        let http = RelayHTTP(transport: transport ?? RelayHTTP.defaultTransport(), clock: clock)
        let hub = EventHub()
        self.hub = hub
        self.configuration = configuration
        self.localSettings = localSettings
        self.signer = signer
        self.counter = counter
        self.http = http
        self.now = now
        feed = RelayEventFeed(.init(
            configuration: configuration,
            http: http,
            openSocket: openWebSocket ?? URLSessionRelayWebSocket.opener,
            hub: hub,
            now: now
        ))
    }

    deinit {
        feed.stop()
    }

    /// The checked configuration. Tells the feed about it, so a changed one reconnects the feed.
    private func endpoint() throws(RelayError) -> RelayEndpoint {
        let configuration = configuration()
        feed.noteConfiguration(configuration)
        return try RelayEndpoint(configuration)
    }

    public nonisolated func forgetOldSetup() {
        feed.noteConfiguration(configuration())
    }

    // MARK: Status and events

    public func status() async throws -> DeviceStatus {
        let status = try await http.status(endpoint(), now: now)
        // The relay answers, so the event feed needn't wait for its next try.
        feed.retryNow()
        return status
    }

    /// The phone has a network again, so the event feed needn't wait for its next try.
    public nonisolated func networkReturned() {
        feed.retryNow()
    }

    /// The hub's stream. The first call starts the WebSocket feed.
    public nonisolated func events() -> AsyncStream<VehicleEvent> {
        let stream = hub.stream()
        feed.start()
        return stream
    }

    // MARK: Commands

    /// POST challenge, sign, POST command, once. `.waitingForCar` is emitted exactly once, when the challenge returns or
    /// 3 s after it was sent, whichever comes first. A manifest the encoder refuses throws
    /// `RelayError.invalidConfiguration` before any request, and a missing signing key `.noSigningKey`.
    public func send(_ command: VehicleCommand) async throws -> CommandResult {
        let endpoint = try endpoint()
        _ = try CommandEncoding.commandBytes(command)
        guard signer.publicKey() != nil else { throw RelayError.noSigningKey }
        guard let deviceID = CommandEncoding.bytes(hex: endpoint.deviceID) else { throw RelayError.invalidConfiguration }

        let challenge = try await challenge(endpoint)
        guard let nonce = CommandEncoding.bytes(hex: challenge.nonceHex), nonce.count == CommandEncoding.nonceLength else {
            throw RelayError.invalidResponse
        }
        let body = try CommandEncoding.body(deviceID: deviceID, nonce: nonce, counter: counter.next(), command: command)
        let signature = try signer.sign(CommandEncoding.signingMessage(body: body))
        let request = RelaySchemas.CommandRequest(
            authenticatedCommandHex: SigningKeyFormat.hex(CommandEncoding.wire(body: body, signature: signature)),
            reqId: challenge.reqId
        )
        // Past this point the command may have reached the car, so running out of time or losing the connection is "unknown", not "unreachable".
        let response = try await http.perform(endpoint, limit: Limit.command, timeoutError: .timeoutUnknown, mayHaveReachedRelay: true) { client in
            try await client.postCommand(path: .init(deviceId: endpoint.deviceID), body: .json(request)).ok.body.json
        }
        return RelayMapping.commandResult(response, now: now())
    }

    /// POST challenge, emitting `.waitingForCar` once: when it returns or after 3 s, whichever is first.
    private func challenge(_ endpoint: RelayEndpoint) async throws -> RelaySchemas.ChallengeResponse {
        let http = http
        let hub = hub
        return try await withThrowingTaskGroup(of: RelaySchemas.ChallengeResponse?.self) { group in
            group.addTask {
                try await http.perform(endpoint, limit: Limit.challenge) { client in
                    try await client.postChallenge(path: .init(deviceId: endpoint.deviceID)).ok.body.json
                }
            }
            group.addTask {
                try await http.clock.sleep(for: Limit.waitingForCarAfter)
                return nil
            }
            defer { group.cancelAll() }
            var announced = false
            while let next = try await group.next() {
                if !announced {
                    announced = true
                    hub.yield(.waitingForCar)
                }
                if let challenge = next { return challenge }
            }
            throw RelayError.unreachable
        }
    }

    // MARK: Firmware

    public func uploadFirmware(data: Data, manifest: FirmwareManifest) async throws {
        let endpoint = try endpoint()
        hub.yield(.firmware(.uploadingToRelay))
        let body = RelaySchemas.OtaUploadRequest(imageBase64: data.base64EncodedString(), version: Int(manifest.version.wireValue))
        _ = try await http.perform(endpoint, limit: Limit.firmwareUpload) { client in
            try await client.postOta(path: .init(deviceId: endpoint.deviceID), body: .json(body)).ok.body.json
        }
    }

    // MARK: Maintenance

    public func maintenance() async throws -> Maintenance {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getMaintenance(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return RelayMapping.maintenance(dto)
    }

    public func logOilChange(odometerKm: Int, intervalKm: Int?) async throws -> Maintenance {
        let endpoint = try endpoint()
        let body = RelaySchemas.LogOilChangeRequest(intervalKm: intervalKm, odometerKm: odometerKm)
        let dto = try await http.perform(endpoint, timeoutError: .timeoutUnknown, mayHaveReachedRelay: true) { client in
            try await client.logOilChange(path: .init(deviceId: endpoint.deviceID), body: .json(body)).ok.body.json
        }
        return RelayMapping.maintenance(dto)
    }

    public nonisolated var cacheScope: String? {
        (try? RelayEndpoint(configuration()))?.cacheScope
    }

    public func distanceHistory() async throws -> [DistanceSample] {
        let endpoint = try endpoint()
        do {
            let history = try await http.perform(endpoint) { client in
                try await client.getDistanceHistory(path: .init(deviceId: endpoint.deviceID)).ok.body.json
            }
            return try history.trips.map { row in
                guard let id = UInt32(exactly: row.tripId), UInt32(exactly: row.distanceM) != nil,
                      let quality = DistanceQuality(rawValue: row.distanceQuality) else {
                    throw RelayError.invalidResponse
                }
                return DistanceSample(id: id, start: Date(timeIntervalSince1970: Double(row.startUnix)),
                                      metres: row.distanceM, quality: quality)
            }
        } catch RelayError.deviceNotFound {
            // A missing route and an unknown device both return 404. Confirm the device before
            // suggesting a relay upgrade, using the same credentials as the original request.
            _ = try await http.perform(endpoint) { client in
                try await client.getStatus(path: .init(deviceId: endpoint.deviceID)).ok.body.json
            }
            throw DistanceHistoryUnavailable.unsupportedRelay
        }
    }

    // MARK: Fuel

    public func trips(in interval: DateInterval) async throws -> [Trip] {
        let endpoint = try endpoint()
        let from = Int64(interval.start.timeIntervalSince1970.rounded(.down))
        let to = Int64(interval.end.timeIntervalSince1970.rounded(.down))
        let dto = try await http.perform(endpoint) { client in
            try await client.getTrips(path: .init(deviceId: endpoint.deviceID), query: .init(from: from, to: to)).ok.body.json
        }
        return dto.trips.map(RelayMapping.trip)
    }

    public func refuels() async throws -> [Refuel] {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getRefuels(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return dto.refuels.map(RelayMapping.refuel)
    }

    public func fuelInventory() async throws -> FuelInventory {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getFuelInventory(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        // Asked every few seconds during a run, so it is often the first to find the relay back. See `status()`.
        feed.retryNow()
        return RelayMapping.fuelInventory(dto)
    }

    public func fuelHistory() async throws -> [FuelHistoryEntry] {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getFuelHistory(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return dto.entries.map(RelayMapping.fuelHistoryEntry)
    }

    public func idleSessions() async throws -> [IdleSession] {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getIdleSessions(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return dto.sessions.map(RelayMapping.idleSession)
    }

    /// Sends a change to a fill-up, and once more when its reply is lost or a server error: the relay answers a repeated
    /// request the same way and never makes a change twice. Throws `.timeoutUnknown` when the change may have been made.
    private func change<T: Sendable>(
        _ endpoint: RelayEndpoint, _ call: @escaping @Sendable (Client) async throws -> T
    ) async throws -> T {
        func attempt() async throws -> T {
            try await http.perform(endpoint, timeoutError: .timeoutUnknown, mayHaveReachedRelay: true, call)
        }
        do {
            return try await attempt()
        } catch RelayError.timeoutUnknown, RelayError.invalidResponse {
            do {
                return try await attempt()
            } catch RelayError.unreachable, RelayError.invalidResponse {
                // No second answer says nothing about the first try.
                throw RelayError.timeoutUnknown
            }
        }
    }

    public func addRefuel(date: Date, actualLitres: Double?, actualTotal: Decimal?, requestID: UUID) async throws -> Refuel {
        let total = actualTotal.flatMap(RelayMapping.millicents)
        guard actualLitres != nil || total != nil,
              actualLitres.map({ $0 >= 0.001 && $0 <= RefuelEditDraft.maxLitres }) ?? true,
              actualTotal == nil || (total ?? 0) > 0,
              let unix = Int64(exactly: date.timeIntervalSince1970.rounded(.down)) else { throw RelayError.rejected }
        let endpoint = try endpoint()
        let body = RelaySchemas.ManualRequest(
            actualLitresMl: actualLitres.map(RelayMapping.millilitres),
            actualTotalMillicents: total,
            detectedUnix: unix,
            requestId: requestID.uuidString
        )
        let dto = try await change(endpoint) { client in
            try await client.postRefuel(path: .init(deviceId: endpoint.deviceID), body: .json(body)).ok.body.json
        }
        return RelayMapping.refuel(dto)
    }

    /// A fill-up without a relay id throws `.rejected`.
    public func deleteRefuel(_ refuel: Refuel) async throws {
        let endpoint = try endpoint()
        guard let relayID = refuel.relayID, let refuelID = Int(exactly: relayID) else { throw RelayError.rejected }
        try await change(endpoint) { client in
            let body = try await client.deleteRefuel(path: .init(deviceId: endpoint.deviceID, refuelId: refuelID)).ok.body.plainText
            guard try await String(collecting: body, upTo: 1024) == "true" else { throw RelayError.invalidResponse }
        }
    }

    /// Sends both values with `replace: true`, so a nil value clears it. The returned fill-up keeps the caller's
    /// `id`, place and station, which the relay doesn't know. A fill-up without a relay id throws `.rejected`.
    public func updateRefuel(_ refuel: Refuel, actualLitres: Double?, actualTotal: Decimal?) async throws -> Refuel {
        let endpoint = try endpoint()
        guard let relayID = refuel.relayID, let refuelID = Int(exactly: relayID) else { throw RelayError.rejected }
        var totalMillicents: Int64?
        if let actualTotal {
            guard let value = RelayMapping.millicents(cad: actualTotal) else { throw RelayError.rejected }
            totalMillicents = value
        }
        let body = RelaySchemas.PatchRefuelRequest(
            actualLitresMl: actualLitres.map { RelayMapping.millilitres(litres: $0) },
            actualTotalMillicents: totalMillicents,
            replace: true
        )
        let dto = try await change(endpoint) { client in
            try await client.patchRefuel(
                path: .init(deviceId: endpoint.deviceID, refuelId: refuelID), body: .json(body)
            ).ok.body.json
        }
        var updated = RelayMapping.refuel(dto)
        updated.id = refuel.id
        updated.place = refuel.place
        updated.stationName = refuel.stationName
        updated.stationID = refuel.stationID
        return updated
    }

    public func fuelPrices() async throws -> [FuelPrice] {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getFuelPrices(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return RelayMapping.fuelPrices(dto)
    }

    // MARK: Settings and push

    /// The relay's document merged into the phone's settings (run time and the walk-away switch are kept).
    public func settings() async throws -> AppSettings {
        let endpoint = try endpoint()
        let dto = try await http.perform(endpoint) { client in
            try await client.getSettings(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return RelayMapping.settings(dto, merging: localSettings())
    }

    public func saveSettings(_ settings: AppSettings) async throws {
        let endpoint = try endpoint()
        let body = RelayMapping.settingsBody(settings)
        _ = try await http.perform(endpoint) { client in
            try await client.putSettings(path: .init(deviceId: endpoint.deviceID), body: .json(body)).ok.body.json
        }
    }

    public func registerPushToken(_ token: Data, kind: PushTokenKind) async throws {
        try await http.registerPushToken(token, kind: kind, at: endpoint())
    }
}
