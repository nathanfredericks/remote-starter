import Foundation
import os
import Synchronization

/// The relay's WebSocket feed, turned into `VehicleEvent`s on the service's hub. Owned by `RelayVehicleService`.
///
/// One loop, until cancelled: read the configuration (if it is invalid, wait 5 s and read it again, saying nothing);
/// `GET status` and emit it, so an unknown device or a bad token shows without opening the socket; open the
/// socket with the bearer header; then read frames while asking for the status again and pinging the socket, at once and
/// every 60 s. Every failed status request emits a connection state (`.unreachable`, `.unauthorized` or
/// `.deviceNotFound`), also when the last one did, because the store may have reconnected on its own in between. A lost
/// socket says nothing about that state. Every try that ends, with or without a socket, emits `.liveConnectionLost`, and
/// the loop tries again after 1, 2, 4 … 30 s; a socket that stays open for 10 s resets the delay, and `retryNow()` ends
/// it. A changed configuration reconnects at once. All waiting uses the injected clock.
final class RelayEventFeed: Sendable {
    struct Dependencies: Sendable {
        var configuration: @Sendable () -> RelayConfiguration
        var http: RelayHTTP
        var openSocket: RelayWebSocketOpener
        var hub: EventHub
        var now: @Sendable () -> Date
    }

    static let heartbeat: Duration = .seconds(60)
    static let invalidConfigurationWait: Duration = .seconds(5)
    /// How long the relay may take to open a socket, or to answer a ping on it.
    static let socketLimit: Duration = .seconds(10)
    /// How long a socket must stay open to reset the delay. Opening isn't enough: a relay that closes every socket at
    /// once would be asked again every second. Waiting for the heartbeat is too much: the app is often open for less.
    static let steadyConnection: Duration = .seconds(10)
    static let maxBackoffSeconds = 30

    private let dependencies: Dependencies
    private let shared = Shared()

    init(_ dependencies: Dependencies) {
        self.dependencies = dependencies
    }

    deinit {
        stop()
    }

    /// Starts the loop unless it runs already.
    func start() {
        shared.values.withLock { values in
            guard values.task == nil else { return }
            startLoop(&values)
        }
    }

    /// Tries again at once when the loop is only waiting for its next try. A connection that works is left alone.
    func retryNow() {
        let old = shared.values.withLock { values -> Task<Void, Never>? in
            guard let task = values.task, values.isWaiting else { return nil }
            startLoop(&values)
            return task
        }
        old?.cancel()
    }

    /// Called by the service on each request and when the setup changed: restarts the loop when the configuration
    /// differs from the one the current connection uses. The new loop is recorded as using it straight away, so calls
    /// made while it starts don't restart it again.
    func noteConfiguration(_ configuration: RelayConfiguration) {
        let endpoint = try? RelayEndpoint(configuration)
        let old = shared.values.withLock { values -> Task<Void, Never>? in
            guard let task = values.task, values.endpoint != endpoint else { return nil }
            values.endpoint = endpoint
            startLoop(&values)
            return task
        }
        old?.cancel()
    }

    func stop() {
        let old = shared.values.withLock { values -> Task<Void, Never>? in
            defer {
                values.task = nil
                values.endpoint = nil
            }
            return values.task
        }
        old?.cancel()
    }

    private func startLoop(_ values: inout Shared.Values) {
        values.generation += 1
        values.isWaiting = false
        let loop = Loop(dependencies: dependencies, shared: shared, generation: values.generation)
        values.task = Task { await loop.run() }
    }
}

extension RelayEventFeed {
    /// State shared by the feed and its loop. A class so the loop's task never keeps the feed itself alive.
    final class Shared: Sendable {
        struct Values {
            var task: Task<Void, Never>?
            /// Bumped on every (re)start, so a cancelled loop can't overwrite the newer loop's endpoint.
            var generation = 0
            /// What the current connection attempt uses. nil while the configuration is invalid.
            var endpoint: RelayEndpoint?
            /// Between two tries, so starting again drops nothing.
            var isWaiting = false
            /// The last version an `OtaCompleted` alert reported, for an `OtaRolledBack` fault.
            var firmwareVersion: FirmwareVersion?
            /// How many snapshots the live connection has brought. A status asked for before the last one is old news.
            var liveSnapshots = 0
        }

        let values = Mutex(Values())
    }

    /// Reconnect at once, without a delay or a connection event.
    enum Interruption: Error {
        case configurationChanged
    }

