import AppIntents
import RemoteStarterKit
import SwiftUI

// What Siri and Shortcuts can do. They are separate from the buttons' intents, so a question before Start or Unlock never
// slows a button down. The app target alone has them, so they run in the app, which holds the signing key.

/// A failure in the app's own words. Siri says any other kind of error as "something went wrong".
nonisolated struct SiriFailure: Error, CustomLocalizedStringResourceConvertible {
    let failure: CommandFailure
    var localizedStringResource: LocalizedStringResource { "\(failure.reason.sentences)" }
}

extension AppIntent {
    /// Sends the command and returns what Siri says when it worked.
    nonisolated fileprivate func send(_ kind: VehicleCommand.Kind, minutes: Int? = nil) async throws -> IntentDialog {
        if let failure = await CarRemote.send(kind, minutes: minutes, from: .siri) { throw SiriFailure(failure: failure) }
        return IntentDialog(stringLiteral: SiriCopy.done(kind))
    }
}

// MARK: - Commands

struct LockCarIntent: AppIntent {
    static let title: LocalizedStringResource = "Lock car"
    static let description = IntentDescription("Locks all the car’s doors.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.alwaysAllowed

    func perform() async throws -> some IntentResult & ProvidesDialog {
        .result(dialog: try await send(.lock))
    }
}

struct UnlockCarIntent: AppIntent {
    static let title: LocalizedStringResource = "Unlock car"
    static let description = IntentDescription("Unlocks all the car’s doors, after asking if you’re sure.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult & ProvidesDialog {
        try await requestConfirmation(
            actionName: .custom(acceptLabel: "Unlock", acceptAlternatives: [], denyLabel: "Cancel", denyAlternatives: []),
            dialog: IntentDialog(stringLiteral: SiriCopy.unlockQuestion),
            // The card has the question as its title.
            showDialogAsPrompt: false
        ) { SiriConfirmCard(question: .unlock) }
        return .result(dialog: try await send(.unlock))
    }
}

/// A `LiveActivityIntent`, so the run can go on the Lock Screen while the app is closed.
struct StartCarIntent: LiveActivityIntent {
    static let title: LocalizedStringResource = "Start car"
    static let description = IntentDescription("Starts the engine for a number of minutes, after asking if you’re sure.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    @Parameter(title: "Minutes", description: "How long the engine runs, in minutes. Leave empty for the Run time in Settings.", inclusiveRange: (1, 30))
    var minutes: Int?

    static var parameterSummary: some ParameterSummary { Summary("Start car for \(\.$minutes) minutes") }

    func perform() async throws -> some IntentResult & ProvidesDialog {
        let runMinutes = if let minutes { minutes } else { await CarRemote.car?.runMinutes() ?? RunSettings.defaultMinutes }
        try await requestConfirmation(
            actionName: .start,
            dialog: IntentDialog(
                full: LocalizedStringResource(stringLiteral: SiriCopy.startQuestionSpoken(minutes: runMinutes)),
                supporting: LocalizedStringResource(stringLiteral: SiriCopy.startQuestion)
            ),
            showDialogAsPrompt: false
        ) { SiriConfirmCard(question: .start(minutes: runMinutes)) }
        return .result(dialog: try await send(.start, minutes: runMinutes))
    }
}

struct StopCarIntent: AppIntent {
    static let title: LocalizedStringResource = "Stop car"
    static let description = IntentDescription("Turns off an engine that was started remotely.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.alwaysAllowed

    func perform() async throws -> some IntentResult & ProvidesDialog {
        .result(dialog: try await send(.stop))
    }
}

struct AddTimeIntent: AppIntent {
    static let title: LocalizedStringResource = "Add time"
    static let description = IntentDescription("Adds 5 minutes to a remote start, up to 30 minutes in all.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.alwaysAllowed

    func perform() async throws -> some IntentResult & ProvidesDialog {
        _ = try await send(.extendRun)
        let state = await CarRemote.car?.currentState() ?? .unknown
        return .result(dialog: IntentDialog(stringLiteral: state.spokenTimeAdded()))
    }
}

struct PanicIntent: AppIntent {
    static let title: LocalizedStringResource = "Panic"
    static let description = IntentDescription("Sets off the car’s alarm to help you find it. Run it again to stop the alarm.")
    static let supportedModes: IntentModes = .background
    static let authenticationPolicy = IntentAuthenticationPolicy.requiresAuthentication

