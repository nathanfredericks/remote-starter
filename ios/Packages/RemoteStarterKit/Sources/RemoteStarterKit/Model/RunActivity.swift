import Foundation

public enum RunEndReason: String, Sendable, Hashable, Codable, CaseIterable {
    /// The run time was up.
    case expired
    case stopped
    case failedToStart
    case stalled
    case drivingWithKey
}

public enum RunPhase: Sendable, Hashable, Codable {
    case starting
    case running
    case ended(RunEndReason)
}

/// How the Stop button's last tap went. Lets the Lock Screen say "Stopping" and, if the car never got the command, "Couldn't stop".
public enum RunStopStatus: String, Sendable, Hashable, Codable {
    case none
    case stopping
    case failed
    /// The car never answered, so the command may have worked.
    case unconfirmed
}

/// How the +5 min button's last tap went.
public enum RunExtendStatus: String, Sendable, Hashable, Codable {
    case none
    case adding
    case failed
    case unconfirmed
}

/// Platform-neutral Live Activity content. `RunActivityAttributes.ContentState` is this type.
/// Uses default `Codable` synthesis so it survives the ActivityKit encoder, and stays far under 4 KB.
public struct RunActivityState: Sendable, Hashable, Codable {
    public var phase: RunPhase
    /// When the run ends. nil while starting and once ended.
    public var endsAt: Date?
    /// Set by the Stop button while it works, and when it fails.
    public var stopStatus: RunStopStatus
    /// The whole run in seconds, from the start to `endsAt`, so the progress ring fills over the run's real length.
    public var totalDuration: TimeInterval
    /// Engine coolant in degrees Celsius. nil until the car reports it.
    public var coolantC: Int?
    /// The first coolant reading of this run, where the warm-up bar begins.
    public var startCoolantC: Int?
    /// Set by the +5 min button while it works, and when it fails.
    public var extendStatus: RunExtendStatus

    public init(
        phase: RunPhase, endsAt: Date? = nil, totalDuration: TimeInterval = RunActivityState.maxRunDuration,
        stopStatus: RunStopStatus = .none, coolantC: Int? = nil, startCoolantC: Int? = nil, extendStatus: RunExtendStatus = .none
    ) {
        self.phase = phase
        self.endsAt = endsAt
        self.totalDuration = totalDuration
        self.stopStatus = stopStatus
        self.coolantC = coolantC
        self.startCoolantC = startCoolantC
        self.extendStatus = extendStatus
    }

    /// This state with the other one's button still at work. News from the car can arrive while a tap is on its way, and
    /// the button's own result, which always follows, clears it.
    public func keepingButtons(of shown: RunActivityState) -> RunActivityState {
        guard isActive else { return self }
        var state = self
        if shown.stopStatus == .stopping { state.stopStatus = .stopping }
        if shown.extendStatus == .adding { state.extendStatus = .adding }
        return state
    }

    /// How long this run is in minutes when it now ends at `end`. nil when that is over the limit, because then the end
    /// belongs to a later run.
    func minutes(endingAt end: Date) -> Double? {
        guard let runStart else { return nil }
        let minutes = (end.timeIntervalSince(runStart) / 60).rounded()
        return (1...Double(RunSettings.maxMinutes)).contains(minutes) ? minutes : nil
    }

    /// When the run began, from its end and its length. nil unless running.
    public var runStart: Date? { endsAt.map { $0.addingTimeInterval(-totalDuration) } }
}

extension RunActivityState {
    /// The longest a remote run can last in all, and the length assumed when a run's length isn't known.
    public static let maxRunDuration = TimeInterval(RunSettings.maxMinutes * 60)
    /// How long past the end of the run the activity is trusted, so a late final update doesn't flash the stale look.
    public static let runningStaleGrace: TimeInterval = 60
    /// How long a finished activity stays on the Lock Screen.
    public static let endedDismissalInterval: TimeInterval = 15 * 60
    /// How long a starting activity is trusted. The crank takes a few seconds. iOS can take longer: in the simulator it
    /// never marks content as out of date sooner than two minutes after an update.
    public static let startingStaleInterval: TimeInterval = 30

    /// When the system should treat this content as out of date: the next update the app expects.
    /// Starting waits for the next crank result, running waits a little past the end of the run, and an ended activity never goes stale.
    /// A tap on Stop after the run's end is news too, so how it goes shows for as long.
    public func staleDate(now: Date = .now) -> Date? {
        switch phase {
        case .starting: now.addingTimeInterval(Self.startingStaleInterval)
        case .running: endsAt.map { (stopStatus == .none ? $0 : max($0, now)).addingTimeInterval(Self.runningStaleGrace) }
        case .ended: nil
        }
    }

    /// The engine is at or above the temperature the "Ready to go" alert uses.
    public var isEngineWarm: Bool { (coolantC ?? .min) >= HomePresentation.warmCoolantC }

    /// How far the engine has warmed, from the run's first reading to warm, 0 through 1. nil without a reading.
    public var warmUpFraction: Double? {
        guard let coolantC else { return nil }
        guard !isEngineWarm else { return 1 }
        let start = min(startCoolantC ?? coolantC, coolantC)
        return Double(coolantC - start) / Double(HomePresentation.warmCoolantC - start)
    }

    /// The whole minutes the extend button adds.
    public var extendMinutes: Int { RunSettings.extendMinutes(totalMinutes: totalDuration / 60) }

    /// True while the extend button can still add time: running, with room under the limit, and no Stop on its way.
    public var canExtend: Bool { phase == .running && stopStatus == .none && extendMinutes > 0 }

    /// True while the activity can still be stopped.
    public var isActive: Bool {
        switch phase {
        case .starting, .running: true
        case .ended: false
        }
    }
}
