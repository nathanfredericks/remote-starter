import AppIntents
import RemoteStarterKit

/// The +5 min button on the Live Activity. Compiled into both the app and the widget extension, like `StopRunIntent`.
nonisolated struct ExtendRunIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Extend run"
    static let description = IntentDescription("Adds time during a remote start.")
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background

    func perform() async throws -> some IntentResult {
        // At the same time, so the Lock Screen doesn't hold up the command.
        async let marked: Void = ActivityKitLiveActivityController.markExtend(.adding)
        let failure = await CarRemote.send(.extendRun, from: .liveActivity)
        await marked
        let status: RunExtendStatus = if let failure { failure.mayHaveWorked ? .unconfirmed : .failed } else { .none }
        await ActivityKitLiveActivityController.markExtend(status)
        return .result()
    }
}