    struct Loop: Sendable {
        let dependencies: Dependencies
        let shared: Shared
        let generation: Int

        private static let log = Logger(subsystem: AppID.bundle, category: "RelayEventFeed")

        private var hub: EventHub { dependencies.hub }
        private var clock: any Clock<Duration> { dependencies.http.clock }

        func run() async {
            var backoff = 1
            while !Task.isCancelled {
                guard let endpoint = try? RelayEndpoint(dependencies.configuration()) else {
                    setEndpoint(nil)
                    do { try await clock.sleep(for: RelayEventFeed.invalidConfigurationWait) } catch { return }
                    continue
                }
                setEndpoint(endpoint)

                do {
                    try await reportStatus(endpoint)
                    let socket = try await open(endpoint)
                    let held = try await clock.measure { try await read(socket, endpoint: endpoint) }
                    if held >= RelayEventFeed.steadyConnection { backoff = 1 }
                } catch Interruption.configurationChanged {
                    backoff = 1
                    continue
                } catch {
                    // A failed status request has been reported. A socket that didn't open says nothing about the relay.
                }

                emit(.liveConnectionLost)
                setWaiting(true)
                do { try await clock.sleep(for: .seconds(backoff)) } catch { return }
                setWaiting(false)
                backoff = min(backoff * 2, RelayEventFeed.maxBackoffSeconds)
            }
        }

        private func setEndpoint(_ endpoint: RelayEndpoint?) {
            shared.values.withLock { values in
                if values.generation == generation { values.endpoint = endpoint }
            }
        }

        private func setWaiting(_ isWaiting: Bool) {
            shared.values.withLock { values in
                if values.generation == generation { values.isWaiting = isWaiting }
            }
        }

        /// A loop that was replaced says nothing more, because its news may be about another car.
        private func emit(_ event: VehicleEvent, isLiveSnapshot: Bool = false) {
            shared.values.withLock { values in
                guard values.generation == generation else { return }
                if isLiveSnapshot { values.liveSnapshots += 1 }
                hub.yield(event)
            }
        }

        /// Asks for the status and emits it, or the connection state its failure means, and then throws.
        /// When the live connection brings a snapshot meanwhile, the answer only shows that the relay is there.
        private func reportStatus(_ endpoint: RelayEndpoint) async throws {
            let before = shared.values.withLock { $0.liveSnapshots }
            do {
                let status = try await dependencies.http.status(endpoint, now: dependencies.now)
                // Emitted under the lock, so no live snapshot can come between the check and the event.
                shared.values.withLock { values in
                    guard values.generation == generation else { return }
                    hub.yield(values.liveSnapshots == before ? .status(status) : .connection(.connected))
                }
            } catch let error as RelayError {
                let state: ConnectionState = switch error {
                case .unauthorized: .unauthorized
                case .deviceNotFound: .deviceNotFound
                default: .unreachable
                }
                emit(.connection(state))
                throw error
            }
        }

        /// Opens the socket, giving up after `socketLimit`.
        private func open(_ endpoint: RelayEndpoint) async throws -> any RelayWebSocket {
            guard let url = endpoint.webSocketURL else { throw RelayError.invalidConfiguration }
            var authorized = URLRequest(url: url)
            authorized.setValue("Bearer \(endpoint.token)", forHTTPHeaderField: "Authorization")
            let request = authorized
            let openSocket = dependencies.openSocket
            let clock = clock
            return try await withThrowingTaskGroup(of: (any RelayWebSocket)?.self) { group in
                group.addTask { try await openSocket(request) }
                group.addTask {
                    try await clock.sleep(for: RelayEventFeed.socketLimit)
                    return nil
                }
                if let first = try await group.next(), let socket = first {
                    group.cancelAll()
                    return socket
                }
                // Timed out. A socket that still opens while the opener is being cancelled is closed, not leaked.
                group.cancelAll()
                while let late = try? await group.next() { late?.close() }
                throw RelayError.unreachable
            }
        }

        /// Reads frames and runs the heartbeat until either fails, then closes the socket and returns. Throws only an
        /// `Interruption`.
        private func read(_ socket: any RelayWebSocket, endpoint: RelayEndpoint) async throws {
            try await withThrowingTaskGroup(of: Void.self) { group in
                group.addTask {
                    while true { handle(try await socket.receive()) }
                }
                group.addTask {
                    while true {
                        // Before the first wait too: the relay doesn't send what changed while the socket was opening.
                        try await reportStatus(endpoint)
                        // The status goes over another connection, so it doesn't show that this one still works.
                        try await ping(socket)
                        try await clock.sleep(for: RelayEventFeed.heartbeat)
                        guard (try? RelayEndpoint(dependencies.configuration())) == endpoint else {
                            throw Interruption.configurationChanged
                        }
                    }
                }
                defer {
                    socket.close()
                    group.cancelAll()
                }
                if case .failure(let interruption as Interruption)? = await group.nextResult() { throw interruption }
            }
        }

