import RemoteStarterKit
import SwiftUI

/// The bottom button of a step: prominent glass, in a bottom safe-area bar that the page scrolls under.
private struct BottomBar<Secondary: View>: ViewModifier {
    let title: String
    let isEnabled: Bool
    let action: () -> Void
    @ViewBuilder let secondary: Secondary

    func body(content: Content) -> some View {
        content.safeAreaBar(edge: .bottom, spacing: 0) {
            VStack(spacing: 8) {
                Button(action: action) {
                    Text(title).frame(maxWidth: .infinity)
                }
                .buttonStyle(.glassProminent)
                .controlSize(.large)
                .disabled(!isEnabled)
                secondary
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity)
        }
        .scrollsUnderBar(at: .bottom)
    }
}

extension View {
    func bottomBar(_ title: String, isEnabled: Bool = true, action: @escaping () -> Void) -> some View {
        modifier(BottomBar(title: title, isEnabled: isEnabled, action: action) { EmptyView() })
    }

    func bottomBar<Secondary: View>(
        _ title: String, isEnabled: Bool = true, action: @escaping () -> Void, @ViewBuilder secondary: () -> Secondary
    ) -> some View {
        modifier(BottomBar(title: title, isEnabled: isEnabled, action: action, secondary: secondary))
    }
}

/// A large symbol, a title and a subtitle, centred, for the welcome, notifications and done pages.
struct Hero: View {
    let symbolName: String
    let tint: Color
    let title: String
    let subtitle: String
    @ScaledMetric(relativeTo: .largeTitle) private var symbolSize = 64.0

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: symbolName)
                .resizable()
                .scaledToFit()
                .frame(width: symbolSize, height: symbolSize)
                .foregroundStyle(tint)
                .accessibilityHidden(true)
            Text(title)
                .font(.largeTitle.bold())
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityAddTraits(.isHeader)
            Text(subtitle)
                .font(.title3)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity)
    }
}

/// A check in progress, its result or nothing. A failure that can end without an edit gets Try Again.
struct CheckRow: View {
    let state: ConnectionTestState
    let testing: String
    let success: String
    let tryAgain: () -> Void

    var body: some View {
        if state != .idle {
            status
                .frame(maxWidth: .infinity, alignment: .leading)
                .fadesInPlace(on: state)
        }
        // The relay can come back, or be told about the car, in the meantime.
        if state == .unreachable || state == .deviceNotFound { Button(HomeText.tryAgain.title, action: tryAgain) }
    }

    @ViewBuilder
    private var status: some View {
        switch state {
        case .idle:
            EmptyView()
        case .testing:
            HStack(spacing: 12) {
                ProgressView()
                Text(testing)
            }
            .accessibilityElement(children: .combine)
        case .ok:
            Label { Text(success) } icon: { Image(systemName: "checkmark.circle.fill").foregroundStyle(.green) }
                .labelStyle(StackedLabelStyle())
        case .invalidURL, .unreachable, .unauthorized, .deviceNotFound:
            if let message = state.message { ConnectionResultRow(state: state, message: message) }
        }
    }
}
