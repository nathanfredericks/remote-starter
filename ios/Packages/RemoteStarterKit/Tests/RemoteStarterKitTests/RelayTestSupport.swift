import Foundation
import HTTPTypes
import OpenAPIRuntime
import Synchronization
@testable import RemoteStarterKit

/// Relay JSON as the relay writes it, taken from `crates/relay-server/API.md` and the relay's tests.
enum RelayJSON {
    static let deviceID = "0102030405060708"

    static let parkedFix = #"{"type":"ParkedFix","lat_e7":446476000,"lon_e7":-635806000,"acc_m":12,"age_min":3}"#

    /// A telemetry snapshot. Optional numbers are JSON text, so a test can pass `"null"`.
    static func snapshot(
        vbatMv: Int = 12_600, fuelPctX2: Int = 160, fuelAgeMin: Int = 3, doorsMask: Int = 17, flags: Int = 3,
        lockState: String = "Locked", lockLive: Bool = true, lockFromPress: Bool? = nil, vehicleState: String = #"{"type":"Parked"}"#,
        location: String = parkedFix, coolantC: String = "88", cabinCX10: String = "215",
        needsRepair: Bool = false, rangeKm: String = "420", rangeEstimated: Bool = false,
        odometerKm: String = "123456"
    ) -> String {
        """
        {"vbat_mv":\(vbatMv),"fuel_pct_x2":\(fuelPctX2),"fuel_age_min":\(fuelAgeMin),"doors_ajar_mask":\(doorsMask),\
        "doors":{"driver":true,"passenger":false,"rear_left":false,"rear_right":false,"trunk_ajar":true},\
        "lock_state":"\(lockState)","lock_live":\(lockLive),\(lockFromPress.map { #""lock_from_press":\#($0),"# } ?? "")"vehicle_state":\(vehicleState),"location":\(location),\
        "flags":\(flags),"range_km":\(rangeKm),"range_estimated":\(rangeEstimated),"odometer_km":\(odometerKm),\
        "coolant_c":\(coolantC),"cabin_c_x10":\(cabinCX10),\
        "needs_repair":\(needsRepair)}
        """
    }

    static func status(online: Bool = true, lastSeenMsAgo: String = "1500", snapshot: String = snapshot()) -> String {
        """
        {"device_id":"\(deviceID)","online":\(online),"last_seen_ms_ago":\(lastSeenMsAgo),"latest_snapshot":\(snapshot),\
        "telemetry_batches_received":3,"duplicate_batches_ignored":0,"alerts_received":1,\
        "last_keepalive_state":null,"last_keepalive_vbat_mv":null,\
        "maintenance":{"last_oil_change_km":null,"oil_interval_km":8000,"km_since_oil_change":null,"oil_change_due":false}}
        """
    }

    /// The trip in API.md, with the cost of its fuel.
    static let trip = """
        {"device_id":"0102030405060708","trip_id":5,"received_unix":1796573000,\
        "start_unix":1796428800,"end_unix":1796429700,"duration_s":900,\
        "start_fix":{"lat_e7":446476000,"lon_e7":-635806000,"accuracy_m":5,"age_s":4},\
        "end_fix":null,\
        "odo_start_km":1000,"odo_end_km":1012,"distance_m":11800,\
        "fuel_used_ml":1000,"fuel_method":"Maf",\
        "fuel_start_pct_x2":150,"fuel_end_pct_x2":null,"max_speed_kmh":100,\
        "zone":2,"price_source":"zone","price_tenths_cent_per_l":1546,\
        "price_effective_date":"2026-12-04","cost_millicents":154600,\
        "inventory_cost_millicents":154600}
        """

    /// The fill-up in API.md.
    static let refuel = """
        {"device_id":"0102030405060708","refuel_id":1,"detected_unix":1796573100,\
        "pct_before_x2":40,"pct_after_x2":160,\
        "location":{"lat_e7":446476000,"lon_e7":-635806000,"accuracy_m":5,"age_s":30},\
        "raw_litres_ml":30660,"est_litres_ml":30660,\
        "zone":2,"price_source":"zone","price_tenths_cent_per_l":1546,\
        "price_effective_date":"2026-12-04","cost_millicents":4740036,\
        "actual_litres_ml":null,"actual_total_millicents":null,"edited_unix":null,\
        "estimated":true,"litres_ml":30660,"total_millicents":4740036}
        """

