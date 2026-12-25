import RemoteStarterKit
import SwiftUI

/// The key fob: Lock and Unlock on top, Panic and Trunk below, always in these places.
struct FobGrid: View {
    let buttons: [HomePresentation.FobButton]
    let feedback: FeedbackEvent?
    let namespace: Namespace.ID
    let perform: (HomeAction) -> Void

    var body: some View {
        Grid(horizontalSpacing: 12, verticalSpacing: 12) {
            GridRow {
                button(.lock)
                button(.unlock)
            }
            GridRow {
                button(.horn)
                button(.trunk)
            }
        }
    }

    @ViewBuilder
    private func button(_ control: FobControl) -> some View {
        if let button = buttons.first(where: { $0.control == control }) {
            FobButtonView(button: button, feedback: feedback, namespace: namespace, perform: perform)
        }
    }
}

private struct FobButtonView: View {
    let button: HomePresentation.FobButton
    let feedback: FeedbackEvent?
    let namespace: Namespace.ID
    let perform: (HomeAction) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Grows with Dynamic Type, up to about 1.25 times so the 2 by 2 grid still fits the width.
    @ScaledMetric(relativeTo: .title2) private var scaledSize: CGFloat = 68
    /// Counts the confirmations of this button's own command. Each one bounces the symbol once.
    @State private var confirmations = 0

    private var size: CGFloat { min(scaledSize, 68 * 1.25) }

    private var symbolName: String { button.symbolName }

    private var isAvailable: Bool { button.availability == .available }

    /// Fades while it can't be pressed, unless it is the button that is running.
    private var isDimmed: Bool { !isAvailable && !button.isInFlight }

    private var glass: Glass {
        switch button.control {
        case .lock, .unlock: .regular.interactive()
        case .horn: .regular.tint(Color.red.opacity(isDimmed ? 0.35 : 1)).interactive()
        case .trunk: .regular.tint(Color.blue.opacity(isDimmed ? 0.35 : 1)).interactive()
        }
    }

    /// The ring takes the button's own colour: red Panic, blue trunk, and plain for the neutral lock and unlock.
    private var ringColor: Color {
        switch button.control {
        case .horn: .red
        case .trunk: .blue
        case .lock, .unlock: .primary
        }
    }

    private var symbolColor: Color {
        switch button.control {
        case .lock, .unlock: .primary
        case .horn, .trunk: .white
        }
    }

    var body: some View {
        Button {
            // A dimmed button stays tappable: it says why it can't be used, on the status card.
            if isAvailable {
                perform(.press(button.control))
            } else if !button.isInFlight {
                perform(.explainDisabled(button.control))
            }
        } label: {
            Image(systemName: symbolName)
                .font(.title2)
                // Stops growing where the circle does, so a wide symbol never sticks out of it.
                .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                .symbolEffect(.bounce, options: .nonRepeating, value: confirmations)
                // The dim is part of the colour. As an opacity on the symbol it showed only at Home's next tick, because the
                // glass draws the symbol, and an opacity on the glass itself snaps.
                .foregroundStyle(symbolColor.opacity(isDimmed ? 0.4 : 1))
                .animation(.home(reduceMotion: reduceMotion), value: isDimmed)
                .frame(width: size, height: size)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(glass, in: .circle)
        .animation(.home(reduceMotion: reduceMotion), value: isDimmed)
        .glassEffectID(button.control, in: namespace)
        .accessibilityShowsLargeContentViewer { Label(button.title, systemImage: symbolName) }
        .accessibilityLabel(button.title)
        .accessibilityValue(button.spokenValue)
        .accessibilityInputLabels(HomeCopy.inputLabels(for: button.command.kind))
        // After the words for VoiceOver, which would otherwise be given to the ring as well.
        .overlay {
            if button.isInFlight {
                ProgressRing(color: ringColor)
                    .transition(.opacity.animation(.home(reduceMotion: reduceMotion)))
            }
        }
        // The button moves as one piece, so a ring that appears while the fob is on its way travels with it,
        // and the dim's own animation never moves the symbol.
        .geometryGroup()
        .onChange(of: feedback?.id) {
            if feedback?.kind == .confirmed(button.command.kind), !reduceMotion { confirmations += 1 }
        }
    }
}

/// An indeterminate ring around a button. A static arc with Reduce Motion.
/// The angle is computed from the clock, so no repeating animation exists to leak into layout changes.
private struct ProgressRing: View {
    let color: Color
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.animation(paused: reduceMotion)) { timeline in
            let turn = reduceMotion ? 0 : timeline.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 1)
            Circle()
                .trim(from: 0, to: reduceMotion ? 0.75 : 0.3)
                .stroke(color, style: StrokeStyle(lineWidth: 3, lineCap: .round))
                .rotationEffect(.degrees(turn * 360))
                .padding(-5)
        }
        .accessibilityHidden(true)
    }
}

#if DEBUG
#Preview("Parked") {
    @Previewable @Namespace var ns
    let home = PreviewStore.make(.parkedLocked).home
    FobGrid(buttons: home.fob, feedback: nil, namespace: ns, perform: { _ in }).padding()
}

#Preview("Locking") {
    @Previewable @Namespace var ns
    let home = PreviewStore.make(.locking).home
    FobGrid(buttons: home.fob, feedback: nil, namespace: ns, perform: { _ in }).padding()
}

#Preview("Running") {
    @Previewable @Namespace var ns
    let home = PreviewStore.make(.running).home
    FobGrid(buttons: home.fob, feedback: nil, namespace: ns, perform: { _ in }).padding()
}
#endif
