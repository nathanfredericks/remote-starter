import Foundation
import LocalAuthentication

/// Asks for Face ID, Touch ID or the device passcode before a sensitive command.
public struct DeviceAuthenticator: Authenticator {
    public init() {}

    public func authenticate(reason: String) async -> AuthResult {
        // A fresh context each time, so an earlier success is never reused.
        let context = LAContext()
        do {
            return try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: reason) ? .success : .failed
        } catch {
            return Self.map(error)
        }
    }

    static func map(_ error: any Error) -> AuthResult {
        guard let error = error as? LAError else { return .failed }
        switch error.code {
        case .userCancel, .systemCancel, .appCancel: return .cancelled
        case .passcodeNotSet, .biometryNotAvailable, .biometryNotEnrolled: return .unavailable
        default: return .failed
        }
    }
}
