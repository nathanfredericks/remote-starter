import Foundation

/// One open WebSocket to the relay. Tests use a fake.
public protocol RelayWebSocket: Sendable {
    /// The next text frame. Throws when the socket closes or fails. Cancelling the calling task closes the socket.
    func receive() async throws -> String
    /// Returns once the relay answers a ping. Throws when the connection is lost. On a dead connection neither may
    /// happen, so the caller sets a time limit: cancelling the calling task ends the wait.
    func ping() async throws
    /// Closes the socket. Safe to call more than once.
    func close()
}

/// Opens a WebSocket for a request that already carries the URL and the `Authorization` header, and returns once
/// the connection is up.
public typealias RelayWebSocketOpener = @Sendable (URLRequest) async throws -> any RelayWebSocket

/// `URLSessionWebSocketTask` behind `RelayWebSocket`.
struct URLSessionRelayWebSocket: RelayWebSocket {
    let task: URLSessionWebSocketTask

    /// The app's opener: its own session, because a WebSocket stays idle for long stretches (a parked car sends
    /// little) and must not hit the short request timeout of the HTTP session.
    static let opener: RelayWebSocketOpener = { request in
        try await open(request, session: session)
    }

    private static let session: URLSession = {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = 24 * 60 * 60
        return URLSession(configuration: configuration)
    }()

    /// Starts the task and waits for a pong, which only comes once the upgrade succeeded.
    static func open(_ request: URLRequest, session: URLSession) async throws -> any RelayWebSocket {
        let socket = URLSessionRelayWebSocket(task: session.webSocketTask(with: request))
        socket.task.resume()
        do {
            try await socket.ping()
        } catch {
            socket.close()
            throw error
        }
        return socket
    }

    func receive() async throws -> String {
        try await withTaskCancellationHandler {
            switch try await task.receive() {
            case .string(let text): return text
            case .data(let data): return String(decoding: data, as: UTF8.self)
            @unknown default: return ""
            }
        } onCancel: {
            close()
        }
    }

    func ping() async throws {
        // A stream and not a continuation, because `sendPing` can call its handler twice when the connection is
        // lost, or never when the relay closes the socket first. Cancelling the calling task ends the stream.
        let (pong, answer) = AsyncThrowingStream<Never, any Error>.makeStream()
        task.sendPing { answer.finish(throwing: $0) }
        for try await _ in pong {}
        try Task.checkCancellation()
    }

    func close() {
        task.cancel(with: .goingAway, reason: nil)
    }
}
