import RemoteStarterKit
import SwiftUI

/// The status card: the state as a title, the line that matters now, then fuel, range and battery or engine temperature.
struct StatusCard: View {
    let card: HomePresentation.Card
    let now: Date
    let namespace: Namespace.ID
    @Environment(\.vehicleStore) private var store
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// One width for every icon, so the words line up. It just holds the battery symbol: any wider and the range wraps in landscape.
    @ScaledMetric(relativeTo: .subheadline) private var iconWidth = 18.0
    /// One height for the small icons above the idling button, about a line of text, so a taller symbol never makes the line taller.
    @ScaledMetric(relativeTo: .footnote) private var smallIconHeight = 16.0

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(card.title.title)
                    .font(.title.bold())
                    .homeTextSwap(card.title.title)
                    .accessibilityAddTraits(.isHeader)
                if let detail = card.detail {
                    detailLine(detail)
                }
                // At accessibility sizes the row that says it is below the fold, so the card says when the car was last heard.
                if dynamicTypeSize.isAccessibilitySize, let lastHeard = card.lastHeard {
                    Label(lastHeard.title, systemImage: "clock.arrow.circlepath")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .homeTextSwap(lastHeard.title)
                }
            }
            // The title and its line read together and form the heading for the rotor.
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            if card.isRunning, let session = store.fuel.activeIdleSession {
                VStack(alignment: .leading, spacing: 10) {
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 9) {
                            ForEach(Array(card.facts.enumerated()), id: \.offset) { _, fact in
                                HStack(spacing: 3) {
                                    Image(systemName: fact.isFlagged ? "exclamationmark.triangle.fill" : fact.symbolName)
                                        .contentTransition(.symbolEffect(.replace))
                                        .frame(height: smallIconHeight)
                                    Text(shortValue(fact)).rollingDigits(shortValue(fact))
                                }
                                .accessibilityElement(children: .ignore)
                                .accessibilityLabel(fact.isFlagged ? HomeCopy.warning(fact.message.title) : fact.message.title)
                            }
                        }
                        .font(.footnote)
                        .fixedSize()
                        facts
                    }
                    IdleRunButton(session: session, now: now)
                }
                .transition(.homeSwap(reduceMotion: reduceMotion))
            } else {
                facts
                    .transition(.homeSwap(reduceMotion: reduceMotion))
            }
        }
        // At accessibility sizes the lines wrap anyway, so there the widest symbols get the room they need.
        .labelReservedIconWidth(dynamicTypeSize.isAccessibilitySize ? iconWidth * 1.25 : iconWidth)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 18)
        .padding(.vertical, 16)
        .glassEffect(.regular, in: .rect(cornerRadius: 28))
        .glassEffectID("card", in: namespace)
        .accessibilityElement(children: .contain)
    }

    private var facts: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(Array(card.facts.enumerated()), id: \.offset) { _, fact in
                FactLabel(fact: fact)
            }
        }
    }

    private func shortValue(_ fact: HomePresentation.Fact) -> String {
        switch fact {
        case .fuel(let percent?, _): "\(percent)%"
        case .range(let km?, _): "\(km) km"
        case .temperature(.engine(let degrees, _)): "\(degrees)°"
        // Words are too long for the line, and the card would grow for the moment until the first reading.
        case .temperature(.warmingUp): "--°"
        default: fact.message.title
        }
    }

    private func detailLine(_ detail: HomePresentation.Detail) -> some View {
        let text = detail.text(now: now)
        let countsDown = if case .countdown = detail { true } else { false }
        return Group {
            if case .lock(let state) = detail {
                Label(text, systemImage: state.label.symbolName)
            } else {
                Text(text)
            }
        }
        .font(.subheadline)
        .foregroundStyle(.secondary)
        .monospacedDigit()
        .homeTextSwap(text, countsDown: countsDown)
        // A countdown reads at minute granularity, so VoiceOver doesn't re-announce every second.
        .accessibilityLabel(detail.spokenText(now: now))
    }
}

/// One fact. A flagged fact gets a warning symbol, orange and a heavier weight, so it never relies on colour alone.
private struct FactLabel: View {
    let fact: HomePresentation.Fact
    /// About a line of text. Without it the row of a taller symbol, such as thermometer.sun, sits lower than the others.
    @ScaledMetric(relativeTo: .subheadline) private var iconHeight = 18.0

    var body: some View {
        let text = fact.message.title
        // The words stay primary. Orange sits on the glyph only.
        Label {
            Text(text)
        } icon: {
            Image(systemName: fact.isFlagged ? "exclamationmark.triangle.fill" : fact.symbolName)
                .contentTransition(.symbolEffect(.replace))
                .foregroundStyle(fact.isFlagged ? AnyShapeStyle(.orange) : AnyShapeStyle(.primary))
                .frame(height: iconHeight)
        }
        .font(.subheadline)
        .fontWeight(fact.isFlagged ? .semibold : .regular)
        .foregroundStyle(.primary)
        .homeTextSwap(text)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(fact.isFlagged ? HomeCopy.warning(text) : text)
    }
}

#if DEBUG
#Preview("Parked") {
    @Previewable @Namespace var ns
    StatusCard(card: PreviewStore.make(.parkedLocked).home.card, now: .now, namespace: ns).padding()
}

#Preview("Fuel too low") {
    @Previewable @Namespace var ns
    StatusCard(card: PreviewStore.make(.fuelTooLow).home.card, now: .now, namespace: ns).padding()
}
#endif
