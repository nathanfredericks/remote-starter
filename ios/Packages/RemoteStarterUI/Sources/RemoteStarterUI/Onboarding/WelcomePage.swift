import RemoteStarterKit
import SwiftUI

/// A feature line whose icons share one width, so every title starts at the same x.
private struct FeatureRow: View {
    let title: String
    let symbolName: String
    @ScaledMetric(relativeTo: .headline) private var iconWidth = 32.0

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: symbolName)
                .foregroundStyle(.secondary)
                .frame(width: iconWidth)
                .accessibilityHidden(true)
            Text(title)
        }
        .font(.headline)
        .accessibilityElement(children: .combine)
    }
}

struct WelcomePage: View {
    let next: () -> Void
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    /// Keeps the list under the title on a wide screen. It grows with the text, so large text still uses the width there is.
    @ScaledMetric(relativeTo: .headline) private var listWidth = 420.0

    /// A landscape iPhone. The page is packed closer there, so the footnote isn't hidden under the button.
    private var isCompactHeight: Bool { verticalSizeClass == .compact }
    private var spacing: CGFloat { isCompactHeight ? 16 : 32 }

    var body: some View {
        ScrollView {
            VStack(spacing: spacing) {
                Hero(symbolName: "car.side.fill", tint: .accentColor, title: OnboardingCopy.appName, subtitle: OnboardingCopy.welcomeSubtitle)
                VStack(alignment: .leading, spacing: spacing) {
                    VStack(alignment: .leading, spacing: 16) {
                        ForEach([OnboardingCopy.featureStart, OnboardingCopy.featureLock, OnboardingCopy.featureFind], id: \.title) { feature in
                            FeatureRow(title: feature.title, symbolName: feature.symbolName)
                        }
                    }
                    Text(OnboardingCopy.welcomeFootnote)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: listWidth, alignment: .leading)
            }
            .padding(.top, isCompactHeight ? 0 : 32)
            .padding(.horizontal, 24)
        }
        .bottomBar(OnboardingCopy.getStarted, action: next)
    }
}
