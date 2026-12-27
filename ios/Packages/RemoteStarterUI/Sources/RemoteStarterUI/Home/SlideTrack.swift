import RemoteStarterKit
import SwiftUI

/// Slide to start or stop the engine, like slide to power off: a Liquid Glass capsule track (the same glass as the status card
/// and rows) with a solid, raised thumb on top. The thumb is a plain fill, never glass on glass.
/// The track is deliberately outside the `GlassEffectContainer` that holds the card and rows (an exception):
/// glass inside a container draws over its siblings, which would blur the solid thumb.
struct SlideTrack: View {
    let track: HomePresentation.Track
    let now: Date
    var feedback: FeedbackEvent? = nil
    let perform: (HomeAction) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    /// The knob and the track grow with Dynamic Type, up to a limit.
    @ScaledMetric(relativeTo: .title2) private var scaledKnob: CGFloat = 56
    @ScaledMetric(relativeTo: .title2) private var scaledTrack: CGFloat = 68
    @State private var width: CGFloat = 0
    @State private var phase = SlidePhase.resting
    /// How far the finger has dragged the knob.
    @State private var drag: CGFloat = 0
    /// The mode the track had when the finger touched the knob. Resets itself however the touch ends, also when the system
    /// cancels it and `onEnded` never comes.
    @GestureState private var touchMode: HomePresentation.Track.Mode?
    /// Counts drag starts, for the soft impact when the knob is grabbed.
    @State private var grabs = 0
    /// Counts commits, for the click when the knob is let go at the end.
    @State private var commits = 0

    private let inset: CGFloat = 6
    private var knobSize: CGFloat { min(scaledKnob, 56 * 1.6) }
    /// Never shorter than the knob with its inset, so the knob always fits.
    private var trackHeight: CGFloat { max(min(scaledTrack, 68 * 1.6), knobSize + inset * 2) }

    private var travel: CGFloat { max(width - knobSize - inset * 2, 1) }
    private var isLargeText: Bool { dynamicTypeSize.isAccessibilitySize }
    private var isReady: Bool { track.state == .ready }
    private var isBusy: Bool { track.state == .busy }
    private var isInProgress: Bool { track.state == .inProgress }
    private var isStart: Bool { track.mode == .start }
    private var isUnavailable: Bool { if case .unavailable = track.state { true } else { false } }

    /// The track's own command is running: no text on the track, the knob alone shows progress.
    private var isEngaged: Bool { isInProgress || (isBusy && phase == .held) }

    /// The slide committed and the store has not said anything yet.
    private var isUnanswered: Bool { phase == .held && isReady }

    private var labelOpacity: CGFloat {
        if isReady { return 1 - min(progress * 1.6, 1) }
        if isEngaged { return 0 }
        return isBusy ? 0.4 : 1
    }

    /// Held there after a commit, or while the track's own command runs.
    private var isAtEnd: Bool { phase == .held || (phase == .resting && isInProgress) }

    private var knobOffset: CGFloat {
        if phase.isDragging { return drag }
        return isAtEnd ? travel : 0
    }

    private var progress: CGFloat { min(max(knobOffset / travel, 0), 1) }

    private var kind: VehicleCommand.Kind { isStart ? .start : .stop }

    private var dimAnimation: Animation { .home(reduceMotion: reduceMotion) }
    private var moveAnimation: Animation { reduceMotion ? .home(reduceMotion: true) : .smooth }
    private var returnAnimation: Animation { reduceMotion ? .home(reduceMotion: true) : .spring(duration: 0.45, bounce: 0.2) }

    var body: some View {
        gestures
            // The car's own changes, such as a run that ends by itself, move and recolour the knob too.
            .animation(dimAnimation, value: track)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(kind.title)
            .accessibilityValue(track.spokenValue(now: now))
            .accessibilityHint(isReady ? HomeCopy.activationHint(for: kind) : "")
            // A busy or unavailable track is not marked as disabled. A double tap announces why, through the status card's hint.
            .accessibilityAddTraits(isInProgress ? [] : .isButton)
            .accessibilityRespondsToUserInteraction(!isInProgress)
            .accessibilityInputLabels(HomeCopy.inputLabels(for: kind))
            .accessibilityAction {
                if isReady { enter(.held) } else if !isInProgress { perform(.explainDisabled(nil)) }
            }
    }

