import Testing
@testable import RemoteStarterKit

/// Every way the knob of the slide track is grabbed, let go and held.
struct SlidePhaseTests {
    typealias Track = HomePresentation.Track

    private static let start = Track(mode: .start, state: .ready)
    private static let stop = Track(mode: .stop, state: .ready)
    private static let busy = Track(mode: .start, state: .busy)
    private static let starting = Track(mode: .start, state: .inProgress)
    private static let unavailable = Track(mode: .start, state: .unavailable(HomeText.engineDidntStart, endsAt: nil))

    private static let short = SlidePhase.dragging(.start, isPastThreshold: false)
    private static let past = SlidePhase.dragging(.start, isPastThreshold: true)

    // MARK: Dragging

    @Test func theKnobFollowsTheFingerAndCrossesTheThresholdBothWays() {
        #expect(SlidePhase.resting.dragged(to: 0.1, touched: .start, on: Self.start) == Self.short)
        #expect(Self.short.dragged(to: 0.84, touched: .start, on: Self.start) == Self.short)
        #expect(Self.short.dragged(to: 0.85, touched: .start, on: Self.start) == Self.past)
        #expect(Self.past.dragged(to: 0.84, touched: .start, on: Self.start) == Self.short)
    }

    @Test func aFingerThatCameDownOnStopNeverGrabsStart() {
        #expect(SlidePhase.resting.dragged(to: 0.5, touched: .stop, on: Self.start) == .resting)
    }

    @Test(arguments: [busy, starting, unavailable])
    func aTrackThatIsNotReadyCannotBeGrabbed(_ track: Track) {
        #expect(SlidePhase.resting.dragged(to: 0.5, touched: .start, on: track) == .resting)
    }

    @Test func aHeldKnobCannotBeGrabbed() {
        #expect(SlidePhase.held.dragged(to: 0.1, touched: .start, on: Self.start) == .held)
    }

    // MARK: Letting go

    @Test func liftingPastTheThresholdCommits() {
        #expect(Self.past.lifted(at: 0.85, on: Self.start) == .held)
        #expect(SlidePhase.dragging(.stop, isPastThreshold: true).lifted(at: 1, on: Self.stop) == .held)
    }

    @Test func liftingShortOfTheThresholdSendsNothing() {
        #expect(Self.past.lifted(at: 0.84, on: Self.start) == .resting)
    }

    @Test(arguments: [stop, busy, starting, unavailable])
    func liftingOnATrackThatChangedSendsNothing(_ track: Track) {
        #expect(Self.past.lifted(at: 1, on: track) == .resting)
    }

    @Test func liftingWithoutTheKnobInHandMeansNothing() {
        #expect(SlidePhase.resting.lifted(at: 1, on: Self.start) == .resting)
    }

    @Test func aCancelledTouchLetsGoAndACommittedOneStaysHeld() {
        #expect(Self.past.touchEnded() == .resting)
        #expect(SlidePhase.held.touchEnded() == .held)
        #expect(SlidePhase.resting.touchEnded() == .resting)
    }

    @Test(arguments: [stop, busy, starting, unavailable])
    func aTrackThatChangesUnderTheFingerLetsGo(_ track: Track) {
        #expect(Self.past.trackChanged(to: track) == .resting)
    }

    // MARK: Held after a commit

    @Test func aHeldKnobWaitsWhileTheTrackIsBusy() {
        #expect(SlidePhase.held.trackChanged(to: Self.busy) == .held)
    }

    @Test(arguments: [start, stop, starting, unavailable])
    func aHeldKnobIsReleasedByAnyOtherTrack(_ track: Track) {
        #expect(SlidePhase.held.trackChanged(to: track) == .resting)
    }

    @Test func aHeldKnobIsReleasedWhenTheCommandFails() {
        #expect(SlidePhase.held.answered(by: .refused) == .resting)
        #expect(SlidePhase.held.answered(by: .fault) == .resting)
        #expect(SlidePhase.held.answered(by: .confirmed(.start)) == .held)
    }

    @Test func anAnswerToAnotherCommandLeavesTheSlideAlone() {
        #expect(Self.short.answered(by: .refused) == Self.short)
        #expect(SlidePhase.resting.answered(by: .refused) == .resting)
    }

    // MARK: The detent

    @Test func theDetentDoesNotChangeWithTheCommit() {
        #expect(!Self.short.isPastThreshold)
        #expect(Self.past.isPastThreshold)
        #expect(SlidePhase.held.isPastThreshold)
    }
}
