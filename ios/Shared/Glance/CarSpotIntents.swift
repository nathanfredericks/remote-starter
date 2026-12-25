import AppIntents
import RemoteStarterKit

// The intents behind the Lock Screen buttons and controls. The widgets' settings are in `CarWidgets.swift`:
// they belong to the extension only, and `@Parameter` can't sit in a `nonisolated` type.
//
// One type per action, because `authenticationPolicy` is fixed per type. Which ones need an unlocked phone follows
// `VehicleCommand.Kind.needsUnlockedPhone`, which the app checks again before it sends anything.
// As `LiveActivityIntent`s they run in the app's process: only the app holds the signing key, and only this kind of
// intent may put a run on the Lock Screen while the app is closed.

nonisolated struct GlanceLockIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Lock"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.alwaysAllowed

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.lock, from: .button)
        return .result()
    }
}

nonisolated struct GlanceStopIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Stop"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.alwaysAllowed

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.stop, from: .button)
        return .result()
    }
}

nonisolated struct GlanceUnlockIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Unlock"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.unlock, from: .button)
        return .result()
    }
}

nonisolated struct GlanceStartIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Start"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.start, from: .button)
        return .result()
    }
}

nonisolated struct GlancePanicIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Panic"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.panicPress, from: .button)
        return .result()
    }
}

nonisolated struct GlanceTrunkIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Trunk"
    static let isDiscoverable = false
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult {
        await CarRemote.send(.trunkRelease, from: .button)
        return .result()
    }
}