    func perform() async throws -> some IntentResult & ProvidesDialog {
        .result(dialog: try await send(.panicPress))
    }
}

// MARK: - Questions

struct IsCarLockedIntent: AppIntent {
    static let title: LocalizedStringResource = "Is my car locked?"
    static let description = IntentDescription("Says if the car is locked and shows its status.")
    static let supportedModes: IntentModes = .background

    func perform() async throws -> some IntentResult & ReturnsValue<Bool?> & ProvidesDialog & ShowsSnippetView {
        let state = await CarRemote.car?.currentState() ?? .unknown
        // A shortcut takes this as true now, so an old answer gives it nothing.
        let isLocked: Bool? = state.isFresh() && state.reportedLockState != .unknown ? state.reportedLockState == .locked : nil
        return .result(value: isLocked, dialog: IntentDialog(stringLiteral: state.spokenLock()), view: SiriStatusCard(state: state))
    }
}

struct FuelLevelIntent: AppIntent {
    static let title: LocalizedStringResource = "How much fuel do I have?"
    static let description = IntentDescription("Says how full the tank is and shows the car’s status.")
    static let supportedModes: IntentModes = .background

    func perform() async throws -> some IntentResult & ReturnsValue<Double?> & ProvidesDialog & ShowsSnippetView {
        let state = await CarRemote.car?.currentState() ?? .unknown
        return .result(value: state.fuelPercent, dialog: IntentDialog(stringLiteral: state.spokenFuel()), view: SiriStatusCard(state: state))
    }
}

// MARK: - Siri AI, from iOS 27.3

@available(iOS 27.3, *) extension LockCarIntent: ToolIntent {}
@available(iOS 27.3, *) extension UnlockCarIntent: ToolIntent {}
@available(iOS 27.3, *) extension StartCarIntent: ToolIntent {}
@available(iOS 27.3, *) extension StopCarIntent: ToolIntent {}
@available(iOS 27.3, *) extension AddTimeIntent: ToolIntent {}
@available(iOS 27.3, *) extension PanicIntent: ToolIntent {}
@available(iOS 27.3, *) extension IsCarLockedIntent: ToolIntent {}
@available(iOS 27.3, *) extension FuelLevelIntent: ToolIntent {}

// MARK: - Phrases

/// Works right after installing. Every phrase needs the app's name; "My Car" is its second name, in Info.plist.
struct RemoteStarterShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: LockCarIntent(), phrases: ["Lock \(.applicationName)", "Lock the car with \(.applicationName)"],
            shortTitle: "Lock", systemImageName: "lock.fill"
        )
        AppShortcut(
            intent: UnlockCarIntent(), phrases: ["Unlock \(.applicationName)", "Unlock the car with \(.applicationName)"],
            shortTitle: "Unlock", systemImageName: "lock.open.fill"
        )
        AppShortcut(
            intent: StartCarIntent(), phrases: ["Start \(.applicationName)", "Start the car with \(.applicationName)", "Warm up \(.applicationName)"],
            shortTitle: "Start", systemImageName: "power"
        )
        AppShortcut(
            intent: StopCarIntent(), phrases: ["Stop \(.applicationName)", "Turn off \(.applicationName)", "Stop the car with \(.applicationName)"],
            shortTitle: "Stop", systemImageName: "stop.fill"
        )
        AppShortcut(
            intent: AddTimeIntent(), phrases: ["Add time to \(.applicationName)", "Keep \(.applicationName) running"],
            shortTitle: "Add time", systemImageName: "plus"
        )
        AppShortcut(
            intent: PanicIntent(), phrases: ["Find \(.applicationName)", "Press panic in \(.applicationName)"],
            shortTitle: "Panic", systemImageName: "speaker.wave.3.fill"
        )
        AppShortcut(
            intent: IsCarLockedIntent(), phrases: ["Is \(.applicationName) locked", "Check \(.applicationName)", "Did I lock \(.applicationName)"],
            shortTitle: "Is it locked?", systemImageName: "car.fill"
        )
        AppShortcut(
            intent: FuelLevelIntent(), phrases: ["How much fuel does \(.applicationName) have", "How much gas is in \(.applicationName)"],
            shortTitle: "Fuel", systemImageName: "fuelpump.fill"
        )
    }
}