    static let prices = """
        {"current":[{"effective_date":"2026-12-04","effective_unix":1796342400,"zone":1,\
        "min_tenths_cent":1540,"max_tenths_cent":1570,"fetched_unix":1796572771},\
        {"effective_date":"2026-12-04","effective_unix":1796342400,"zone":2,\
        "min_tenths_cent":1546,"max_tenths_cent":1580,"fetched_unix":1796572771}],\
        "history":[],"stale":false,"last_success_unix":1796572771,"last_error":null}
        """

    static let settings = """
        {"climate":{"enabled":true,"heat_below_c":-8,"ac_above_c":27,"notify_mild_days":true,\
        "home":{"lat":44.6476,"lon":-63.5806},"home_radius_m":200},\
        "unlocked_reminder_min":10,"manual_price_tenths_cent":1625}
        """

    static let maintenance = #"{"last_oil_change_km":123456,"oil_interval_km":8000,"km_since_oil_change":1200,"oil_change_due":false}"#

    static func commandResponse(_ outcome: String = #"{"status":"confirmed"}"#) -> String {
        #"{"outcome":\#(outcome),"snapshot":\#(snapshot())}"#
    }

    static let challenge = #"{"nonce_hex":"000102030405060708090a0b0c0d0e0f","req_id":7}"#

    static func decode<T: Decodable>(_ type: T.Type, _ json: String) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(json.utf8))
    }
}

/// A transport that answers from a script and records every request.
final class StubTransport: ClientTransport, Sendable {
    struct Request: Sendable {
        var request: HTTPRequest
        var body: Data?
        var baseURL: URL
        var operationID: String

        var json: [String: Any]? {
            body.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
        }
    }

    /// Returns the status code and body for a request, or throws to fail the transport.
    typealias Responder = @Sendable (Request) async throws -> (Int, String)

    private let responder: Mutex<Responder>
    private let recorded = Mutex<[Request]>([])

    init(_ responder: @escaping Responder) {
        self.responder = Mutex(responder)
    }

    /// Every request gets `status` and `body`.
    convenience init(status: Int, body: String = "") {
        self.init { _ in (status, body) }
    }

    func respond(_ responder: @escaping Responder) {
        self.responder.withLock { $0 = responder }
    }

    var requests: [Request] { recorded.withLock { $0 } }

    func requests(_ operationID: String) -> [Request] { requests.filter { $0.operationID == operationID } }

    func send(_ request: HTTPRequest, body: HTTPBody?, baseURL: URL, operationID: String) async throws -> (HTTPResponse, HTTPBody?) {
        var data: Data?
        if let body { data = try await Data(collecting: body, upTo: 16 * 1024 * 1024) }
        let entry = Request(request: request, body: data, baseURL: baseURL, operationID: operationID)
        recorded.withLock { $0.append(entry) }
        let (status, text) = try await responder.withLock { $0 }(entry)
        var response = HTTPResponse(status: .init(code: status))
        response.headerFields[.contentType] = "application/json"
        return (response, text.isEmpty ? nil : HTTPBody(text))
    }
}

