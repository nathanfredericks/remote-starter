import RemoteStarterKit
import SwiftUI

struct DevicePage: View {
    @Bindable var model: OnboardingModel
    let next: () -> Void
    @FocusState private var focused: Bool
    @State private var settled: ConnectionTestState?
    @State private var attempt = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Form {
            Section {
                LabeledField(title: SettingsCopy.deviceID) {
                    DeviceIDField(text: $model.deviceID) { if model.canContinue(from: .device) { next() } }
                        .focused($focused)
                        .submitLabel(.continue)
                }
                CheckRow(state: model.deviceCheck, testing: OnboardingCopy.lookingForCar, success: OnboardingCopy.foundCar, tryAgain: tryAgain)
            } header: {
                Text(OnboardingCopy.deviceIntro).textCase(nil).font(.subheadline)
            } footer: {
                if model.deviceIDHasInvalidDigits {
                    WarningFootnote(text: OnboardingCopy.notHex, tint: .red)
                } else if !model.deviceIDIsValid {
                    Text(OnboardingCopy.digitsEntered(model.deviceDigitCount))
                }
            }
        }
        .task { if model.deviceID.isEmpty { focused = true } }
        .task(id: [model.deviceInput, attempt]) { await model.checkDevice(debounce: .milliseconds(600)) }
        .onChange(of: model.deviceCheck) { _, new in
            guard new == .ok || new.isFailure, new != settled else { return }
            settled = new
            announce(new == .ok ? OnboardingCopy.foundCar : (new.message?.title ?? ""))
        }
        .sensoryFeedback(.success, trigger: settled) { _, new in new == .ok }
        .sensoryFeedback(.error, trigger: settled) { _, new in new?.isFailure == true }
        .animation(.sheet(reduceMotion: reduceMotion), value: model.deviceCheck)
        .bottomBar(OnboardingCopy.continue, isEnabled: model.canContinue(from: .device), action: next)
    }

    /// Only asks for another check. The page's task runs it, so an edit still cancels it. Forgetting the last outcome lets
    /// the same failure be felt and heard again.
    private func tryAgain() {
        settled = nil
        attempt += 1
    }
}
