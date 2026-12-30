import Foundation

/// Everything the Home screen shows, derived from the store. The four slots never change shape,
/// only their content: the status card, the fob, zero to two rows and the action track.
/// `VehicleStore.home` builds it. `make(_:)` is pure, so tests can drive it with plain values.
///
/// Times that read "6 minutes ago" are computed from `now`. Wrap the view in a `TimelineView` to keep them fresh.
public struct HomePresentation: Equatable, Sendable {
    public var card: Card
    /// Always four buttons: lock, unlock, horn, trunk.
    public var fob: [FobButton]
    /// Zero to two rows. The state row comes first, then the place row.
    public var rows: [HomeRow]
    public var track: Track

    /// Fuel below this is flagged on the card and the Tank tab. Above `FuelReading.startMinimum`, so the warning comes first.
    public static let fuelFlagPercent = 15.0
    /// Judges the whole percent the card shows, so 14.6 reads 15% and isn't low.
    public static func isFuelLow(_ percent: Double) -> Bool { percent.rounded() < fuelFlagPercent }
    /// The coolant temperature that counts as warm (the sun symbol) when no `WarmupReady` alert was seen.
    public static let warmCoolantC = 55
}

// MARK: - Card

extension HomePresentation {
    public struct Card: Equatable, Sendable {
        public var title: Message
        public var detail: Detail?
        /// When the car last checked in, while it is offline or the relay can't be used. The row says it too, but at
        /// accessibility sizes the row is off screen, so the card shows this line there.
        public var lastHeard: Message? = nil
        /// In a remote run, until the car reports its end. The view lays the card out by this, not by `detail`: a hint takes
        /// the countdown's place for a moment, and the countdown can reach zero before the car reports.
        public var isRunning = false
        /// Always three: fuel, range, then battery (or the engine coolant while the engine runs).
        public var facts: [Fact]
    }

    /// The line under the title.
    public enum Detail: Equatable, Sendable {
        case lock(LockState)
        /// What the app last did to the locks, for a car that can't say how they are.
        case lockPressed(LockState, at: Date?)
        /// Rendered "24:12 left" by the view with a timer.
        case countdown(endsAt: Date)
        case text(Message)

        public var symbolName: String? {
            switch self {
            case .lock(let state): state.label.symbolName
            case .lockPressed(let state, _): state == .locked ? "lock" : "lock.open"
            case .countdown, .text: nil
            }
        }

        /// For VoiceOver. A countdown reads at minute granularity, so it isn't announced every second.
        public func spokenText(now: Date) -> String {
            if case .countdown(let endsAt) = self { return HomeCopy.spokenTimeLeft(endsAt.timeIntervalSince(now)) }
            return text(now: now)
        }

        /// A plain string at `now`, for tests and accessibility values.
        public func text(now: Date) -> String {
            switch self {
            case .lock(let state): state.label.title
            case .lockPressed(let state, let date): HomeText.lockPressed(state, at: date, now: now)
            case .countdown(let endsAt): HomeText.timeLeft(endsAt.timeIntervalSince(now))
            case .text(let message): message.title
            }
        }
    }

    public enum Temperature: Equatable, Sendable {
        /// The engine coolant reads `celsius`. `warm` picks the sun symbol.
        case engine(celsius: Int, warm: Bool)
        /// No coolant reading yet.
        case warmingUp
    }

    public enum Fact: Equatable, Sendable {
        /// `percent` is nil when the car doesn't know. `flagged` below `fuelFlagPercent`.
        case fuel(percent: Int?, flagged: Bool)
        /// `km` is nil when unknown. `estimated` reads "About 410 km remaining".
        case range(km: Int?, estimated: Bool)
        /// `volts` is nil when there is no reading.
        case battery(volts: Double?, status: BatteryStatus)
        /// What the car can tell about temperature while the engine runs.
        case temperature(Temperature)

        public var message: Message {
            switch self {
            case .fuel(let percent, _): percent.map(HomeText.fuel(percent:)) ?? HomeText.fuelUnknown
            case .range(let km, let estimated):
                if let km { estimated ? HomeText.rangeAbout(km: km) : HomeText.rangeRemaining(km: km) } else { HomeText.rangeUnknown }
            case .battery(let volts, _): volts.map(HomeText.batteryVolts) ?? HomeText.batteryUnknown
            case .temperature(.engine(let celsius, _)): HomeText.engineTemperature(celsius: celsius)
            case .temperature(.warmingUp): HomeText.engineWarmingUp
            }
        }

        public var symbolName: String {
            switch self {
            case .fuel: "fuelpump"
            case .range: "gauge.with.dots.needle.33percent"
            case .battery: "minus.plus.batteryblock"
            case .temperature(.engine(_, let warm)): warm ? "thermometer.sun" : "thermometer.medium"
            case .temperature: "thermometer.medium"
            }
        }

