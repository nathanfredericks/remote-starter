import RemoteStarterKit
import Foundation

/// Passes every call to `base`, and yields on `changes` when a save or a reset changes the relay setup. Onboarding and
/// Settings save through it, so the app can forget the old car, load the new setup's status and send it the push token
/// without a relaunch. It also keeps the widgets' copy of the setup the same.
nonisolated final class ObservedSettings: SettingsPersistence {
    let changes: AsyncStream<Void>
    private let continuation: AsyncStream<Void>.Continuation
    private let base: any SettingsPersistence
    private let sharedAccess: SharedRelayAccess

    init(_ base: any SettingsPersistence, sharedAccess: SharedRelayAccess = SharedRelayAccess()) {
        self.base = base
        self.sharedAccess = sharedAccess
        sharedAccess.save(base.loadConfiguration())
        (changes, continuation) = AsyncStream.makeStream(bufferingPolicy: .bufferingNewest(1))
    }

    func loadConfiguration() -> RelayConfiguration { base.loadConfiguration() }

    /// Settings saves on every close, so only a save that differs from the stored setup counts as a change.
    func saveConfiguration(_ configuration: RelayConfiguration) {
        let changed = base.loadConfiguration() != configuration
        base.saveConfiguration(configuration)
        sharedAccess.save(configuration)
        if changed { continuation.yield() }
    }

    var isOnboardingComplete: Bool { base.isOnboardingComplete }
    func setOnboardingComplete(_ complete: Bool) { base.setOnboardingComplete(complete) }
    func loadAppSettings() -> AppSettings? { base.loadAppSettings() }
    func saveAppSettings(_ settings: AppSettings) { base.saveAppSettings(settings) }

    func reset() {
        base.reset()
        sharedAccess.save(base.loadConfiguration())
        continuation.yield()
    }
}
