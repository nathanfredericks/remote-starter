#if DEBUG
import Foundation

/// The widget states the debug gallery shows, built from the app's own preview fixtures.
public enum GlanceFixture: String, Sendable, Hashable, CaseIterable, Identifiable {
    case locked, unlocked, running, doorOpen, lowFuel, offline, neverLoaded

    public var id: String { rawValue }

    public func state(now: Date = .now) -> GlanceState {
        func make(_ fixture: PreviewFixture) -> GlanceState { GlanceState(status: PreviewFixtures.deviceStatus(for: fixture, now: now)) }
        switch self {
        case .locked: return make(.parkedLocked)
        case .unlocked: return make(.parkedUnlocked)
        case .running: return make(.running)
        case .doorOpen: return make(.doorsOpen)
        case .lowFuel: return make(.fuelTooLow)
        case .offline:
            var state = make(.offline)
            state.seenAt = now.addingTimeInterval(-3 * 3600)
            return state
        case .neverLoaded: return .unknown
        }
    }
}
#endif