        /// The view draws flagged facts in orange, with a warning symbol.
        public var isFlagged: Bool {
            switch self {
            case .fuel(_, let flagged): flagged
            case .battery(_, let status): status != .good
            default: false
            }
        }
    }
}

// MARK: - Fob

/// Whether a fob button can be pressed.
public enum FobAvailability: Equatable, Sendable {
    case available
    /// Faded to 40 %. Carries the reason for VoiceOver and the footnote.
    case unavailable(Message)
    /// Another command is running.
    case busy
}

extension HomePresentation {
    public struct FobButton: Equatable, Sendable, Identifiable {
        public var control: FobControl
        public var id: FobControl { control }
        public var command: VehicleCommand { control.command }
        public var title: String
        public var symbolName: String
        public var availability: FobAvailability
        /// This button's command is running: the spinner ring.
        public var isInFlight: Bool
        /// The car is already locked, for Lock, or unlocked, for Unlock. The button's symbol is filled then.
        public var isCurrent: Bool

        /// For VoiceOver: what is happening, why the button can't be pressed, or what the filled symbol says. In a run and
        /// on a drive nothing else on Home tells whether the car is locked.
        public var spokenValue: String {
            if isInFlight { return HomeCopy.sending }
            if case .unavailable(let reason) = availability { return reason.title }
            guard isCurrent else { return "" }
            return (control == .lock ? LockState.locked : .unlocked).label.title
        }
    }
}

// MARK: - Track

extension HomePresentation {
    public struct Track: Equatable, Sendable {
        public enum Mode: Sendable, Hashable { case start, stop }

        public enum State: Equatable, Sendable {
            case ready
            /// Another command runs: the whole track dims.
            case busy
            /// The engine is starting or stopping. The knob waits at the end.
            case inProgress
            /// A grey knob under the normal label. The reason is for VoiceOver and the tap hint, not drawn on the track.
            /// `endsAt` is set for the start pause.
            case unavailable(Message, endsAt: Date?)
        }

        public var mode: Mode
        public var state: State

        /// The text on the track. An unavailable track keeps it, greyed out.
        public var label: Message { mode == .start ? HomeText.slideToStart : HomeText.slideToStop }

        /// For VoiceOver. Empty when ready, because the label and the hint already say what to do.
        /// An unavailable track gives its reason, with the time left in whole minutes.
        public func spokenValue(now: Date) -> String {
            switch state {
            case .ready: return ""
            case .busy: return DisabledReason.busy.title
            case .inProgress: return (mode == .start ? HomeText.starting : HomeText.stopping).title
            case .unavailable(let message, let endsAt):
                guard let endsAt else { return message.title }
                return "\(message.title) \(HomeCopy.spokenTimeLeft(endsAt.timeIntervalSince(now)))"
            }
        }
    }
}

// MARK: - Spoken state

extension HomePresentation {
    /// The row that says why Start is blocked, when it is.
    public var startBlock: HomeRow? { rows.first { $0.kind.blocksStart } }

    /// What VoiceOver says when the car's state changes, in the words on screen: the card's title, then why Start is blocked.
    public func spokenState(now: Date) -> String {
        guard let startBlock else { return card.title.title }
        return "\(card.title.title). \(startBlock.spokenText(now: now))"
    }

    /// What VoiceOver says when a command fails, in the words on screen: the result's row, or the relay's row, which stands
    /// in for it when the relay is what failed.
    public func spokenFailure(now: Date) -> String? {
        rows.first { $0.kind == .result || $0.kind == .relay }?.spokenText(now: now)
    }

    /// Whether the state says no more than VoiceOver already did when `kind` was confirmed: "Starting" after "Run started",
    /// and "Off" after "Run stopped".
    public func onlyRepeats(confirmed kind: VehicleCommand.Kind) -> Bool {
        switch kind {
        case .start: card.title == HomeText.starting
        case .stop: card.title == HomeText.off && startBlock == nil
        default: false
        }
    }
}

// MARK: - Input

extension HomePresentation {
    /// The observed state `make` reads.
    public struct Input: Sendable {
        public var status: DeviceStatus?
        public var connection: ConnectionState
        public var phase: CommandPhase
        public var lastResult: CommandFeedback?
        public var lastFault: FaultCode?
        public var address: String?
        /// The address was looked up and there is none. Until then the place row waits for it without showing coordinates.
        public var addressLookupFailed: Bool
        public var completed: CompletedCommand?
        public var departure: Departure?
        /// When the app last locked or unlocked the car, whichever its present lock state came from.
        public var lockPressedAt: Date?
        /// `WarmupReady` was received this run.
        public var cabinWarm: Bool
        public var walkingMinutes: Int?
        /// The length of the current run in minutes, counting extensions. nil when unknown.
        public var runTotalMinutes: Double?
        /// False when `runTotalMinutes` is only the least it can be.
        public var knowsRunLength: Bool
        /// The reason a tapped control is disabled. Replaces the card's detail until it expires.
        public var hint: DisabledHint?
        /// The kind of the command the user sent last. Decides whether a lost answer may offer Try Again.
        public var lastAttemptedKind: VehicleCommand.Kind?
        /// Retry or Refresh was tapped and still works.
        public var isRefreshing: Bool
        public var now: Date

