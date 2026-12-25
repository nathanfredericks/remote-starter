/// Where the slide track's knob is in a slide. Each function is one thing that can happen to the knob, and returns the
/// phase that follows. The view draws the phase and gives each change its motion and its haptic.
public enum SlidePhase: Equatable, Sendable {
    /// Not in a slide. The track's own state says where the knob is.
    case resting
    /// Under the finger. The mode is what the slide will send.
    case dragging(HomePresentation.Track.Mode, isPastThreshold: Bool)
    /// At the end after a commit, until the track reports what happened.
    case held

    /// How far along the track the finger must be when it lifts for the slide to commit.
    private static let threshold = 0.85

    public var isDragging: Bool {
        if case .dragging = self { true } else { false }
    }

    /// Still true after a commit, so the detent doesn't fire again with it.
    public var isPastThreshold: Bool {
        switch self {
        case .resting: false
        case .dragging(_, let isPastThreshold): isPastThreshold
        case .held: true
        }
    }

    /// The finger moved. `touched` is the mode the track had when the finger came down: the track can turn from Stop to
    /// Start under the finger, and a slide begun as one must never send the other.
    public func dragged(to progress: Double, touched: HomePresentation.Track.Mode?, on track: HomePresentation.Track) -> SlidePhase {
        guard self != .held, track.state == .ready, touched == track.mode else { return self }
        return .dragging(track.mode, isPastThreshold: progress >= Self.threshold)
    }

    /// The finger lifted, and `.held` means the slide commits. Without the knob in hand the track changed during the
    /// slide and let it go, so lifting the finger means nothing.
    public func lifted(at progress: Double, on track: HomePresentation.Track) -> SlidePhase {
        guard case .dragging(let mode, _) = self else { return self }
        return track == .init(mode: mode, state: .ready) && progress >= Self.threshold ? .held : .resting
    }

    /// The touch is over. After `lifted` there is nothing left to do, but the system can also cancel a touch without it.
    public func touchEnded() -> SlidePhase {
        isDragging ? .resting : self
    }

    public func trackChanged(to track: HomePresentation.Track) -> SlidePhase {
        switch self {
        case .resting: .resting
        case .dragging(let mode, _): track == .init(mode: mode, state: .ready) ? self : .resting
        // Busy means a command is on its way, so the knob waits for what comes of it. Anything else is the answer.
        case .held: track.state == .busy ? self : .resting
        }
    }

    /// The store reported how a command went. After a confirmed one the track itself moves on.
    public func answered(by feedback: FeedbackEvent.Kind) -> SlidePhase {
        guard self == .held else { return self }
        if case .confirmed = feedback { return self }
        return .resting
    }
}
