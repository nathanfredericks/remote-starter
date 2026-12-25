import RemoteStarterKit
import SwiftUI

/// The six step onboarding flow, a `NavigationStack` whose root is the welcome page.
/// It builds its model from the environment, then hands it to `OnboardingStack`.
public struct OnboardingFlowView: View {
    @Environment(\.settingsPersistence) private var settings
    @Environment(\.connectionTester) private var tester
    @Environment(\.signingKeyGenerator) private var keyGenerator
    @Environment(\.notificationPermission) private var permission
    @Environment(\.debugLaunch) private var debugLaunch

    public init() {}

    public var body: some View {
        OnboardingStack(
            model: OnboardingModel(settings: settings, tester: tester, keyGenerator: keyGenerator, permission: permission),
            startStep: debugLaunch.onboardingStep ?? .welcome
        )
    }
}

private struct OnboardingStack: View {
    @State private var model: OnboardingModel
    @State private var path: [OnboardingStep]
    @Environment(\.appStateController) private var appState
    @Environment(\.debugLaunch) private var debugLaunch

    init(model: OnboardingModel, startStep: OnboardingStep) {
        self.model = model
        self.path = OnboardingStep.allCases.filter { $0.rawValue > 1 && $0.rawValue <= startStep.rawValue }
    }

    var body: some View {
        NavigationStack(path: $path) {
            WelcomePage { advance(to: .relay) }
                .navigationDestination(for: OnboardingStep.self) { step in
                    let title = OnboardingCopy.title(for: step)
                    page(for: step)
                        .navigationTitle(title)
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            // The same title, spoken with the step's position.
                            ToolbarItem(placement: .principal) {
                                Text(title)
                                    .font(.headline)
                                    .accessibilityLabel(OnboardingCopy.stepPosition(title, step: step))
                                    .accessibilityAddTraits(.isHeader)
                            }
                        }
                }
        }
        .scrollsUnderBar(at: .top)
        // On the path and not in the last page, so it plays once, when that page is reached.
        .sensoryFeedback(.success, trigger: path.last) { _, new in new == .done }
        #if DEBUG
        // On appear, not in a task, so the answers are in place before the pages' own tasks look at them.
        .onAppear(perform: seedDebugLaunch)
        #endif
    }

    #if DEBUG
    /// A DEBUG launch opens on a later step, with good answers filled in for the steps before it.
    private func seedDebugLaunch() {
        guard let step = debugLaunch.onboardingStep else { return }
        model.seedSampleAnswers(before: step, includingCurrent: debugLaunch.fillsAnswers)
        if debugLaunch.createsKey { model.createKey() }
    }
    #endif

    @ViewBuilder
    private func page(for step: OnboardingStep) -> some View {
        switch step {
        case .welcome: WelcomePage { advance(to: .relay) }
        case .relay: RelayPage(model: model) { advance(to: .device) }
        case .device: DevicePage(model: model) { advance(to: .signingKey) }
        case .signingKey: SigningKeyPage(model: model) { advance(to: .notifications) }
        case .notifications: NotificationsPage(model: model) { advance(to: .done) }
        case .done: DonePage { model.finish(appState: appState) }
        }
    }

    private func advance(to step: OnboardingStep) {
        path.append(step)
    }
}

#if DEBUG
// MARK: - Previews

private func previewOnboarding(
    _ step: OnboardingStep,
    result: ConnectionTestResult? = nil,
    permission: NotificationAuthorization = .notDetermined,
    createsKey: Bool = false
) -> some View {
    OnboardingFlowView()
        .environment(\.debugLaunch, DebugLaunch(onboardingStep: step, createsKey: createsKey))
        .environment(\.connectionTester, MockConnectionTester(forced: result, delay: .milliseconds(300)))
        .environment(\.signingKeyGenerator, MockSigningKeyGenerator(seed: Data(repeating: 7, count: 32)))
        .environment(\.notificationPermission, MockNotificationPermission(status: permission))
        .environment(\.settingsPersistence, InMemorySettingsPersistence())
}

#Preview("1 Welcome") { previewOnboarding(.welcome) }
#Preview("2 Relay") { previewOnboarding(.relay) }
#Preview("2 Relay, unreachable") { previewOnboarding(.relay, result: .unreachable) }
#Preview("2 Relay, 401") { previewOnboarding(.relay, result: .unauthorized) }
#Preview("3 Device ID") { previewOnboarding(.device) }
#Preview("3 Device ID, 404") { previewOnboarding(.device, result: .deviceNotFound) }
#Preview("4 Signing key") { previewOnboarding(.signingKey) }
#Preview("4 Signing key, created") { previewOnboarding(.signingKey, createsKey: true) }
#Preview("5 Notifications") { previewOnboarding(.notifications) }
#Preview("5 Notifications, denied") { previewOnboarding(.notifications, permission: .denied) }
#Preview("5 Notifications, allowed") { previewOnboarding(.notifications, permission: .authorized) }
#Preview("6 Done") { previewOnboarding(.done) }
#Preview("Welcome, dark") { previewOnboarding(.welcome).preferredColorScheme(.dark) }
#Preview("Signing key, dark") { previewOnboarding(.signingKey, createsKey: true).preferredColorScheme(.dark) }
#Preview("Welcome, largest accessibility size") { previewOnboarding(.welcome).dynamicTypeSize(.accessibility5) }
#endif
