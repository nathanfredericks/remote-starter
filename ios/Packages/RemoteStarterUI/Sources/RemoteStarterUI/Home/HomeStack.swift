import RemoteStarterKit
import SwiftUI

/// The stack above the slide track: the status card with the fob, and up to two rows.
/// One glass container, so shapes morph rather than pop.
struct HomeStack: View {
    let home: HomePresentation
    let now: Date
    let feedback: FeedbackEvent?
    let perform: (HomeAction) -> Void
    /// Tighter spacing when the screen is short, so more of the stack shows beside the map in landscape.
    var isCompact = false

    @Environment(\.vehicleStore) private var store
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    /// The width of the stack and of the fob, measured. The card gets what is left beside the fob.
    @State private var stackWidth: CGFloat = 0
    @State private var fobWidth: CGFloat = 0
    /// The height of the card without a reason on it, measured.
    @State private var restingCardHeight: CGFloat?

    private static let minimumCardWidth: CGFloat = 170
    private var spacing: CGFloat { isCompact ? 8 : 12 }

    @Namespace private var glassNamespace

    /// None with Reduce Motion: the card, the fob and the rows take their new places at once, and only what appears or
    /// leaves fades, with an animation of its own.
    private var moveAnimation: Animation? { reduceMotion ? nil : .home(reduceMotion: false) }

    /// In place, never sliding over its neighbours: a row fades and grows a little from its bottom edge.
    private var rowTransition: AnyTransition {
        reduceMotion
            ? .opacity.animation(.home(reduceMotion: true))
            : .scale(scale: 0.96, anchor: .bottom).combined(with: .opacity)
    }

    /// Card above the fob at large text sizes, or when the card would be squeezed beside it.
    private var isStacked: Bool {
        if dynamicTypeSize >= .xxxLarge { return true }
        guard stackWidth > 0, fobWidth > 0 else { return false }
        return stackWidth - spacing - fobWidth < Self.minimumCardWidth
    }

    /// One layout value, so the card and the fob keep their identity when the arrangement changes.
    private var cardLayout: AnyLayout {
        isStacked ? AnyLayout(VStackLayout(spacing: spacing)) : AnyLayout(HStackLayout(alignment: .fobCentre, spacing: spacing))
    }

    var body: some View {
        // Spacing well under the gap, so panels never fuse into one blob while they move.
        GlassEffectContainer(spacing: 0) {
            VStack(spacing: spacing) {
                cardLayout {
                    card
                    fob
                }
                ForEach(home.rows) { row in
                    HomeRowView(row: row, now: now, namespace: glassNamespace, perform: perform)
                        .transition(rowTransition)
                }
            }
        }
        // `now` is not part of `home`, so the clock ticking never animates layout.
        .animation(moveAnimation, value: home)
        // The idle reading has its own request and often arrives after `home` has changed. It swaps the facts on the card.
        .animation(moveAnimation, value: store.fuel.activeIdleSession != nil)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { stackWidth = $0 }
        // The gap to the track below. It scrolls with the rows, so they go on up to the track.
        .padding(.bottom, spacing)
    }

    /// The reason a control is dimmed can take more lines than the words it replaces, so the card grows for a moment.
    /// The fob keeps its place beside it, or the buttons would move under the finger that just tapped one.
    private var card: some View {
        let isExplaining = store.disabledHint != nil
        let restingHeight = isExplaining ? restingCardHeight : nil
        // In a short window the stack hangs from its top. Everywhere else it stands on the track.
        let growsDown = isCompact
        return StatusCard(card: home.card, now: now, namespace: glassNamespace)
            .onGeometryChange(for: CGFloat?.self) { isExplaining ? nil : $0.size.height } action: { height in
                if let height { restingCardHeight = height }
            }
            .alignmentGuide(.fobCentre) { size in
                guard let restingHeight else { return size[VerticalAlignment.center] }
                return growsDown ? restingHeight / 2 : size.height - restingHeight / 2
            }
    }

    private var fob: some View {
        FobGrid(buttons: home.fob, feedback: feedback, namespace: glassNamespace, perform: perform)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { fobWidth = $0 }
            .accessibilityElement(children: .contain)
            .accessibilityLabel(HomeCopy.keyFob)
    }
}

private extension VerticalAlignment {
    nonisolated enum FobCentre: AlignmentID {
        static func defaultValue(in context: ViewDimensions) -> CGFloat { context[VerticalAlignment.center] }
    }

    /// Lines the middle of the fob up with the middle of the card at rest.
    static let fobCentre = VerticalAlignment(FobCentre.self)
}
