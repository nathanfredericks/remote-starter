import Foundation

/// Whether the phone is unlocked right now.
public enum PhoneLockState: Sendable, Hashable {
    case unlocked, locked
    /// Anyone holding the phone can open it, so being unlocked proves nothing.
    case noPasscode
}

/// Runs what is asked for outside the app's own screens: the Lock Screen and Control Center buttons, the Live Activity,
/// notification buttons and Siri.
@MainActor
public final class OutsideCommands {
    /// iOS ends a background intent after about 30 seconds. Stopping first leaves time to say what happened.
    public nonisolated static let timeLimit: Duration = .seconds(26)

    private let store: VehicleStore
    private let notifications: any NotificationPoster
    private let glance: GlancePublisher?
    private let phoneLock: @MainActor () -> PhoneLockState
    private let holdBackgroundTime: HoldBackgroundTime
    private let now: @Sendable () -> Date
    private let clock: any Clock<Duration>
    /// The presses without an answer yet.
    private var underway: [VehicleCommand.Kind: (source: CommandSource, answer: Task<CommandFailure?, Never>)] = [:]

    public init(
        store: VehicleStore, notifications: any NotificationPoster, glance: GlancePublisher? = nil,
        phoneLock: @escaping @MainActor () -> PhoneLockState, holdBackgroundTime: @escaping HoldBackgroundTime,
        now: @escaping @Sendable () -> Date = { Date() }, clock: any Clock<Duration> = ContinuousClock()
    ) {
        self.store = store
        self.notifications = notifications
        self.glance = glance
        self.phoneLock = phoneLock
        self.holdBackgroundTime = holdBackgroundTime
        self.now = now
        self.clock = clock
    }

    /// Sends one command. `minutes` is for Start; nil uses the Run time from Settings. Returns nil when it worked.
    @discardableResult
    public func send(_ kind: VehicleCommand.Kind, minutes: Int? = nil, from source: CommandSource) async -> CommandFailure? {
        // A second Stop or +5 min shares the first one's answer, and isn't sent.
        if kind == .stop || kind == .extendRun, let first = underway[kind] {
            var failure = await first.answer.value
            failure?.isShownByFirstPress = first.source == source
            return failure
        }
        // The same button again, before the first press has its answer. That answer is the one to show. Stop goes on, to
        // share the answer of a Stop from Home.
        guard underway[kind] == nil, kind == .stop || store.phase.kind != kind else {
            return CommandFailure(reason: DisabledReason.busy)
        }
        let release = holdBackgroundTime("Send a command")
        defer { release() }
        let car = store.cacheScope
        show(.sending, for: kind, from: source)
        let answer = Task { await withTimeLimit(Self.timeLimit, clock: clock) { await self.attempt(kind, minutes: minutes) } }
        underway[kind] = (source, answer)
        let failure = await answer.value
        underway[kind] = nil
        publish()
        let status: GlancePress.Status = if let failure { failure.mayHaveWorked ? .unconfirmed : .failed } else { .done }
        // After a reset, or with another car set up, the Lock Screen has nothing of the old one left.
        if car == store.cacheScope { show(status, for: kind, from: source) }
        // The Start control can't turn into Stop, so it is also pressed during a run. That is nothing to be told about.
        let isAlreadyRunning = kind == .start && store.isStatusCurrent && store.vehicleState?.isEngineActive == true
        if source == .button, let failure, !isAlreadyRunning { await notify(failure, of: kind) }
        await store.drainLiveActivity()
        return failure
    }

    /// The car's state, asked for again when what the app has is old. Without an answer it is the last known state, as an
    /// old reading.
    public func currentState() async -> GlanceState {
        await withTimeLimit(Self.timeLimit, clock: clock) { await self.store.loadStatusIfNeeded() }
        publish()
        let known = store.status.map { GlanceState(status: $0, over: glance?.saved) }
        if store.isStatusCurrent, let known { return known }
        // Nobody could check just now, so this is only how the car was when it last reported, to the app or to a widget.
        let last = [known, glance?.saved].compactMap { $0 }.max { ($0.seenAt ?? .distantPast) < ($1.seenAt ?? .distantPast) }
        var state = last ?? .unknown
        state.isOnline = false
        return state
    }

    /// The Run time from Settings.
    public func runMinutes() -> Int { store.appSettings.run.minutes }

