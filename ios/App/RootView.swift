import RemoteStarterKit
import RemoteStarterUI
import SwiftUI

/// Switches on `AppStateController.state`. No logic lives here.
struct RootView: View {
    @Environment(\.appStateController) private var appState
    @Environment(\.vehicleStore) private var store
    #if DEBUG
    @Environment(\.debugLaunch) private var debugLaunch
    #endif
    let dependencies: AppDependencies

    var body: some View {
        #if DEBUG
        if debugLaunch.sheet == .lockScreen {
            LockScreenGallery()
        } else {
            content
        }
        #else
        content
        #endif
    }

    private var content: some View {
        ZStack {
            switch appState.state {
            case .launching:
                Color(.systemBackground)
                    .ignoresSafeArea()
                    .transition(.opacity)
            case .onboarding:
                OnboardingFlowView()
                    .transition(.opacity)
            case .main:
                // After a reset Home goes at once, because the car it shows is being forgotten.
                HomeView()
                    .transition(.asymmetric(insertion: .opacity, removal: .identity))
            }
        }
        .animation(.default, value: appState.state)
        .task { appState.start() }
        .task(id: appState.state) {
            // Before the setup is done there is no relay to ask.
            // A fixture launch (DEBUG) keeps the fixture's state, so it never loads from the mock service.
            guard appState.state == .main, !dependencies.isFixture else { return }
            store.start()
        }
    }
}
