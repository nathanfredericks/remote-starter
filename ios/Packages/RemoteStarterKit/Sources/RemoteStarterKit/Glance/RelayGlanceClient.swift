import Foundation

/// The two things the widget extension asks the relay for. It has no way to send a command.
public struct RelayGlanceClient: Sendable {
    private static let limit: Duration = .seconds(8)
    private let configuration: RelayConfiguration
    private let http: RelayHTTP

    public init(configuration: RelayConfiguration) {
        self.init(configuration: configuration, http: RelayHTTP(transport: RelayHTTP.defaultTransport(), clock: ContinuousClock()))
    }

    init(configuration: RelayConfiguration, http: RelayHTTP) {
        self.configuration = configuration
        self.http = http
    }

    public func status() async throws -> DeviceStatus {
        try await http.status(RelayEndpoint(configuration), limit: Self.limit, now: { Date() })
    }

    /// Lets the relay reload the widgets or controls when the car changes.
    public func registerPushToken(_ token: Data, kind: PushTokenKind) async throws {
        try await http.registerPushToken(token, kind: kind, at: RelayEndpoint(configuration))
    }
}
