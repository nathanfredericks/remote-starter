#if canImport(ActivityKit) && os(iOS)
import ActivityKit
import Foundation
import os
import Synchronization

/// Drives a real `Activity<RunActivityAttributes>`: request on start, update, end.
/// Does nothing when Live Activities are turned off, and never throws to the caller.
/// It keeps no reference to the activity. There is only ever one, so each call finds it in `Activity.activities`.
public final class ActivityKitLiveActivityController: LiveActivityController {
    private static let log = Logger(subsystem: AppID.bundle, category: "LiveActivity")
    private let now: @Sendable () -> Date
    /// Gives the relay a token it can update a run with, and answers whether the relay took it. Tokens can change during a run.
    private let onPushToken: @Sendable (Data) async -> Bool
    private let holdBackgroundTime: HoldBackgroundTime
    /// The activities whose tokens are being followed.
    private let followed = Mutex<Set<String>>([])
    /// The last change to the activity, by the store or by a button.
    private static let lastChange = Mutex<Task<Void, Never>?>(nil)

    public init(
        now: @escaping @Sendable () -> Date = { Date() },
        holdBackgroundTime: @escaping HoldBackgroundTime, onPushToken: @escaping @Sendable (Data) async -> Bool = { _ in true }
    ) {
        self.now = now
        self.holdBackgroundTime = holdBackgroundTime
        self.onPushToken = onPushToken
    }

    /// A run that is already on the Lock Screen, from an earlier launch, is updated: iOS refuses a new activity while the
    /// app is in the background, so replacing it could lose it.
    public func start(_ state: RunActivityState) async {
        if state.phase == .running, Self.running.contains(where: { $0.content.state.isActive }) {
            await update(state)
            return
        }
        let enabled = ActivityAuthorizationInfo().areActivitiesEnabled
        Self.log.info("Starting the Live Activity, enabled: \(enabled, privacy: .public)")
        guard enabled else {
            Self.log.info("Live Activities are turned off, so the run is not shown on the Lock Screen")
            return
        }
        let leftovers = Activity<RunActivityAttributes>.activities
        do {
            let activity = try Activity.request(attributes: RunActivityAttributes(), content: content(for: state), pushType: .token)
            followPushToken(of: activity)
            // One activity at a time. The old one goes last, so a request iOS refuses doesn't leave the Lock Screen empty.
            for old in leftovers { await old.end(nil, dismissalPolicy: .immediate) }
            Self.log.info("Live Activity requested, id: \(activity.id, privacy: .public), state: \(String(describing: activity.activityState), privacy: .public)")
        } catch {
            Self.log.error("Could not start the Live Activity: \(error.localizedDescription, privacy: .public)")
        }
    }

    public func update(_ state: RunActivityState) async {
        guard !Self.running.isEmpty else { return await start(state) }
        await Self.inTurn {
            for current in Self.running {
                self.followPushToken(of: current)
                await Self.show(self.content(for: state.keepingButtons(of: current.content.state)), on: current)
            }
        }
    }

    /// Silent, also after a failed start: the relay's ordinary push for the fault already alerts.
    public func end(_ state: RunActivityState) async {
        // The final state stays on the Lock Screen for 15 minutes, then the system clears it.
        let dismissal = now().addingTimeInterval(RunActivityState.endedDismissalInterval)
        await Self.inTurn {
            for current in Self.running {
                await current.end(ActivityContent(state: state, staleDate: nil), dismissalPolicy: .after(dismissal))
            }
        }
    }

    /// One that has ended says how the run went, and iOS removes it by itself.
    public func endLeftovers() async {
        for old in Self.running {
            await old.end(nil, dismissalPolicy: .immediate)
        }
    }

    public var shownRun: RunActivityState? { Self.running.first?.content.state }

    /// Shows the Stop button's progress on the live activity: "Stopping" while it works, then "Couldn't stop" or "Couldn't confirm"
    /// with an alert, because the engine may still be on.
    /// Static so the Stop intent can call it without holding a controller.
    public static func markStop(_ status: RunStopStatus) async {
        await mark(alerting: status == .failed || status == .unconfirmed) { $0.stopStatus = status }
    }

    /// The same for +5 min. `.none` is back to normal, with the new end already in place.
    public static func markExtend(_ status: RunExtendStatus) async {
        await mark(alerting: false) { $0.extendStatus = status }
    }

    private static func mark(alerting: Bool, _ change: @escaping @Sendable (inout RunActivityState) -> Void) async {
        await inTurn {
            for current in running {
                var state = current.content.state
                guard state.isActive else { continue }
                change(&state)
                let content = ActivityContent(state: state, staleDate: state.staleDate())
                await show(content, on: current, alert: alerting ? alert(for: state) : nil)
            }
        }
    }

    /// Makes one change after the other. Each starts from what the activity has, so two at once would undo each other.
    private static func inTurn(_ change: @escaping @Sendable () async -> Void) async {
        let task = lastChange.withLock { last in
            let previous = last
            let task = Task {
                await previous?.value
                await change()
            }
            last = task
            return task
        }
        await task.value
    }

    /// Returns once the activity itself has new content, which can be a moment after `update` returns. The next change would
    /// otherwise start from the old one.
    private static func show(
        _ content: ActivityContent<RunActivityState>, on activity: Activity<RunActivityAttributes>, alert: AlertConfiguration? = nil
    ) async {
        let old = activity.content.state
        await activity.update(content, alertConfiguration: alert)
        let deadline = ContinuousClock.now + .seconds(1)
        while content.state != old, activity.content.state == old, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
    }

    private static var running: [Activity<RunActivityAttributes>] {
        Activity<RunActivityAttributes>.activities.filter { $0.activityState != .ended && $0.activityState != .dismissed }
    }

    /// Gives the relay the activity's token and each later one, until the relay doesn't take one. The next update then
    /// starts over.
    private func followPushToken(of activity: Activity<RunActivityAttributes>) {
        let id = activity.id
        guard followed.withLock({ $0.insert(id).inserted }) else { return }
        Task {
            defer { _ = followed.withLock { $0.remove(id) } }
            // Found again by its ID, because an activity itself can't move into a task.
            guard let activity = Self.running.first(where: { $0.id == id }) else { return }
            // A run started from the Lock Screen would otherwise suspend the app before the first token arrives.
            let release = await holdBackgroundTime("Let the relay update the Lock Screen")
            func give(_ token: Data) async -> Bool {
                let wasTaken = await onPushToken(token)
                await release()
                return wasTaken
            }
            // The updates only promise changes, so a token that is already there goes first.
            let current = activity.pushToken
            if let current, await !give(current) { return }
            for await token in activity.pushTokenUpdates where token != current {
                guard await give(token) else { return }
            }
            await release()
        }
    }

    private static func alert(for state: RunActivityState) -> AlertConfiguration {
        let message = state.message
        return AlertConfiguration(
            title: LocalizedStringResource(stringLiteral: message.title),
            body: LocalizedStringResource(stringLiteral: message.footnote ?? message.detail ?? message.title),
            sound: .default
        )
    }

    private func content(for state: RunActivityState) -> ActivityContent<RunActivityState> {
        ActivityContent(state: state, staleDate: state.staleDate(now: now()))
    }
}
#endif
