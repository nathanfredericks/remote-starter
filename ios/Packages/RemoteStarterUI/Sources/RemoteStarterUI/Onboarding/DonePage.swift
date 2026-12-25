import RemoteStarterKit
import SwiftUI

struct DonePage: View {
    let finish: () -> Void

    var body: some View {
        ScrollView {
            Hero(symbolName: "checkmark.circle.fill", tint: .green, title: OnboardingCopy.doneTitle, subtitle: OnboardingCopy.doneSubtitle)
                .padding(.top, 64)
                .padding(.horizontal, 24)
        }
        .navigationBarBackButtonHidden()
        .bottomBar(OnboardingCopy.finishSetup, action: finish)
    }
}
