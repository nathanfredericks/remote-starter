import ActivityKit
import RemoteStarterKit
import SwiftUI
import WidgetKit

/// The remote run on the Lock Screen and in the Dynamic Island. System styling only.
struct RunLiveActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: RunActivityAttributes.self) { context in
            RunContentView(state: context.state, isStale: context.isStale)
        } dynamicIsland: { context in
            let state = context.state
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    // Inset so the text clears the island's rounded corner.
                    RunTitleBlock(state: state, isStale: context.isStale, showsTimer: false)
                        .padding(.leading, 10)
                        .padding(.top, 8)
                }
                DynamicIslandExpandedRegion(.bottom) {
                    if state.isActive {
                        VStack(spacing: 6) {
                            HStack(alignment: .center, spacing: 8) {
                                Group {
                                    if context.isStale {
                                        Text(LiveActivityCopy.staleDetail)
                                            .font(.subheadline)
                                    } else {
                                        RunTimerBlock(state: state)
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                RunButtons(state: state, isStale: context.isStale, size: 50)
                            }
                            RunSecondRow(state: state, isStale: context.isStale)
                        }
                        .padding(.horizontal, 10)
                        // Larger text goes past the island's 160 pt height limit.
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                    } else if let detail = state.message.detail {
                        Text(detail)
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                }
            } compactLeading: {
                RunCompactLeading(state: state, isStale: context.isStale)
            } compactTrailing: {
                RunCompactTrailing(state: state, isStale: context.isStale)
            } minimal: {
                RunMinimal(state: state, isStale: context.isStale)
            }
        }
        .supplementalActivityFamilies([.small])
    }
}

/// The Lock Screen layout, or the small one for the Apple Watch Smart Stack and CarPlay.
struct RunContentView: View {
    let state: RunActivityState
    let isStale: Bool
    @Environment(\.activityFamily) private var activityFamily

    var body: some View {
        if activityFamily == .small {
            RunSmallView(state: state, isStale: isStale)
        } else {
            RunLockScreenView(state: state, isStale: isStale)
        }
    }
}

// MARK: - Lock Screen

struct RunLockScreenView: View {
    let state: RunActivityState
    var isStale = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            // The buttons stay trailing at every text size, as in the workout activity.
            HStack(alignment: .center, spacing: 12) {
                RunTitleBlock(state: state, isStale: isStale, showsTimer: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if state.isActive {
                    RunButtons(state: state, isStale: isStale, size: 52)
                }
            }
            if state.phase == .running {
                RunSecondRow(state: state, isStale: isStale)
            }
        }
        .padding(14)
        // Larger text goes past the system's 160 pt height limit and is cut off.
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
    }
}

// MARK: - Small

/// The countdown with the engine temperature under it, and Stop. CarPlay shows the button but turns it off.
/// The smallest Apple Watch gives this about 152 by 70 pt, so the spacing is tight.
struct RunSmallView: View {
    let state: RunActivityState
    var isStale = false

