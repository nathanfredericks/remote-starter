import RemoteStarterKit
import SwiftUI

struct SigningKeyPage: View {
    @Bindable var model: OnboardingModel
    let next: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Form {
            Section {} header: {
                Text(OnboardingCopy.keyIntro).textCase(nil).font(.subheadline)
            } footer: {
                if model.failedKeySaves > 0 { WarningFootnote(text: SettingsCopy.keyNotSaved, tint: .red) }
            }
            if let hex = model.publicKeyHex {
                Section {
                    QRCodeView(text: hex)
                        .frame(maxWidth: 168)
                        // The code needs a light quiet zone to scan, so it keeps its white background in dark mode.
                        .padding(16)
                        .background(.white, in: .rect(cornerRadius: 12))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 8)
                        .listRowInsets(EdgeInsets())
                }
                Section {
                    PublicKeyBlock(hex: hex)
                } header: {
                    Text(SettingsCopy.publicKeyTitle)
                } footer: {
                    Text(OnboardingCopy.keyNextStep)
                }
            }
        }
        .sensoryFeedback(.success, trigger: model.publicKeyHex) { _, new in new != nil }
        .sensoryFeedback(.error, trigger: model.failedKeySaves) { _, new in new > 0 }
        .onChange(of: model.failedKeySaves) { _, new in if new > 0 { announce(SettingsCopy.keyNotSaved) } }
        .animation(.sheet(reduceMotion: reduceMotion), value: model.publicKeyHex)
        .animation(.sheet(reduceMotion: reduceMotion), value: model.failedKeySaves)
        .bottomBar(
            model.publicKeyHex == nil ? SettingsCopy.createKey : OnboardingCopy.continue
        ) {
            if model.publicKeyHex == nil { model.createKey() } else { next() }
        }
    }
}
