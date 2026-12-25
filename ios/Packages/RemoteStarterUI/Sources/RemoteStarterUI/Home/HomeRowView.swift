import RemoteStarterKit
import SwiftUI

/// The one row component: a tinted icon, a title, a subtitle and at most one control.
struct HomeRowView: View {
    let row: HomeRow
    let now: Date
    let namespace: Namespace.ID
    let perform: (HomeAction) -> Void

    private var tint: Color {
        switch row.tint {
        case .neutral: .secondary
        case .alert: .red
        case .heat, .warning: .orange
        case .success: .green
        }
    }

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// At accessibility sizes the control drops under the text, so the text keeps its width.
    private var layout: AnyLayout {
        dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 12))
            : AnyLayout(HStackLayout(spacing: 12))
    }

    var body: some View {
        layout {
            HStack(spacing: 12) {
                Image(systemName: row.icon)
                    .font(.headline)
                    // Stops growing before it is wider than its circle, which doesn't grow.
                    .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                    .foregroundStyle(tint)
                    .contentTransition(.symbolEffect(.replace))
                    // With Reduce Motion the rows have no animation, so another symbol is another view, which brings its own fade.
                    .id(reduceMotion ? row.icon : nil)
                    .transition(.inPlace)
                    .frame(width: 40, height: 40)
                    .background(tint.opacity(0.14), in: .circle)
                    .accessibilityHidden(true)
                texts
            }
            .accessibilityElement(children: .combine)
            accessory
                .transition(.homeSwap(reduceMotion: reduceMotion))
        }
        // As tall as a row with a button, so nothing moves when the button turns into a spinner or goes away.
        .frame(minHeight: 44)
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .glassEffect(.regular, in: .rect(cornerRadius: 28))
        .glassEffectID(row.id, in: namespace)
        .glassEffectTransition(.materialize)
    }

    private var texts: some View {
        VStack(alignment: .leading, spacing: 0) {
            titleText
            if let detail = row.title.detail {
                Text(detail)
                    .font(.headline)
                    .homeTextSwap(detail)
            }
            if let subtitle = row.subtitle {
                let text = subtitle.text(now: now)
                Text(text)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                    .homeTextSwap(text)
                    // A button that comes or goes can break the line in another place. The words then change over as a whole
                    // instead of sliding across each other.
                    .id(row.accessory == .none)
                    // A countdown reads at minute granularity, so VoiceOver doesn't re-announce every second.
                    .accessibilityLabel(subtitle.spokenText(now: now))
            }
        }
        // The clock changes these words too, from "1 minute ago" to "2 minutes ago", and brings no animation of its own.
        .animation(reduceMotion ? nil : .home(reduceMotion: false), value: row.subtitle?.text(now: now))
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private var titleText: some View {
        if row.titleCountdown != nil {
            let text = row.titleText(now: now)
            Text(text)
                .font(.headline)
                .monospacedDigit()
                .homeTextSwap(text, countsDown: true)
                .accessibilityLabel(row.titleCountdown?.spokenText(now: now) ?? text)
        } else {
            Text(row.title.title)
                .font(.headline)
                .homeTextSwap(row.title.title)
        }
    }

    @ViewBuilder
    private var accessory: some View {
        switch row.accessory {
        case .none:
            EmptyView()
        case .progress:
            // The row says in words how the command is going.
            ProgressView()
                .accessibilityHidden(true)
        case .refreshing(let title):
            Button {} label: { buttonLabel(title.title) }
                .rowButtonStyle()
                .hidden()
                .overlay { ProgressView().accessibilityLabel(HomeText.checkingTheConnection.title) }
        case .directions(let walkingMinutes):
            let visible = walkingMinutes.map { Formatting.duration(minutes: $0) } ?? LocationCopy.directions
            Button {
                perform(.openDirections)
            } label: {
                Label(visible, systemImage: "figure.walk")
                    .font(.subheadline.weight(.semibold))
                    .homeTextSwap(visible)
                    .frame(minHeight: 30)
            }
            .rowButtonStyle()
            .tint(.blue)
            .accessibilityLabel(LocationCopy.directions)
            .accessibilityValue(walkingMinutes.map { Formatting.duration(minutes: $0, width: .wide) } ?? "")
            .accessibilityInputLabels([LocationCopy.directions, visible])
        case .button(let message, let action):
            Button {
                perform(action)
            } label: {
                buttonLabel(message.title)
                    // Dims at once. A fade would roll the unchanged words too, and show them twice.
                    .animation(nil, value: row.isEnabled)
            }
            .rowButtonStyle()
            .tint(.blue)
            .disabled(!row.isEnabled)
            .accessibilityLabel(spokenLabel(message, action: action))
            // Why it can't be pressed, as the value so it is read with the label.
            .accessibilityValue(row.disabledReason?.title ?? "")
            .accessibilityInputLabels([message.title, spokenLabel(message, action: action)])
        }
    }
}

extension HomeRowView {
    fileprivate func buttonLabel(_ title: String) -> some View {
        Text(title)
            .font(.subheadline.weight(.semibold))
            .homeTextSwap(title)
            .frame(minHeight: 30)
    }

    /// The visible "+5 min" reads as "Extend the run by 5 minutes", as on the Lock Screen.
    fileprivate func spokenLabel(_ message: Message, action: HomeAction) -> String {
        if case .extendRun(let minutes) = action { LiveActivityCopy.addTimeSpoken(minutes) } else { message.title }
    }
}

private extension View {
    /// A bordered capsule inside the glass row, never glass on glass. The label height brings the capsule to at least 44 pt.
    func rowButtonStyle() -> some View {
        buttonStyle(.bordered)
            .buttonBorderShape(.capsule)
            .controlSize(.regular)
    }
}

#if DEBUG
#Preview("Place") {
    @Previewable @Namespace var ns
    let home = PreviewStore.make(.parkedLocked).home
    VStack {
        ForEach(home.rows) { HomeRowView(row: $0, now: .now, namespace: ns, perform: { _ in }) }
    }
    .padding()
}

#Preview("Running") {
    @Previewable @Namespace var ns
    let home = PreviewStore.make(.running).home
    VStack {
        ForEach(home.rows) { HomeRowView(row: $0, now: .now, namespace: ns, perform: { _ in }) }
    }
    .padding()
}
#endif