    /// The track with its haptics and the changes that move or release the knob.
    private var gestures: some View {
        visual
            // A dimmed track stays hit-testable: a tap says why it can't be used.
            // Simultaneous, because the knob's own gesture takes every touch from the start.
            .simultaneousGesture(TapGesture().onEnded { if !isReady && !isInProgress && phase != .held { perform(.explainDisabled(nil)) } })
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            // The gesture arc: soft on grab, a detent at the threshold while dragging, one medium click on a committing release.
            // Result haptics (success, error) belong to HomeHaptics alone.
            .sensoryFeedback(.impact(flexibility: .soft), trigger: grabs)
            .sensoryFeedback(.selection, trigger: phase.isPastThreshold) { _, _ in phase.isDragging }
            .sensoryFeedback(.impact(weight: .medium), trigger: commits)
            .onChange(of: touchMode) { _, mode in if mode == nil { enter(phase.touchEnded()) } }
            .onChange(of: track) { _, track in enter(phase.trackChanged(to: track)) }
            .onChange(of: feedback?.id) { if let feedback { enter(phase.answered(by: feedback.kind)) } }
            // The safety net: lets go of the knob if the store never answers.
            .task(id: isUnanswered) {
                guard isUnanswered else { return }
                try? await Task.sleep(for: .seconds(5))
                guard !Task.isCancelled else { return }
                enter(.resting)
            }
    }

    /// Takes the knob to its next phase, with the motion and the haptic of that change. A commit also sends the command.
    private func enter(_ next: SlidePhase) {
        guard next != phase else { return }
        switch (phase, next) {
        case (.dragging, .dragging):
            phase = next
        case (_, .dragging):
            grabs += 1
            withAnimation(moveAnimation) { phase = next }
        case (_, .held):
            withAnimation(moveAnimation) { phase = next }
            commits += 1
            perform(isStart ? .startEngine : .stopEngine)
        case (.held, .resting) where isInProgress:
            // The track's state holds the knob at the end from here, so hand over without any motion.
            withTransaction(\.disablesAnimations, true) {
                phase = next
                drag = 0
            }
        case (_, .resting):
            withAnimation(returnAnimation) {
                phase = next
                drag = 0
            }
        }
    }

    private var visual: some View {
        // The label is glass content, so it turns vibrant. The knob is an overlay outside the glass, so it stays a solid fill.
        // Busy dims the knob and the label only. The glass track stays as it is.
        label
            // At accessibility sizes the knob's room is on the leading side only and the text lines up beside it,
            // so the words get the whole width and the track grows taller instead of truncating.
            .padding(.leading, knobSize + inset * 2)
            .padding(.trailing, isLargeText ? inset * 3 : knobSize + inset * 2)
            .frame(maxWidth: .infinity, alignment: isLargeText ? .leading : .center)
            .opacity(labelOpacity)
            .animation(dimAnimation, value: labelOpacity)
            .frame(minHeight: trackHeight)
            .glassEffect(.regular, in: .capsule)
            .overlay(alignment: .leading) {
                ZStack {
                    knob
                        .opacity(isBusy && !isEngaged ? 0.4 : 1)
                        .animation(dimAnimation, value: isBusy && !isEngaged)
                        .offset(x: inset + knobOffset)
                        // With Reduce Motion the knob fades out at one end and in at the other instead of crossing the track.
                        .id(reduceMotion && isAtEnd)
                        .transition(.opacity)
                }
                // On the stack, which stays while its knob is replaced, so replacing it never cuts off a touch.
                .gesture(dragGesture)
            }
    }

    // MARK: Label

    @ViewBuilder
    private var label: some View {
        // The normal label, also when Start is unavailable: the block row under the card says why, so the track only greys out.
        // At accessibility sizes the label wraps to two lines instead of shrinking.
        // It is hidden while a command runs, so it never says "Starting" or "Stopping".
        // A change of words is a plain fade in place. A new identity here would replace the glass and the knob as well.
        words
            .foregroundStyle(isUnavailable ? AnyShapeStyle(.tertiary) : AnyShapeStyle(.secondary))
            .overlay {
                if isReady && !reduceMotion { words.foregroundStyle(.primary).mask { shimmer } }
            }
            .animation(dimAnimation, value: isUnavailable)
    }

