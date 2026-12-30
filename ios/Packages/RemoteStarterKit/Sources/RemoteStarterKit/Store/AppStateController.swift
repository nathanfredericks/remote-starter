import Foundation
import Observation

public enum AppState: Sendable, Hashable {
    case launching
    case onboarding
    case main
}

/// Owns the app-level state machine. `@main` and `RootView` stay thin and only observe `state`.
@Observable
@MainActor
public final class AppStateController {
    public private(set) var state: AppState = .launching
    /// The fill-up whose form the user asked for, from its notification, by the relay's number. iOS may have launched the
    /// app for that, so it waits here until Home is on screen and takes it.
    public var fillUpToEdit: UInt64?
    /// When the user tapped Start Car on the battery notification. Like the fill-up it waits here for Home, but not for
    /// long: an engine must not start for a tap the user has forgotten.
    public private(set) var startAsked: Date?

    static let startTapLifetime: TimeInterval = 60
    static let startNotificationLifetime: TimeInterval = 24 * 60 * 60

    @ObservationIgnored private let settings: any SettingsPersistence

    public init(settings: any SettingsPersistence) {
        self.settings = settings
    }

    /// Resolves `.launching` into `.onboarding` or `.main` from the persisted flag.
    public func start() {
        guard state == .launching else { return }
        transition(to: settings.isOnboardingComplete ? .main : .onboarding)
    }

    public func completeOnboarding() {
        settings.setOnboardingComplete(true)
        transition(to: .main)
    }

    /// Clears settings and returns to onboarding. The caller also clears the activity log, and the store forgets the car
    /// when it hears that the setup changed.
    /// The signing key stays in the Keychain, because the car still trusts it; onboarding shows it again.
    public func resetApp() {
        settings.reset()
        transition(to: .onboarding)
    }

    /// Start Car was tapped on a notification delivered at `delivered`. An old one says nothing about the car now, so it
    /// only opens the app.
    public func askForStart(delivered: Date, now: Date = .now) {
        guard now.timeIntervalSince(delivered) <= Self.startNotificationLifetime else { return }
        startAsked = now
    }

    /// Whether Home should start the car for a tap. Each tap counts once.
    public func takeStart(now: Date = .now) -> Bool {
        defer { startAsked = nil }
        guard let startAsked else { return false }
        return (0...Self.startTapLifetime).contains(now.timeIntervalSince(startAsked))
    }

    /// Jumps straight to a state. Previews and the scenario player use this.
    public func force(_ newState: AppState) {
        state = newState
    }

    private func transition(to newState: AppState) {
        guard Self.isValid(from: state, to: newState) else {
            assertionFailure("Invalid app state transition \(state) to \(newState)")
            return
        }
        state = newState
    }

    static func isValid(from: AppState, to: AppState) -> Bool {
        switch (from, to) {
        case (.launching, .onboarding), (.launching, .main), (.onboarding, .main), (.main, .onboarding): true
        default: false
        }
    }
}