    var body: some View {
        let message = state.message
        HStack(alignment: .center, spacing: 4) {
            VStack(alignment: .leading, spacing: 0) {
                if isStale && state.isActive {
                    Text(LiveActivityCopy.stale)
                        .font(.headline)
                        .lineLimit(2)
                } else if state.phase == .running {
                    RunTimerText(state: state)
                        .font(.title.weight(.semibold))
                    // A command in flight or a failed one matters more than the temperature.
                    if state.showsEngine(isStale: isStale) && state.stopStatus == .none && state.extendStatus == .none {
                        RunEngineRow(state: state, isCompact: true)
                    } else {
                        Text(message.title)
                            .font(.caption)
                            .contentTransition(.opacity)
                    }
                } else {
                    Text(message.title)
                        .font(.headline)
                        .contentTransition(.opacity)
                    if let detail = message.detail {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
            }
            .lineLimit(1)
            .minimumScaleFactor(0.7)
            .frame(maxWidth: .infinity, alignment: .leading)
            if state.isActive {
                RunStopButton(size: 44)
                    .transition(.opacity.combined(with: .scale))
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .dynamicTypeSize(...DynamicTypeSize.large)
    }
}

// MARK: - Pieces

/// The state label with its detail. Running puts the countdown first: "Running" is a small label above the
/// large time, and "left" is a caption beside it.
struct RunTitleBlock: View {
    let state: RunActivityState
    /// Out of date: the countdown is over, or the start was never confirmed.
    var isStale = false
    /// True on the Lock Screen, where the countdown sits under the title. The expanded island has it in the bottom region.
    let showsTimer: Bool

    var body: some View {
        let message = state.message
        if isStale && state.isActive {
            VStack(alignment: .leading, spacing: 2) {
                Text(LiveActivityCopy.stale)
                    .font(.headline)
                if showsTimer {
                    Text(LiveActivityCopy.staleDetail)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
            }
            .accessibilityElement(children: .combine)
        } else if state.phase == .running && showsTimer {
            VStack(alignment: .leading, spacing: 0) {
                Text(message.title)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .contentTransition(.opacity)
                    .fitsOneLine()
                // Without room for "left" beside both buttons, the time stands alone.
                ViewThatFits(in: .horizontal) {
                    if let detail = message.detail {
                        RunTimerText(state: state, detail: Text(detail).font(.footnote))
                    }
                    RunTimerText(state: state)
                }
                .font(.largeTitle.weight(.semibold))
                // Already large, and both buttons need room beside it.
                .dynamicTypeSize(...DynamicTypeSize.xxLarge)
            }
            .accessibilityElement(children: .combine)
        } else if state.phase == .running {
            // The space beside the camera is narrower than "Couldn't add time".
            Text(message.title)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .contentTransition(.opacity)
                .fitsOneLine()
                .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        } else {
            // The island shows an ended run's detail in its bottom region, so only the Lock Screen repeats it here.
            VStack(alignment: .leading, spacing: 2) {
                Text(message.title)
                    .font(.headline)
                    .contentTransition(.opacity)
                if let detail = message.detail, showsTimer || state.isActive {
                    Text(detail)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                if let footnote = message.footnote, showsTimer {
                    Text(footnote)
                        .font(.footnote)
                        .foregroundStyle(.primary)
                }
            }
            .accessibilityElement(children: .combine)
        }
    }
}

private extension View {
    /// One line that shrinks when it is too wide, but never because the activity is short on height.
    func fitsOneLine() -> some View {
        lineLimit(1)
            .minimumScaleFactor(0.55)
            .fixedSize(horizontal: false, vertical: true)
    }
}

extension RunActivityState {
    /// The whole run. It stays the same until the end moves, so other news doesn't make the countdown fade out and in.
    var runInterval: ClosedRange<Date> {
        let end = endsAt ?? .now
        return min(runStart ?? end, end) ... end
    }

    /// The time left.
    var countdown: Text { Text(timerInterval: runInterval, countsDown: true, showsHours: false) }

    /// False once the content is stale, when the last reading no longer says anything about the engine.
    func showsEngine(isStale: Bool) -> Bool { phase == .running && coolantC != nil && !isStale }
}

/// The countdown.
struct RunTimerText: View {
    let state: RunActivityState
    /// Words behind the time. They are one text with it, so they stay close when it loses a digit.
    var detail: Text?

    var body: some View {
        if state.endsAt != nil {
            // A timer text asks for far more width than its digits need, so the longest time gives it its size.
            line(Text(verbatim: "00:00"))
                .hidden()
                .overlay(alignment: .leading) {
                    line(state.countdown)
                        .contentTransition(.numericText(countsDown: true))
                        // The digits roll as the clock ticks. On an update iOS fades the old time through the new one instead,
                        // which can't be read, also when only the title changed.
                        .transaction(value: state) { $0.animation = nil }
                        .accessibilityLabel(LiveActivityCopy.timeLeft)
                        .accessibilityValue(state.countdown)
                }
        }
    }

    private func line(_ time: Text) -> some View {
        (detail.map { Text("\(time) \($0)") } ?? time)
            .monospacedDigit()
            .lineLimit(1)
            // In a view whose texts may shrink, the time would, because it asks for so much width.
            .minimumScaleFactor(1)
    }
}

/// The countdown with "left" under it, for the expanded island's bottom region.
struct RunTimerBlock: View {
    let state: RunActivityState

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            RunTimerText(state: state)
                .font(.title.weight(.semibold))
            if let detail = state.message.detail {
                Text(detail)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// +5 min and Stop. A stale run is past its end and can't be extended, so it keeps only Stop.
struct RunButtons: View {
    let state: RunActivityState
    let isStale: Bool
    let size: CGFloat

    var body: some View {
        HStack(spacing: 8) {
            if state.canExtend && !isStale {
                RunExtendButton(minutes: state.extendMinutes, height: size)
                    .disabled(state.extendStatus == .adding)
                    .transition(.opacity.combined(with: .scale))
            }
            RunStopButton(size: size)
                .transition(.opacity.combined(with: .scale))
        }
    }
}

/// The row under the countdown: the engine, or what to do when a button failed. Never both, so an error
/// can't push the activity past its height limit. Once stale the activity already says to open the app.
struct RunSecondRow: View {
    let state: RunActivityState
    let isStale: Bool

    var body: some View {
        if let footnote = state.message.footnote, !isStale {
            Text(footnote)
                .font(.footnote)
                .foregroundStyle(.primary)
                .fitsOneLine()
                .frame(maxWidth: .infinity, alignment: .leading)
        } else if state.showsEngine(isStale: isStale) {
            RunEngineRow(state: state)
        }
    }
}

/// A red `stop.fill` on a tinted circle, like the Timer's Stop. Runs `StopRunIntent` in the app.
/// Never below 44 pt. In Always On, where a tap only wakes the screen, it stays in place as a grey outline.
struct RunStopButton: View {
    var size: CGFloat = 52
    @Environment(\.isLuminanceReduced) private var isLuminanceReduced

    var body: some View {
        Button(intent: StopRunIntent()) {
            Image(systemName: "stop.fill")
                .font(.system(size: size * 0.4, weight: .bold))
                .foregroundStyle(isLuminanceReduced ? Color.secondary : Color.red)
                .frame(width: max(size, 44), height: max(size, 44))
                .background {
                    if isLuminanceReduced {
                        Circle().strokeBorder(.secondary, lineWidth: 1.5)
                    } else {
                        Circle().fill(Color.red.opacity(0.22))
                    }
                }
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .fixedSize()
        .accessibilityLabel(LiveActivityCopy.stopEngine)
    }
}

/// Adds five minutes to the run, or what is left under the limit. Neutral, so it doesn't compete with Stop. Runs `ExtendRunIntent` in the app.
/// Never below 44 pt, and a grey outline in Always On, like Stop.
struct RunExtendButton: View {
    let minutes: Int
    var height: CGFloat = 52
    @Environment(\.isLuminanceReduced) private var isLuminanceReduced

    var body: some View {
        Button(intent: ExtendRunIntent()) {
            Text(LiveActivityCopy.addTime(minutes))
                .font(.headline)
                .monospacedDigit()
                .contentTransition(.numericText(value: Double(minutes)))
                .lineLimit(1)
                .foregroundStyle(isLuminanceReduced ? Color.secondary : Color.primary)
                .padding(.horizontal, 12)
                .frame(minWidth: 44, minHeight: max(height, 44))
                .background {
                    if isLuminanceReduced {
                        Capsule().strokeBorder(.secondary, lineWidth: 1.5)
                    } else {
                        Capsule().fill(Color.primary.opacity(0.14))
                    }
                }
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .fixedSize()
        .dynamicTypeSize(...DynamicTypeSize.xLarge)
        .accessibilityLabel(LiveActivityCopy.addTimeSpoken(minutes))
    }
}

/// The engine's warm-up: a thermometer, the word Engine, a bar from the run's first reading to warm, and the
/// temperature. The word keeps the bar from being read as the run's progress.
struct RunEngineRow: View {
    let state: RunActivityState
    /// The small layout has room for the symbol and temperature only.
    var isCompact = false
    @Environment(\.isLuminanceReduced) private var isLuminanceReduced
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        if let celsius = state.coolantC, let fraction = state.warmUpFraction {
            let title = state.isEngineWarm ? LiveActivityCopy.engineWarm : LiveActivityCopy.engine
            let temperature = LiveActivityCopy.engineTemperature(celsius)
            HStack(spacing: isCompact ? 4 : 8) {
                Image(systemName: state.isEngineWarm ? "thermometer.sun" : "thermometer.medium")
                    .foregroundStyle(.secondary)
                if !isCompact {
                    Text(title)
                        .foregroundStyle(.secondary)
                        .contentTransition(.opacity)
                    if dynamicTypeSize.isAccessibilitySize {
                        Spacer(minLength: 0)
                    } else {
                        ProgressView(value: fraction)
                            .progressViewStyle(.linear)
                            .tint(isLuminanceReduced ? Color.secondary : Color.orange)
                            // The words take their full width first.
                            .layoutPriority(-1)
                    }
                }
                Text(temperature)
                    .monospacedDigit()
                    .contentTransition(.numericText(value: Double(celsius)))
            }
            .lineLimit(1)
            .font(isCompact ? .caption : .subheadline)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(title)
            .accessibilityValue(temperature)
        }
    }
}

// MARK: - Dynamic Island

/// The car. The other side says how the run is going.
struct RunCompactLeading: View {
    let state: RunActivityState
    let isStale: Bool

    var body: some View {
        Image(systemName: "car.fill")
            // The other side says the state unless it holds the time left.
            .accessibilityLabel(state.message.title)
            .accessibilityHidden(state.phase != .running || isStale)
    }
}

struct RunCompactTrailing: View {
    let state: RunActivityState
    var isStale = false
    @Environment(\.isDynamicIslandLimitedInWidth) private var isLimitedInWidth

    var body: some View {
        switch state.phase {
        case .starting where isStale, .running where isStale:
            Image(systemName: "questionmark.circle")
                .accessibilityLabel(LiveActivityCopy.stale)
        case .starting:
            Image(systemName: "power")
                .accessibilityLabel(state.message.title)
        case .running where isLimitedInWidth:
            // In landscape or beside another activity the digits don't fit. The side is 28 pt wide and cuts off a ring that fills it.
            RunRing(state: state) { EmptyView() }
                .frame(width: 22, height: 22)
                .accessibilityLabel(LiveActivityCopy.timeLeft)
        case .running:
            RunTimerText(state: state)
                .font(.caption.weight(.semibold))
                // A side is as little as 52 pt wide.
                .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        case .ended(let reason):
            Image(systemName: reason.symbolName)
                .foregroundStyle(reason.isWarning ? Color.orange : Color.secondary)
                .accessibilityLabel(state.message.title)
                .accessibilityValue(state.message.detail ?? "")
        }
    }
}

struct RunMinimal: View {
    let state: RunActivityState
    var isStale = false

    var body: some View {
        if isStale && state.isActive {
            Image(systemName: "questionmark.circle")
                .accessibilityLabel(LiveActivityCopy.stale)
        } else if state.phase == .running {
            RunRing(state: state) { Image(systemName: "car.fill") }
                .accessibilityLabel(state.message.title)
        } else {
            Image(systemName: "car.fill")
                .accessibilityLabel(state.message.title)
                .accessibilityValue(state.message.detail ?? "")
        }
    }
}

/// The time left as a ring.
struct RunRing<Center: View>: View {
    let state: RunActivityState
    @ViewBuilder let center: Center

    var body: some View {
        // Drains with Reduce Motion on too: it is too slow to see, and a still ring would show more time than is left.
        ProgressView(timerInterval: state.runInterval, countsDown: true) {
            EmptyView()
        } currentValueLabel: {
            center
        }
        .progressViewStyle(.circular)
        .accessibilityValue(state.countdown)
    }
}

extension RunEndReason {
    /// The Dynamic Island glyph for a finished run.
    var symbolName: String {
        switch self {
        case .expired: "timer"
        case .stopped: "stop.fill"
        case .failedToStart, .stalled: "exclamationmark.triangle.fill"
        case .drivingWithKey: "key.fill"
        }
    }

    /// The glyph is orange when something went wrong.
    var isWarning: Bool { self == .failedToStart || self == .stalled }
}

#if DEBUG
// MARK: - Previews

private let previewAttributes = RunActivityAttributes()

private var previewEnd: Date { Date.now.addingTimeInterval(24 * 60 + 12) }

private func previewRunning(
    coolantC: Int? = 31, minutes: Double = 25, stopStatus: RunStopStatus = .none, extendStatus: RunExtendStatus = .none
) -> RunActivityState {
    RunActivityState(
        phase: .running, endsAt: previewEnd, totalDuration: minutes * 60, stopStatus: stopStatus,
        coolantC: coolantC, startCoolantC: coolantC == nil ? nil : -9, extendStatus: extendStatus
    )
}

#Preview("Lock Screen", as: .content, using: previewAttributes) {
    RunLiveActivity()
} contentStates: {
    RunActivityState(phase: .starting)
    previewRunning()
    previewRunning(coolantC: 62)
    previewRunning(minutes: 30)
    previewRunning(coolantC: nil)
    previewRunning(extendStatus: .adding)
    previewRunning(extendStatus: .failed)
    previewRunning(stopStatus: .stopping)
    previewRunning(stopStatus: .failed)
    previewRunning(stopStatus: .unconfirmed)
    RunActivityState(phase: .ended(.expired))
    RunActivityState(phase: .ended(.stopped))
    RunActivityState(phase: .ended(.failedToStart))
    RunActivityState(phase: .ended(.stalled))
    RunActivityState(phase: .ended(.drivingWithKey))
}

#Preview("Small") {
    VStack(spacing: 12) {
        RunSmallView(state: previewRunning())
        RunSmallView(state: previewRunning(extendStatus: .failed))
        RunSmallView(state: RunActivityState(phase: .starting))
        RunSmallView(state: RunActivityState(phase: .ended(.stalled)))
    }
    .frame(width: 152)
}

#Preview("Island compact", as: .dynamicIsland(.compact), using: previewAttributes) {
    RunLiveActivity()
} contentStates: {
    RunActivityState(phase: .starting)
    RunActivityState(phase: .running, endsAt: previewEnd)
    RunActivityState(phase: .ended(.expired))
    RunActivityState(phase: .ended(.stopped))
    RunActivityState(phase: .ended(.failedToStart))
    RunActivityState(phase: .ended(.stalled))
    RunActivityState(phase: .ended(.drivingWithKey))
}

#Preview("Island expanded", as: .dynamicIsland(.expanded), using: previewAttributes) {
    RunLiveActivity()
} contentStates: {
    RunActivityState(phase: .starting)
    previewRunning()
    previewRunning(coolantC: 62)
    previewRunning(minutes: 30)
    previewRunning(coolantC: nil)
    previewRunning(extendStatus: .adding)
    previewRunning(extendStatus: .failed)
    previewRunning(stopStatus: .stopping)
    previewRunning(stopStatus: .failed)
    previewRunning(stopStatus: .unconfirmed)
    RunActivityState(phase: .ended(.expired))
    RunActivityState(phase: .ended(.stopped))
    RunActivityState(phase: .ended(.failedToStart))
    RunActivityState(phase: .ended(.stalled))
    RunActivityState(phase: .ended(.drivingWithKey))
}

#Preview("Island minimal", as: .dynamicIsland(.minimal), using: previewAttributes) {
    RunLiveActivity()
} contentStates: {
    RunActivityState(phase: .starting)
    RunActivityState(phase: .running, endsAt: previewEnd)
    RunActivityState(phase: .ended(.expired))
    RunActivityState(phase: .ended(.stopped))
    RunActivityState(phase: .ended(.failedToStart))
    RunActivityState(phase: .ended(.stalled))
    RunActivityState(phase: .ended(.drivingWithKey))
}
#endif
