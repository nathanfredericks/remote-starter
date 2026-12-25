import AppIntents
import RemoteStarterKit

/// The Stop button on the Live Activity. Compiled into both the app and the widget extension, so the
/// extension can show the button and the app can run it. As a `LiveActivityIntent` it always runs in the app's process.
nonisolated struct StopRunIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Stop engine"
    static let description = IntentDescription("Turns off the engine during a remote start.")
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background

    func perform() async throws -> some IntentResult {
        // At the same time, so the Lock Screen doesn't hold up the command.
        async let marked: Void = ActivityKitLiveActivityController.markStop(.stopping)
        let failure = await CarRemote.send(.stop, from: .liveActivity)
        await marked
        // On success the store ends the activity itself. On failure the Lock Screen says so once, and the button stays.
        if let failure, !failure.isShownByFirstPress {
            await ActivityKitLiveActivityController.markStop(failure.mayHaveWorked ? .unconfirmed : .failed)
        }
        return .result()
    }
}
