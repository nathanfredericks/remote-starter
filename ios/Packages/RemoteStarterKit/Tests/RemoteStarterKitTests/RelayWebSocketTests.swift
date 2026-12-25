import Foundation
import Network
import Synchronization
import Testing
@testable import RemoteStarterKit

/// The app's real socket against a WebSocket server on this Mac, because these faults come from how `URLSession` reports
/// a ping.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayWebSocketTests {
    private let session = URLSession(configuration: .ephemeral)

    @Test func opensWhenTheRelayAnswersThePing() async throws {
        let relay = try LoopbackRelay { connection, ping in connection.send(.pong, ping) }
        let socket = try await URLSessionRelayWebSocket.open(relay.request(), session: session)
        socket.close()
    }

    /// `URLSession` never reports the ping once the relay has closed the socket.
    @Test func cancellingEndsAnOpeningThatTheRelayClosed() async throws {
        let relay = try LoopbackRelay { connection, _ in connection.send(.close) }
        let request = try await relay.request()
        let ended = Mutex(false)
        let opening = Task {
            _ = try? await URLSessionRelayWebSocket.open(request, session: session)
            ended.withLock { $0 = true }
        }
        #expect(await eventually { relay.closeAnswered })
        opening.cancel()
        #expect(await eventually { ended.withLock { $0 } })
    }

    /// `URLSession` can report a ping twice when the opening is cancelled just as the connection is lost. Which of the
    /// sockets that happens to is up to `URLSession`, so this opens many. A second report used to crash the app.
    @Test func losingTheConnectionWhileCancellingDoesNotCrash() async throws {
        let relay = try LoopbackRelay { connection, _ in connection.forceCancel() }
        let request = try await relay.request()
        for _ in 1...10 {
            await #expect(throws: (any Error).self) {
                try await withThrowingTaskGroup(of: Void.self) { group in
                    for _ in 1...10 {
                        group.addTask { _ = try await URLSessionRelayWebSocket.open(request, session: session) }
                    }
                    // Throws for the first lost connection, and that cancels the others.
                    try await group.next()
                }
            }
        }
    }
}

/// A WebSocket server on this Mac that lets the test decide what a ping does.
private final class LoopbackRelay: Sendable {
    private let listener: NWListener
    private let onPing: @Sendable (NWConnection, Data?) -> Void
    private let answered = Mutex(false)

    init(onPing: @escaping @Sendable (NWConnection, Data?) -> Void) throws {
        let parameters = NWParameters.tcp
        parameters.defaultProtocolStack.applicationProtocols = [NWProtocolWebSocket.Options()]
        parameters.requiredLocalEndpoint = .hostPort(host: .ipv4(.loopback), port: .any)
        listener = try NWListener(using: parameters)
        self.onPing = onPing
        listener.newConnectionHandler = { [weak self] connection in
            connection.start(queue: .global())
            self?.receive(on: connection)
        }
        listener.start(queue: .global())
    }

    deinit { listener.cancel() }

    /// True once the app has answered a close frame.
    var closeAnswered: Bool { answered.withLock { $0 } }

    /// A request for this server, once it listens.
    @MainActor
    func request() async throws -> URLRequest {
        #expect(await eventually { self.listener.state == .ready })
        let port = try #require(listener.port)
        return URLRequest(url: try #require(URL(string: "ws://127.0.0.1:\(port.rawValue)")))
    }

    private func receive(on connection: NWConnection) {
        connection.receiveMessage { [self] content, context, _, _ in
            let message = context?.protocolMetadata(definition: NWProtocolWebSocket.definition)
            switch (message as? NWProtocolWebSocket.Metadata)?.opcode {
            case .ping:
                onPing(connection, content)
                receive(on: connection)
            case .close:
                answered.withLock { $0 = true }
            default:
                break
            }
        }
    }
}

private extension NWConnection {
    /// Sends a control frame. A pong only counts when it carries what the ping carried.
    func send(_ opcode: NWProtocolWebSocket.Opcode, _ content: Data? = nil) {
        let context = ContentContext(identifier: "control", metadata: [NWProtocolWebSocket.Metadata(opcode: opcode)])
        send(content: content, contentContext: context, completion: .idempotent)
    }
}
