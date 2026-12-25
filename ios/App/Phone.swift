import RemoteStarterKit
import LocalAuthentication
import UIKit

/// The app's two answers about the phone itself, for commands that arrive while no screen is open.
enum Phone {
    /// iOS closes protected files about ten seconds after the phone locks, so a phone locked just now still counts as unlocked.
    static func lockState() -> PhoneLockState {
        guard LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: nil) else { return .noPasscode }
        return UIApplication.shared.isProtectedDataAvailable ? .unlocked : .locked
    }

    /// Keeps the app running after it leaves the screen, for as long as iOS allows or until the result is called.
    static func holdBackgroundTime(_ reason: String) -> @MainActor () -> Void {
        var id = UIBackgroundTaskIdentifier.invalid
        let end = { @MainActor in
            guard id != .invalid else { return }
            UIApplication.shared.endBackgroundTask(id)
            id = .invalid
        }
        id = UIApplication.shared.beginBackgroundTask(withName: reason) { MainActor.assumeIsolated { end() } }
        return end
    }
}
