import RemoteStarterKit
import SwiftUI

extension View {
    /// Rich haptics, no sounds. A light tap when a fob press is accepted, then each result has its own feel: a heavy click
    /// for lock, two light taps for unlock, success for other confirmations and an error for refusals and faults.
    func homeHaptics(store: VehicleStore) -> some View {
        modifier(HomeHaptics(store: store))
    }
}

private struct HomeHaptics: ViewModifier {
    let store: VehicleStore
    @State private var secondUnlockTap = 0

    func body(content: Content) -> some View {
        content
            .sensoryFeedback(.impact(weight: .light), trigger: store.phase.acceptedFobPress) { _, new in new != nil }
            .sensoryFeedback(trigger: store.feedback) { _, new in
                switch new?.kind {
                case .confirmed(.lock): .impact(weight: .heavy)
                case .confirmed(.unlock): .impact(weight: .light)
                case .confirmed: .success
                case .refused, .fault: .error
                case nil: nil
                }
            }
            .sensoryFeedback(.impact(weight: .light), trigger: secondUnlockTap)
            .onChange(of: store.feedback) { _, new in
                guard new?.kind == .confirmed(.unlock) else { return }
                Task {
                    try? await Task.sleep(for: .milliseconds(140))
                    secondUnlockTap += 1
                }
            }
    }
}