    private func attempt(_ kind: VehicleCommand.Kind, minutes: Int?) async -> CommandFailure? {
        // iOS is told to ask for Face ID before these intents run. This is the app's own check that it happened.
        if kind.needsUnlockedPhone {
            switch phoneLock() {
            case .unlocked: break
            case .locked: return CommandFailure(reason: DisabledReason.phoneLocked)
            case .noPasscode: return CommandFailure(reason: CommandFeedback.authenticationUnavailable.message)
            }
        }
        await store.loadStatusIfNeeded()
        let end = if kind == .stop { await stop() } else { await deliver(kind, minutes: minutes) }
        switch end {
        case .confirmed:
            // Only while this runs may the app put the run on the Lock Screen, so stay until the car reports the engine.
            if kind == .start { await waitForEngine() }
            return nil
        case .notSent(let reason): return CommandFailure(reason: reason)
        // Never happens: no Face ID prompt is shown here.
        case .cancelled: return CommandFailure(reason: CommandFeedback.authenticationFailed.message)
        case .failed(let result): return CommandFailure(reason: result.message, mayHaveWorked: result == .timeoutUnknown)
        }
    }

    private func deliver(_ kind: VehicleCommand.Kind, minutes: Int? = nil) async -> CommandEnd {
        guard let command = command(kind, minutes: minutes) else { return .notSent(store.unavailableReason(for: kind)) }
        let sending = store.performAuthenticated(command)
        return await withTaskCancellationHandler { await sending.value } onCancel: { sending.cancel() }
    }

    /// Stop is the safety control, so another command on its way doesn't refuse it: Stop is sent once that one has ended.
    private func stop() async -> CommandEnd {
        let wasRunning = store.vehicleState?.isEngineActive == true
        while let other = store.underway {
            let end = await other.end.valueUnlessCancelled
            // A Stop from Home. Its answer is this one's too.
            if other.kind == .stop { return end ?? .failed(.timeoutUnknown) }
            // Out of time, and Stop was never sent.
            guard end != nil else { return .notSent(DisabledReason.busy) }
            // The other command couldn't reach the relay, or it was a Start whose answer never came. Either would refuse
            // Stop, so ask how the car is now.
            if !store.availability(for: .stop).isAvailable { await store.refresh() }
        }
        // The run ended meanwhile, so there is nothing left to stop.
        if wasRunning, let state = store.vehicleState, !state.isEngineActive, !state.isDriving { return .confirmed }
        return await deliver(.stop)
    }

    private func waitForEngine() async {
        while store.vehicleState?.isEngineActive != true, !Task.isCancelled {
            do { try await clock.sleep(for: .seconds(2)) } catch { return }
            await store.refresh()
        }
    }

    /// Only what a button or Siri can ask for.
    private func command(_ kind: VehicleCommand.Kind, minutes: Int?) -> VehicleCommand? {
        switch kind {
        case .lock: .lock
        case .unlock: .unlock
        case .stop: .stop
        case .panicPress: .panicPress
        case .trunkRelease: .trunkRelease
        case .start: .start(runMinutes: RunSettings.clamp(minutes ?? runMinutes()))
        case .extendRun: .extendRun(minutes: minutes ?? store.extendMinutes)
        case .requestStatus, .otaBegin, .otaAbort, .enableBleOta: nil
        }
    }

    /// The widgets ask the relay themselves, so an old status here may be older than what they show.
    private func publish() {
        if store.isStatusCurrent { glance?.publish(store.status) }
    }

    private func show(_ status: GlancePress.Status, for kind: VehicleCommand.Kind, from source: CommandSource) {
        guard source == .button else { return }
        glance?.show(GlancePress(kind: kind, status: status, at: now()))
    }

    private func notify(_ failure: CommandFailure, of kind: VehicleCommand.Kind) async {
        await notifications.post(
            notification: failure.mayHaveWorked ? .commandNotConfirmed(kind) : .commandFailed(kind, reason: failure.reason.sentences)
        )
    }
}

extension Task where Failure == Never {
    /// The value, or nil when whoever waits for it is cancelled first. The task itself carries on.
    fileprivate var valueUnlessCancelled: Success? {
        get async {
            let (values, continuation) = AsyncStream<Success>.makeStream()
            Task<Void, Never> {
                continuation.yield(await value)
                continuation.finish()
            }
            return await values.first { _ in true }
        }
    }
}
