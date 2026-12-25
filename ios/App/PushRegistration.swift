import RemoteStarterKit
import os
import UIKit

/// Hands the phone's APNs token to the relay, so alerts and the silent push about parking arrive while the app is closed.
/// Only a launch on the relay service has one.
///
/// `update()` runs each time the app becomes active. It sends the widgets' and controls' tokens, and asks the system for the
/// phone's, which comes back through `AppDelegate` to `received(_:)`. After the relay takes that one it is not asked again
/// until the setup changes. None of them needs permission for notifications: without it iOS only keeps alerts from showing.
/// Nothing is sent until the store has a good status for the current setup, so a wrong device ID never leaves a stale
/// token on the relay; the app calls `update()` again when the connection turns good.
/// Failures are logged and retried on the next activation; the user never sees them.
final class PushRegistration {
    private nonisolated static let log = Logger(subsystem: AppID.bundle, category: "PushRegistration")

    private let service: any VehicleService
    /// The relay has this launch's token for the current setup.
    private var isRegistered = false
    /// True once the relay answered a status for the current setup. The app sets it to read the store's connection.
    var isConnectionGood: () -> Bool = { false }

    init(service: any VehicleService) {
        self.service = service
    }

    func update() async {
        guard isConnectionGood() else { return }
        await GlancePushTokens.sendAll()
        if !isRegistered { UIApplication.shared.registerForRemoteNotifications() }
    }

    /// Connected or offline: the relay knows this device. Anything else may be a wrong relay, token or device ID.
    static func isGood(_ connection: ConnectionState) -> Bool {
        switch connection {
        case .connected, .offline: true
        case .loading, .unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration: false
        }
    }

    /// Onboarding or Settings saved a different relay or device: send the token again.
    func configurationChanged() async {
        isRegistered = false
        await update()
    }

    func received(_ token: Data) async {
        // The setup may have changed, or its status failed, since the token was asked for. The next good status asks again.
        guard isConnectionGood() else { return }
        do {
            try await service.registerPushToken(token, kind: .alert)
            isRegistered = true
        } catch {
            Self.log.error("The relay did not take the push token: \(String(describing: error), privacy: .public)")
        }
    }

    /// The token of the run on the Lock Screen, so the relay can update it while the app is closed. Without it the Lock
    /// Screen never hears of a stall or a stop, so a weak signal gets three tries. Answers whether the relay took it.
    nonisolated static func sendLiveActivityToken(_ token: Data, to service: any VehicleService) async -> Bool {
        for delay in [0, 2, 5] {
            try? await Task.sleep(for: .seconds(delay))
            do {
                try await service.registerPushToken(token, kind: .liveActivity)
                return true
            } catch {
                log.error("The relay did not take the Live Activity token: \(String(describing: error), privacy: .public)")
            }
        }
        return false
    }

    func failed(_ error: any Error) {
        Self.log.error("Could not register for remote notifications: \(String(describing: error), privacy: .public)")
    }
}

/// Receives the APNs token and silent pushes from the system. The app sets both once its graph exists, at launch, because
/// a push can start the app without any screen. Fixture and mock launches leave `push` nil, so they never register.
final class AppDelegate: NSObject, UIApplicationDelegate {
    var push: PushRegistration?
    var carParked: () async -> Void = {}

    /// The relay's silent push when the car has parked: its new spot is where walking away starts.
    func application(_ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any]) async -> UIBackgroundFetchResult {
        guard userInfo["refresh"] as? String == "parked" else { return .noData }
        await carParked()
        return .newData
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        guard let push else { return }
        Task { await push.received(deviceToken) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        push?.failed(error)
    }
}
