import Foundation
import HTTPTypes
import OpenAPIRuntime
import OpenAPIURLSession

/// A checked relay configuration: an http or https address, a token and a 16-hex-digit device id.
struct RelayEndpoint: Sendable, Hashable {
    /// The relay address without a trailing slash.
    var baseURL: URL
    var token: String
    /// 16 lowercase hex digits.
    var deviceID: String

    init(baseURL: URL, token: String, deviceID: String) {
        self.baseURL = baseURL
        self.token = token
        self.deviceID = deviceID
    }

    /// Throws `RelayError.invalidConfiguration` for an address that isn't http or https, an empty token or a device
    /// id that isn't 16 hex digits.
    init(_ configuration: RelayConfiguration) throws(RelayError) {
        guard let url = RelayURL.parse(configuration.relayURL),
              !RelayToken.trimmed(configuration.token).isEmpty,
              DeviceID.isValid(configuration.deviceIDHex)
        else { throw .invalidConfiguration }
        self.init(baseURL: Self.trimmed(url), token: RelayToken.trimmed(configuration.token), deviceID: DeviceID.normalise(configuration.deviceIDHex))
    }

    /// `<relay>/v1/devices/<id>/ws`, with http turned into ws and https into wss.
    var webSocketURL: URL? {
        guard var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false) else { return nil }
        components.scheme = components.scheme?.lowercased() == "https" ? "wss" : "ws"
        components.path += "/v1/devices/\(deviceID)/ws"
        return components.url
    }

    /// Drops trailing slashes, so the generated client's `/v1/...` paths don't start with `//`.
    static func trimmed(_ url: URL) -> URL {
        guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return url }
        while components.path.hasSuffix("/") { components.path.removeLast() }
        return components.url ?? url
    }
}

/// Runs generated-client calls against one relay with a time limit, and turns every failure into a `RelayError`.
/// Shared by the service, the event feed and the connection tester, so each status code means the same everywhere.
struct RelayHTTP: Sendable {
    let transport: any ClientTransport
    let clock: any Clock<Duration>

    /// The URLSession transport the app uses. One ephemeral session for every call; its own timeout sits above the
    /// longest per-call limit (the 100 s challenge), so the limits set in `perform` are the ones that apply.
    static func defaultTransport() -> any ClientTransport {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        configuration.timeoutIntervalForRequest = 120
        return URLSessionTransport(configuration: .init(session: URLSession(configuration: configuration)))
    }

    func client(for endpoint: RelayEndpoint) -> Client {
        Client(
            serverURL: endpoint.baseURL,
            transport: transport,
            middlewares: [BearerMiddleware(token: endpoint.token), StatusMiddleware()]
        )
    }

    /// Runs `call` and gives up after `limit`, throwing `timeoutError`. Every other failure goes through
    /// `relayError(from:)`. Cancelling the calling task throws `CancellationError`.
    /// `mayHaveReachedRelay` is for a request that changes something: a server error, a reply that can't be read, or a lost
    /// connection with no response, is then `.timeoutUnknown` unless it failed before anything was sent.
    func perform<T: Sendable>(
        _ endpoint: RelayEndpoint,
        limit: Duration = .seconds(10),
        timeoutError: RelayError = .unreachable,
        mayHaveReachedRelay: Bool = false,
        _ call: @escaping @Sendable (Client) async throws -> T
    ) async throws -> T {
        let client = client(for: endpoint)
        let clock = clock
        do {
            return try await withThrowingTaskGroup(of: T.self) { group in
                group.addTask { try await call(client) }
                group.addTask {
                    try await clock.sleep(for: limit)
                    throw timeoutError
                }
                defer { group.cancelAll() }
                guard let value = try await group.next() else { throw RelayError.unreachable }
                return value
            }
        } catch {
            throw Self.relayError(from: error, mayHaveReachedRelay: mayHaveReachedRelay)
        }
    }