        public init(
            status: DeviceStatus?, connection: ConnectionState, phase: CommandPhase = .idle,
            lastResult: CommandFeedback? = nil, lastFault: FaultCode? = nil, address: String? = nil, addressLookupFailed: Bool = false,
            completed: CompletedCommand? = nil, departure: Departure? = nil, lockPressedAt: Date? = nil,
            cabinWarm: Bool = false, walkingMinutes: Int? = nil, runTotalMinutes: Double? = nil,
            knowsRunLength: Bool = true, hint: DisabledHint? = nil, lastAttemptedKind: VehicleCommand.Kind? = nil, isRefreshing: Bool = false, now: Date
        ) {
            self.status = status
            self.connection = connection
            self.phase = phase
            self.lastResult = lastResult
            self.lastFault = lastFault
            self.address = address
            self.addressLookupFailed = addressLookupFailed
            self.completed = completed
            self.departure = departure
            self.lockPressedAt = lockPressedAt
            self.cabinWarm = cabinWarm
            self.walkingMinutes = walkingMinutes
            self.runTotalMinutes = runTotalMinutes
            self.knowsRunLength = knowsRunLength
            self.hint = hint
            self.lastAttemptedKind = lastAttemptedKind
            self.isRefreshing = isRefreshing
            self.now = now
        }
    }
}

// MARK: - Make

extension HomePresentation {
    public static func make(_ input: Input) -> HomePresentation {
        let snapshot = input.status?.latestSnapshot
        return HomePresentation(
            card: card(input, snapshot),
            fob: fob(input, snapshot),
            rows: rows(input, snapshot),
            track: track(input, snapshot)
        )
    }

    // MARK: Card

    private static func card(_ input: Input, _ snapshot: Snapshot?) -> Card {
        var card = baseCard(input, snapshot)
        if let hint = input.hint, hint.expiresAt > input.now { card.detail = .text(hint.message) }
        return card
    }

    private static func baseCard(_ input: Input, _ snapshot: Snapshot?) -> Card {
        var lastHeard: Message?
        if case .offline(let lastSeen) = input.connection {
            lastHeard = lastSeen.map { HomeText.lastHeard($0, now: input.now) } ?? HomeText.notCheckedInYet
        } else if input.connection.isRelayBlocked {
            // Without a status the app can't tell whether the car ever checked in.
            lastHeard = input.status?.lastSeen.map { HomeText.lastHeard($0, now: input.now) }
        }
        guard let snapshot else {
            let title = input.connection.isRelayBlocked ? HomeText.statusUnknown : HomeText.checkingTheCar
            return Card(title: title, detail: nil, lastHeard: lastHeard, facts: facts(input, nil))
        }
        let title: Message
        let detail: Detail?
        var isRunning = false
        if VehicleAvailability.isMovingWithoutKey(snapshot) {
            (title, detail) = (HomeText.moving, .text(HomeText.withoutTheKey))
        } else {
            switch snapshot.vehicleState {
            // The car hasn't answered yet, so it is still parked.
            case .parked where input.phase == .waitingForCar(.start): (title, detail) = (HomeText.starting, .text(HomeText.waitingSubtitle()))
            case .parked, .lowBatteryLockout: (title, detail) = (HomeText.off, lockDetail(input, snapshot))
            case .cranking: (title, detail) = (HomeText.starting, nil)
            case .remoteRunning(let endsAt): (title, detail, isRunning) = (HomeText.running, .countdown(endsAt: endsAt), true)
            case .drivingHidden: (title, detail) = (HomeText.driving, .text(HomeText.withTheKey))
            // The card always shows the car. The block row says why Start is blocked.
            case .faultCooldown, .hibernating: (title, detail) = (HomeText.off, lockDetail(input, snapshot))
            }
        }
        return Card(title: title, detail: detail, lastHeard: lastHeard, isRunning: isRunning, facts: facts(input, snapshot))
    }

    private static func lockDetail(_ input: Input, _ snapshot: Snapshot) -> Detail {
        snapshot.lockIsFromPress ? .lockPressed(snapshot.lockState, at: input.lockPressedAt) : .lock(snapshot.lockState)
    }

