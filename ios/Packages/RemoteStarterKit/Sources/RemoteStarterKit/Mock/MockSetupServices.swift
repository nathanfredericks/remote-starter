#if DEBUG
import CryptoKit
import Foundation
import Synchronization

/// A connection tester with a realistic delay. Tests and screenshots force the result with `forced`.
/// Without it, the check follows hints in the input, so the flows can be tried by hand:
/// a host containing "offline" is unreachable, a token containing "bad" is rejected (401) and the device ID
/// 0000000000000000 is not found (404).
public final class MockConnectionTester: ConnectionTester {
    private struct State {
        var forced: ConnectionTestResult?
        var requests: [ConnectionCheck] = []
    }

    private let state: Mutex<State>
    private let delay: Duration

    public init(forced: ConnectionTestResult? = nil, delay: Duration = .milliseconds(900)) {
        state = Mutex(State(forced: forced))
        self.delay = delay
    }

    public var forced: ConnectionTestResult? {
        get { state.withLock { $0.forced } }
        set { state.withLock { $0.forced = newValue } }
    }

    /// Every check made so far.
    public var requests: [ConnectionCheck] { state.withLock { $0.requests } }

    public func check(_ request: ConnectionCheck) async -> ConnectionTestResult {
        let forced = state.withLock { state in
            state.requests.append(request)
            return state.forced
        }
        if delay > .zero { try? await Task.sleep(for: delay) }
        if let forced { return forced }
        if (request.relayURL.host() ?? "").contains("offline") { return .unreachable }
        if request.token.lowercased().contains("bad") { return .unauthorized }
        if request.deviceIDHex == "0000000000000000" { return .deviceNotFound }
        return .ok
    }
}

/// A real Ed25519 key pair whose private half is dropped, so the mock cannot sign. Pass `seed` (32 bytes) for a fixed key,
/// and `existing` to act as if a key were already kept.
public final class MockSigningKeyGenerator: SigningKeyGenerating {
    private let seed: Data?
    private let kept: Mutex<Data?>

    public init(seed: Data? = nil, existing: Data? = nil) {
        self.seed = seed
        kept = Mutex(existing)
    }

    public func publicKey() -> Data? { kept.withLock { $0 } }

    public func generatePublicKey() -> Data? {
        let seeded = seed.flatMap { try? Curve25519.Signing.PrivateKey(rawRepresentation: $0) }
        let publicKey = (seeded ?? Curve25519.Signing.PrivateKey()).publicKey.rawRepresentation
        kept.withLock { $0 = publicKey }
        return publicKey
    }
}

/// A permission whose answer the caller scripts. The prompt grants unless `grants` is false.
public final class MockNotificationPermission: NotificationPermission {
    private struct State {
        var status: NotificationAuthorization
        var grants: Bool
        var requests = 0
    }

    private let state: Mutex<State>

    public init(status: NotificationAuthorization = .notDetermined, grants: Bool = true) {
        state = Mutex(State(status: status, grants: grants))
    }

    public var requestCount: Int { state.withLock { $0.requests } }

    public func authorization() async -> NotificationAuthorization { state.withLock { $0.status } }

    public func request() async -> NotificationAuthorization {
        state.withLock { state in
            state.requests += 1
            if state.status == .notDetermined { state.status = state.grants ? .authorized : .denied }
            return state.status
        }
    }
}
#endif
