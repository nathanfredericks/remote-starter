import Foundation
import OpenAPIRuntime

/// Checks an address, token and device id against the relay's `GET status`, with a 10 s limit.
///
/// Without a device id it asks about the all-zero id: 401 means a bad token, and 200 or 404 mean the address and
/// token are good. With a device id, 200 is good, 404 is an unknown device and 401 a bad token. Anything else,
/// including no answer, is unreachable.
public struct RelayConnectionTester: ConnectionTester {
    /// Asked about when no device id has been entered yet.
    static let placeholderDeviceID = "0000000000000000"

    private let http: RelayHTTP

    /// - Parameters:
    ///   - transport: nil uses URLSession over an ephemeral session. Tests pass a stub.
    public init(transport: (any ClientTransport)? = nil, clock: any Clock<Duration> = ContinuousClock()) {
        http = RelayHTTP(transport: transport ?? RelayHTTP.defaultTransport(), clock: clock)
    }

    public func check(_ request: ConnectionCheck) async -> ConnectionTestResult {
        let deviceID = request.deviceIDHex.map(DeviceID.normalise) ?? Self.placeholderDeviceID
        let endpoint = RelayEndpoint(baseURL: RelayEndpoint.trimmed(request.relayURL), token: request.token, deviceID: deviceID)
        do {
            _ = try await http.perform(endpoint, limit: RelayVehicleService.Limit.request) { client in
                try await client.getStatus(path: .init(deviceId: deviceID)).ok.body.json
            }
            return .ok
        } catch RelayError.unauthorized {
            return .unauthorized
        } catch RelayError.deviceNotFound {
            return request.deviceIDHex == nil ? .ok : .deviceNotFound
        } catch {
            return .unreachable
        }
    }
}