/// Answers the relay's routes with good bodies, unless a test overrides one operation's status.
struct RelayRoutes {
    static func ok(_ request: StubTransport.Request) -> (Int, String) {
        switch request.operationID {
        case "getStatus": (200, RelayJSON.status())
        case "postChallenge": (200, RelayJSON.challenge)
        case "postCommand": (200, RelayJSON.commandResponse())
        case "getFuelPrices": (200, RelayJSON.prices)
        case "getFuelInventory": (200, #"{"tank_litres":51.1,"confidence":"unknown"}"#)
        case "getMaintenance", "logOilChange": (200, RelayJSON.maintenance)
        case "postOta": (200, #"{"status":"stored","version":65793,"size":4}"#)
        case "putPushToken": (204, "")
        case "getRefuels": (200, #"{"refuels":[\#(RelayJSON.refuel)],"calibration_factor":1.0,"calibration_samples":0}"#)
        case "patchRefuel": (200, RelayJSON.refuel)
        case "getSettings", "putSettings": (200, RelayJSON.settings)
        case "getTrips": (200, #"{"trips":[\#(RelayJSON.trip)]}"#)
        default: (500, #"{"error":"no route"}"#)
        }
    }
}

/// Opens once, with no delay. Resolves `open()` once and from then on stays open.
final class AsyncGate: Sendable {
    private let state = Mutex<(open: Bool, waiters: [CheckedContinuation<Void, Never>])>((false, []))

    func wait() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let ready = state.withLock { state -> Bool in
                if state.open { return true }
                state.waiters.append(continuation)
                return false
            }
            if ready { continuation.resume() }
        }
    }

    func open() {
        let waiters = state.withLock { state -> [CheckedContinuation<Void, Never>] in
            state.open = true
            defer { state.waiters.removeAll() }
            return state.waiters
        }
        for waiter in waiters { waiter.resume() }
    }
}

/// A WebSocket the test feeds frames to, or fails.
final class FakeSocket: RelayWebSocket {
    private struct State {
        var frames: [String] = []
        var failure: (any Error)?
        var waiter: CheckedContinuation<String, any Error>?
        var closed = false
        var answersPings = true
    }

    private let state = Mutex(State())

    var isClosed: Bool { state.withLock { $0.closed } }
    /// True while `receive()` waits for a frame.
    var isWaiting: Bool { state.withLock { $0.waiter != nil } }

    func push(_ text: String) {
        let waiter = state.withLock { state -> CheckedContinuation<String, any Error>? in
            guard let waiter = state.waiter else {
                state.frames.append(text)
                return nil
            }
            state.waiter = nil
            return waiter
        }
        waiter?.resume(returning: text)
    }

    /// The connection drops.
    func fail() {
        let waiter = state.withLock { state -> CheckedContinuation<String, any Error>? in
            state.failure = URLError(.networkConnectionLost)
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume(throwing: URLError(.networkConnectionLost))
    }

    /// The connection dies without a sign: no frame, no error and no answer to a ping.
    func goSilent() { state.withLock { $0.answersPings = false } }

    func ping() async throws {
        // Longer than any test, so only cancelling ends it.
        if !state.withLock({ $0.answersPings }) { try await Task.sleep(for: .seconds(3600)) }
    }

    func receive() async throws -> String {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<String, any Error>) in
                let ready = state.withLock { state -> Result<String, any Error>? in
                    if state.closed { return .failure(URLError(.cancelled)) }
                    if !state.frames.isEmpty { return .success(state.frames.removeFirst()) }
                    if let failure = state.failure { return .failure(failure) }
                    state.waiter = continuation
                    return nil
                }
                if let ready { continuation.resume(with: ready) }
            }
        } onCancel: {
            close()
        }
    }

    func close() {
        let waiter = state.withLock { state -> CheckedContinuation<String, any Error>? in
            state.closed = true
            defer { state.waiter = nil }
            return state.waiter
        }
        waiter?.resume(throwing: URLError(.cancelled))
    }
}

/// Hands out a new `FakeSocket` for every open and records the requests.
final class FakeSocketOpener: Sendable {
    private let state = Mutex<(requests: [URLRequest], sockets: [FakeSocket])>(([], []))

    var requests: [URLRequest] { state.withLock { $0.requests } }
    var sockets: [FakeSocket] { state.withLock { $0.sockets } }

    var opener: RelayWebSocketOpener {
        { [self] request in
            let socket = FakeSocket()
            state.withLock {
                $0.requests.append(request)
                $0.sockets.append(socket)
            }
            return socket
        }
    }
}

/// Collects a stream's events for later checks.
final class EventLog: Sendable {
    private final class Storage: Sendable {
        let events = Mutex<[VehicleEvent]>([])
    }

    private let storage: Storage
    private let task: Task<Void, Never>

    init(_ stream: AsyncStream<VehicleEvent>) {
        let storage = Storage()
        self.storage = storage
        task = Task {
            for await event in stream { storage.events.withLock { $0.append(event) } }
        }
    }

    deinit { task.cancel() }

    var events: [VehicleEvent] { storage.events.withLock { $0 } }

    var connectionStates: [ConnectionState] {
        events.compactMap { if case .connection(let state) = $0 { state } else { nil } }
    }

    var statuses: [DeviceStatus] {
        events.compactMap { if case .status(let status) = $0 { status } else { nil } }
    }

    var waitingForCarCount: Int { events.count(where: { $0 == .waitingForCar }) }
}

/// A configuration that can change while a test runs.
final class ConfigurationBox: Sendable {
    private let value: Mutex<RelayConfiguration>

    init(_ configuration: RelayConfiguration = .test) {
        value = Mutex(configuration)
    }

    func set(_ configuration: RelayConfiguration) { value.withLock { $0 = configuration } }

    var provider: @Sendable () -> RelayConfiguration {
        { [self] in value.withLock { $0 } }
    }
}

extension RelayConfiguration {
    static let test = RelayConfiguration(relayURL: "https://relay.test", token: "t0k", deviceIDHex: RelayJSON.deviceID)
}