    private static func facts(_ input: Input, _ snapshot: Snapshot?) -> [Fact] {
        let percent = snapshot?.fuel.map { Int($0.percent.rounded()) }
        let fuel: Fact = .fuel(percent: percent, flagged: snapshot?.fuel.map { isFuelLow($0.percent) } ?? false)
        let range: Fact = .range(km: snapshot?.rangeKm, estimated: snapshot?.rangeEstimated ?? false)
        let third: Fact
        if case .remoteRunning = snapshot?.vehicleState {
            let warm = input.cabinWarm || (snapshot?.coolantC ?? 0) >= warmCoolantC
            if let coolant = snapshot?.coolantC {
                third = .temperature(.engine(celsius: coolant, warm: warm))
            } else {
                third = .temperature(.warmingUp)
            }
        } else {
            third = .battery(volts: snapshot?.batteryVolts, status: snapshot?.batteryStatus ?? .good)
        }
        return [fuel, range, third]
    }

    // MARK: Fob

    private static func fob(_ input: Input, _ snapshot: Snapshot?) -> [FobButton] {
        FobControl.allCases.map { control in
            let kind = control.command.kind
            let availability: FobAvailability
            switch VehicleAvailability.evaluate(
                kind, snapshot: snapshot, connection: input.connection, phase: input.phase, lastFault: input.lastFault
            ) {
            // No status yet: nothing is known about the car, so the fob waits like the track does.
            case .available: availability = snapshot == nil ? .unavailable(DisabledReason.statusUnknown) : .available
            // No fob button is ever hidden: the fob always shows all four.
            case .hidden: availability = .unavailable(DisabledReason.statusUnknown)
            case .disabled(.busy): availability = .busy
            case .disabled(let reason): availability = .unavailable(reason.message)
            }
            let phaseKind = input.phase.kind
            let inFlight = phaseKind == kind
            let isCurrent: Bool = switch control {
            case .lock: snapshot?.reportedLockState == .locked
            case .unlock: snapshot?.reportedLockState == .unlocked
            case .horn, .trunk: false
            }
            return FobButton(
                control: control, title: kind.title, symbolName: kind.fobSymbolName(isCurrent: isCurrent),
                availability: availability, isInFlight: inFlight, isCurrent: isCurrent
            )
        }
    }

    // MARK: Track

    private static func track(_ input: Input, _ snapshot: Snapshot?) -> Track {
        let running: Bool = if case .remoteRunning = snapshot?.vehicleState { true } else { false }
        let mode: Track.Mode = running ? .stop : .start
        func make(_ state: Track.State) -> Track { Track(mode: mode, state: state) }

        switch input.phase.kind {
        case .start?, .stop?: return make(.inProgress)
        default: break
        }
        if case .cranking? = snapshot?.vehicleState { return make(.inProgress) }

        let kind: VehicleCommand.Kind = running ? .stop : .start
        switch VehicleAvailability.evaluate(
            kind, snapshot: snapshot, connection: input.connection, phase: input.phase, lastFault: input.lastFault
        ) {
        case .available: return make(.ready)
        // Only driving hides Start by now. A relay that can't be reached comes first, because the car's state is old then.
        case .hidden:
            return make(input.connection.isRelayBlocked ? trackState(.relay(input.connection)) : .unavailable(HomeText.unavailableWhileDriving, endsAt: nil))
        case .disabled(let reason) where snapshot != nil || reason == .busy: return make(trackState(reason))
        // Nothing is known about the car yet, so the track waits for it, whatever else is wrong.
        case .disabled: return make(.unavailable(HomeText.waitingForTheCarsStatus, endsAt: nil))
        }
    }

    /// The track's own short words for why Start or Stop can't be used.
    private static func trackState(_ reason: BlockReason) -> Track.State {
        switch reason {
        case .busy: .busy
        case .relay(let connection): .unavailable(DisabledReason.relay(connection), endsAt: nil)
        case .hibernating: .unavailable(HomeText.unavailableWhileSleeping, endsAt: nil)
        case .movingWithoutKey: .unavailable(HomeText.unavailableWhileMoving, endsAt: nil)
        case .needsRepair: .unavailable(HomeText.needsRepairTitle, endsAt: nil)
        case .startPaused(let endsAt, _): .unavailable(HomeText.engineDidntStart, endsAt: endsAt)
        case .batteryTooLow: .unavailable(HomeText.batteryTooLowToStartTitle, endsAt: nil)
        case .fuelTooLow: .unavailable(HomeText.fuelTooLowToStartTitle, endsAt: nil)
        // The last three belong to other controls.
        case .statusUnknown, .notParked, .runLimit, .otaUnsafe: .unavailable(HomeText.waitingForTheCarsStatus, endsAt: nil)
        }
    }
}