    private var words: some View {
        Text(track.label.title)
            .font(.title3)
            .lineLimit(isLargeText ? nil : 1)
            .fixedSize(horizontal: false, vertical: isLargeText)
            .minimumScaleFactor(isLargeText ? 1 : 0.7)
            .multilineTextAlignment(isLargeText ? .leading : .center)
            .contentTransition(.opacity)
    }

    /// The band of light that sweeps along the words the way the knob slides, like slide to power off.
    private var shimmer: some View {
        let band = 0.5
        return Color.clear.keyframeAnimator(initialValue: 0.0, repeating: true) { _, end in
            LinearGradient(
                colors: [.clear, .black, .clear],
                startPoint: UnitPoint(x: end - band, y: 0.5), endPoint: UnitPoint(x: end, y: 0.5)
            )
        } keyframes: { _ in
            LinearKeyframe(1 + band, duration: 2)
            LinearKeyframe(1 + band, duration: 0.8)
        }
    }

    // MARK: Knob

    private var knob: some View {
        ZStack {
            if isInProgress {
                ProgressView()
                    .tint(knobForeground)
                    .transition(.opacity)
            } else {
                Image(systemName: isStart ? "power" : "stop.fill")
                    .font(.title3.weight(.semibold))
                    .foregroundStyle(knobForeground)
                    .id(track.mode)
                    .transition(.opacity)
            }
        }
        .frame(width: knobSize, height: knobSize)
        .background { thumb }
        .scaleEffect(phase.isDragging && !reduceMotion ? 1.06 : 1)
        .contentShape(.circle)
        .accessibilityShowsLargeContentViewer {
            Label(kind.title, systemImage: isStart ? "power" : "stop.fill")
        }
    }

    /// A solid raised thumb on the glass: blue to start, red to stop, grey when unavailable. A plain fill, no glass.
    private var thumb: some View {
        Circle()
            .fill(knobFill)
            .shadow(color: .black.opacity(0.2), radius: 2, y: 1)
    }

    private var knobFill: Color {
        if case .unavailable = track.state { return Color(.systemGray3) }
        return isStart ? Color.blue : Color.red
    }

    /// A white glyph on every thumb.
    private var knobForeground: AnyShapeStyle { AnyShapeStyle(Color.white) }

    // MARK: Gesture

    private var dragGesture: some Gesture {
        // Global, because the knob moves under the finger and a local translation would shrink as it goes.
        // It begins with the touch, to know which knob the finger went down on. The knob itself follows after 4 points.
        DragGesture(minimumDistance: 0, coordinateSpace: .global)
            .updating($touchMode) { _, mode, _ in mode = mode ?? track.mode }
            .onChanged { value in
                guard phase.isDragging || hypot(value.translation.width, value.translation.height) >= 4 else { return }
                let distance = distance(of: value)
                enter(phase.dragged(to: distance / travel, touched: touchMode, on: track))
                if phase.isDragging { drag = distance }
            }
            .onEnded { value in enter(phase.lifted(at: distance(of: value) / travel, on: track)) }
    }

    /// How far along the track the finger has gone.
    private func distance(of value: DragGesture.Value) -> CGFloat {
        min(max(value.translation.width, 0), travel)
    }
}

#if DEBUG
#Preview("Start") {
    SlideTrack(track: PreviewStore.make(.parkedLocked).home.track, now: .now, perform: { _ in }).padding()
}

#Preview("Stop") {
    SlideTrack(track: PreviewStore.make(.running).home.track, now: .now, perform: { _ in }).padding()
}

#Preview("Starting") {
    SlideTrack(track: PreviewStore.make(.starting).home.track, now: .now, perform: { _ in }).padding()
}

#Preview("Busy") {
    SlideTrack(track: PreviewStore.make(.locking).home.track, now: .now, perform: { _ in }).padding()
}

#Preview("Paused") {
    SlideTrack(track: PreviewStore.make(.cooldown).home.track, now: .now, perform: { _ in }).padding()
}
#endif
