import RemoteStarterKit
import RemoteStarterUI
import SwiftUI

@main
struct RemoteStarterApp: App {
    @State private var dependencies: AppDependencies
    #if DEBUG
    @State private var debug: DebugSetup
    #endif
    @UIApplicationDelegateAdaptor private var appDelegate: AppDelegate
    @Environment(\.scenePhase) private var scenePhase

    init() {
        #if DEBUG
        let debug = DebugSetup()
        _debug = State(initialValue: debug)
        let dependencies = debug.dependencies
        #else
        let dependencies = AppDependencies()
        #endif
        _dependencies = State(initialValue: dependencies)
        appDelegate.push = dependencies.push
        appDelegate.carParked = { [store = dependencies.store] in await store.carParked() }
    }

    var body: some Scene {
        WindowGroup {
            RootView(dependencies: dependencies)
                .environment(\.vehicleStore, dependencies.store)
                .environment(\.appStateController, dependencies.appState)
                .environment(\.settingsPersistence, dependencies.settings)
                .environment(\.connectionTester, dependencies.connectionTester)
                .environment(\.signingKeyGenerator, dependencies.signingKeyGenerator)
                .environment(\.notificationPermission, dependencies.notificationPermission)
                .environment(\.locationAccess, dependencies.locationAccess)
                .task(id: scenePhase) {
                    // ActivityKit refuses a request while the app is not in the foreground, so wait for .active.
                    guard scenePhase == .active else { return }
                    #if DEBUG
                    await debug.runHooks()
                    #endif
                    await dependencies.becameActive()
                }
                #if DEBUG
                .environment(\.debugLaunch, debug.launch)
                .environment(\.scenarioPlayer, debug.scenarioPlayer)
                #endif
        }
    }
}