        /// Throws when the relay doesn't answer a ping within `socketLimit`.
        private func ping(_ socket: any RelayWebSocket) async throws {
            let clock = clock
            try await withThrowingTaskGroup(of: Void.self) { group in
                group.addTask { try await socket.ping() }
                group.addTask {
                    try await clock.sleep(for: RelayEventFeed.socketLimit)
                    throw RelayError.unreachable
                }
                defer { group.cancelAll() }
                try await group.next()
            }
        }

        /// Maps one text frame to events. A frame that can't be read is logged and skipped.
        func handle(_ text: String) {
            let data = Data(text.utf8)
            let now = dependencies.now()
            let frame: RelaySchemas.WsEventDto
            do {
                frame = try JSONDecoder().decode(RelaySchemas.WsEventDto.self, from: data)
            } catch {
                // An alert of a kind this app doesn't know still carries a readable snapshot.
                if let alert = try? JSONDecoder().decode(UnknownAlertFrame.self, from: data), alert.type == "alert" {
                    if let raised = RelayMapping.date(unix: alert.raisedUnix) {
                        yieldAlert(.unknown, alert.snapshot, raisedAt: raised, now: now)
                    } else {
                        emit(.replayedAlert(.unknown))
                    }
                } else {
                    Self.log.error("Skipped a relay frame that could not be read: \(String(describing: error), privacy: .public)")
                }
                return
            }
            switch frame {
            case .telemetry(let value):
                emit(.telemetry(RelayMapping.snapshot(value.snapshot, now: now)), isLiveSnapshot: true)
            case .alert(let value):
                let alert = RelayMapping.alert(value.alert)
                // The relay leaves the time out when the car couldn't say how old a replayed alert is.
                guard let raisedAt = RelayMapping.date(unix: value.raisedUnix) else {
                    emit(.replayedAlert(alert))
                    return
                }
                yieldAlert(alert, value.snapshot, raisedAt: raisedAt, now: now)
                // A replayed alert says nothing about an install that is going on now.
                if now.timeIntervalSince(raisedAt) <= AlertEvent.staleAge, let progress = firmwareEvent(for: alert) {
                    emit(.firmware(progress))
                }
            case .tripRecorded, .refuelDetected, .pricesUpdated:
                emit(.fuelDataChanged)
            case .operatorAlert(let value):
                Self.log.notice("Relay operator alert: \(value.message, privacy: .public)")
            }
        }

        /// The store ignores the snapshot of an old alert, so that one doesn't count as a live snapshot.
        private func yieldAlert(_ alert: AlertEvent, _ snapshot: RelaySchemas.TelemetrySnapshotDto, raisedAt: Date, now: Date) {
            emit(
                .alert(alert, RelayMapping.snapshot(snapshot, now: now), raisedAt: raisedAt),
                isLiveSnapshot: now.timeIntervalSince(raisedAt) <= AlertEvent.staleAge
            )
        }

        /// `OtaCompleted` finishes an install, and the `OtaVerifyFailed` fault ends one that never got that far. After
        /// `OtaRolledBack` the car is on the version it had, which is the last one this session saw completed, or nil when it
        /// saw none (the relay doesn't say).
        private func firmwareEvent(for alert: AlertEvent) -> FirmwareProgress? {
            switch alert {
            case .otaCompleted(let version):
                shared.values.withLock { $0.firmwareVersion = version }
                return .completed(version)
            case .fault(.otaRolledBack):
                return .rolledBack(to: shared.values.withLock { $0.firmwareVersion })
            case .fault(.otaVerifyFailed):
                return .notInstalled
            default:
                return nil
            }
        }
    }

    /// The parts of an `alert` frame that stay readable when its `kind` is newer than this app.
    struct UnknownAlertFrame: Decodable {
        var type: String
        var snapshot: RelaySchemas.TelemetrySnapshotDto
        var raisedUnix: Int?

        enum CodingKeys: String, CodingKey {
            case type, snapshot
            case raisedUnix = "raised_unix"
        }
    }
}