    /// The one place a thrown error becomes a `RelayError`. A status code was already turned into one by
    /// `StatusMiddleware`. A failure before any response (the network, DNS, TLS, a refused connection) is
    /// `.unreachable`, or `.timeoutUnknown` when `mayHaveReachedRelay` and the failure isn't one that always happens
    /// before the request is sent; a 2xx whose body can't be read is `.invalidResponse`, or `.timeoutUnknown` when
    /// `mayHaveReachedRelay`. Cancellation stays `CancellationError`.
    static func relayError(from error: any Error, mayHaveReachedRelay: Bool = false) -> any Error {
        if Task.isCancelled || error is CancellationError { return CancellationError() }
        if let error = error as? RelayError { return error }
        let unreadable: RelayError = mayHaveReachedRelay ? .timeoutUnknown : .invalidResponse
        if let error = error as? ClientError {
            if let relay = error.underlyingError as? RelayError {
                // A proxy in front of the relay can answer with a server error after passing the request on.
                return mayHaveReachedRelay && relay == .unreachable ? RelayError.timeoutUnknown : relay
            }
            if error.underlyingError is CancellationError { return CancellationError() }
            if error.response != nil { return unreadable }
            if mayHaveReachedRelay, !failedBeforeSending(error.underlyingError) { return RelayError.timeoutUnknown }
            return RelayError.unreachable
        }
        // Thrown by the caller's own reading of the output, for example `.ok` on an undocumented 2xx.
        return unreadable
    }

    /// Failures that can only happen before the request leaves the phone: no network path, no address for the host,
    /// or a refused connection. Anything else (a dropped connection, a timeout) may have come after it was sent.
    private static func failedBeforeSending(_ error: any Error) -> Bool {
        guard let code = (error as? URLError)?.code else { return false }
        switch code {
        case .notConnectedToInternet, .cannotFindHost, .dnsLookupFailed, .cannotConnectToHost: return true
        default: return false
        }
    }

    /// What a status code means. 2xx is success (nil).
    static func relayError(status: Int, operationID: String) -> RelayError? {
        switch status {
        case 200..<300: nil
        case 400: .rejected
        case 401: .unauthorized
        // The refuel edit answers 404 for a fill-up the relay doesn't know, not for an unknown device.
        case 404: ["patchRefuel", "deleteRefuel"].contains(operationID) ? .rejected : .deviceNotFound
        // Only these two wait for the car. For anything else it is the relay, or a proxy in front of it, that didn't answer.
        case 504 where ["postChallenge", "postCommand"].contains(operationID): .timeoutUnknown
        default: .unreachable
        }
    }
}

/// The calls both the app and the widget extension make.
extension RelayHTTP {
    /// `now` is read once the answer is here, because a run's end is worked out from that moment.
    func status(_ endpoint: RelayEndpoint, limit: Duration = .seconds(10), now: @Sendable () -> Date) async throws -> DeviceStatus {
        let dto = try await perform(endpoint, limit: limit) { client in
            try await client.getStatus(path: .init(deviceId: endpoint.deviceID)).ok.body.json
        }
        return RelayMapping.status(dto, now: now())
    }

    func registerPushToken(_ token: Data, kind: PushTokenKind, at endpoint: RelayEndpoint) async throws {
        let body = RelaySchemas.PushTokenRequest(kind: RelayMapping.pushTokenKind(kind), tokenHex: SigningKeyFormat.hex(token))
        _ = try await perform(endpoint) { client in
            try await client.putPushToken(path: .init(deviceId: endpoint.deviceID), body: .json(body)).noContent
        }
    }
}

/// Adds `Authorization: Bearer <token>` to every request.
struct BearerMiddleware: ClientMiddleware {
    let token: String

    func intercept(
        _ request: HTTPRequest, body: HTTPBody?, baseURL: URL, operationID: String,
        next: @Sendable (HTTPRequest, HTTPBody?, URL) async throws -> (HTTPResponse, HTTPBody?)
    ) async throws -> (HTTPResponse, HTTPBody?) {
        var request = request
        request.headerFields[.authorization] = "Bearer \(token)"
        return try await next(request, body, baseURL)
    }
}

/// Throws the `RelayError` for any status that isn't 2xx, so callers only ever see the success output.
struct StatusMiddleware: ClientMiddleware {
    func intercept(
        _ request: HTTPRequest, body: HTTPBody?, baseURL: URL, operationID: String,
        next: @Sendable (HTTPRequest, HTTPBody?, URL) async throws -> (HTTPResponse, HTTPBody?)
    ) async throws -> (HTTPResponse, HTTPBody?) {
        var (response, responseBody) = try await next(request, body, baseURL)
        if let error = RelayHTTP.relayError(status: response.status.code, operationID: operationID) { throw error }
        // The relay answers a delete with JSON, but its API file says text/plain, and the generated client refuses any
        // other type. It reads an answer without a type as it is.
        if operationID == "deleteRefuel" { response.headerFields[.contentType] = nil }
        return (response, responseBody)
    }
}
