import RemoteStarterKit
import SwiftUI

struct RelayPage: View {
    @Bindable var model: OnboardingModel
    let next: () -> Void
    @FocusState private var field: Field?
    /// The last outcome that settled. Retyping resets the check, but the haptic and the announcement fire only when this changes.
    @State private var settled: ConnectionTestState?
    @State private var attempt = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private enum Field { case relay, token }

    var body: some View {
        Form {
            Section {
                LabeledField(title: SettingsCopy.relayAddress) {
                    RelayAddressField(text: $model.relayURL) { field = .token }
                        .focused($field, equals: .relay)
                        .submitLabel(.next)
                }
                LabeledField(title: SettingsCopy.token) {
                    TokenField(text: $model.token) { if model.canContinue(from: .relay) { next() } }
                        .focused($field, equals: .token)
                        .submitLabel(.continue)
                }
                CheckRow(state: model.relayCheck, testing: OnboardingCopy.checkingRelay, success: ConnectionTestState.ok.message?.title ?? "", tryAgain: tryAgain)
            } header: {
                Text(OnboardingCopy.relayIntro).textCase(nil).font(.subheadline)
            }
        }
        .task { if model.relayURL.isEmpty { field = .relay } }
        .task(id: [model.relayInput, attempt]) { await model.checkRelay() }
        .onChange(of: model.relayCheck) { _, new in
            guard new == .ok || new.isFailure, new != settled else { return }
            settled = new
            announce(new.message?.title ?? "")
        }
        .sensoryFeedback(.success, trigger: settled) { _, new in new == .ok }
        .sensoryFeedback(.error, trigger: settled) { _, new in new?.isFailure == true }
        .animation(.sheet(reduceMotion: reduceMotion), value: model.relayCheck)
        .bottomBar(OnboardingCopy.continue, isEnabled: model.canContinue(from: .relay), action: next)
    }

    /// Only asks for another check. The page's task runs it, so an edit still cancels it. Forgetting the last outcome lets
    /// the same failure be felt and heard again.
    private func tryAgain() {
        settled = nil
        attempt += 1
    }
}
