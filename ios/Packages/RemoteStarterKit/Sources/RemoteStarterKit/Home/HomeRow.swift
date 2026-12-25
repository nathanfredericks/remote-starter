import Foundation

/// One row under the status card: a tinted icon, a title, a subtitle and at most one control.
/// The id is the slot, so a row that changes content morphs and a row that appears or goes away animates in or out.
public struct HomeRow: Equatable, Sendable, Identifiable {
    /// The state row sits above the place row.
    public enum Slot: Int, Sendable, Hashable, Comparable {
        case state, place
        public static func < (lhs: Slot, rhs: Slot) -> Bool { lhs.rawValue < rhs.rawValue }
    }

    /// What the row is about. Useful for accessibility identifiers and tests.
    public enum Kind: Sendable, Hashable {
        case command, result
        case relay, offline
        case extendRun
        /// Why Start is blocked: the battery, the fuel, a pause after failed starts, or a sleeping car.
        case needsRepair, batteryLow, fuelLow, cooldown, asleep
        case place, departure, locationHidden, locationUnknown

        /// The row says why Start is blocked.
        var blocksStart: Bool {
            switch self {
            case .needsRepair, .batteryLow, .fuelLow, .cooldown, .asleep: true
            case .command, .result, .relay, .offline, .extendRun,
                 .place, .departure, .locationHidden, .locationUnknown: false
            }
        }
    }

    /// `success` is the green check mark that confirms a command.
    /// One meaning per colour: neutral (grey) only labels, alert (red) is danger, heat and warning (orange) are heat and low levels,
    /// success (green) is done. Blue is for what you tap, so no row icon is blue.
    public enum Tint: Sendable, Hashable { case neutral, alert, heat, warning, success }

    public enum Subtitle: Equatable, Sendable {
        case text(Message)
        /// Time since something happened, for example "Parked 2 hours ago".
        case elapsed(Elapsed, since: Date)

        public enum Elapsed: Sendable, Hashable { case parked, lastFix, bare }

        /// For VoiceOver. A countdown reads at minute granularity, so it isn't announced every second.
        public func spokenText(now: Date) -> String {
            text(now: now)
        }

        /// A plain string at `now`, for tests and accessibility values.
        public func text(now: Date) -> String {
            switch self {
            case .text(let message): message.title
            case .elapsed(let style, let date):
                switch style {
                case .parked: HomeText.parked(date, now: now)
                case .lastFix: HomeText.lastFix(date, now: now)
                case .bare: Formatting.relative(date, to: now)
                }
            }
        }
    }

    public enum Accessory: Equatable, Sendable {
        case none
        /// A spinner, while a command runs.
        case progress
        /// A spinner in the room of the button that was tapped, so nothing moves while the relay is asked.
        case refreshing(Message)
        /// The walking time to the car, nil when unknown.
        case directions(walkingMinutes: Int?)
        case button(Message, action: HomeAction)
    }

    public var id: Slot
    public var kind: Kind
    /// An SF Symbol name.
    public var icon: String
    public var tint: Tint
    public var title: Message
    /// Set when the title ends in a live timer, for example "Start available in" then "0:34". `title` holds the text at build time.
    public var titleCountdown: TitleCountdown?
    public var subtitle: Subtitle?
    public var accessory: Accessory
    /// Why the control can't be used, for VoiceOver. It is dimmed then.
    public var disabledReason: Message?
    public var isEnabled: Bool { disabledReason == nil }

    /// A title with a ticking time at the end.
    public struct TitleCountdown: Equatable, Sendable {
        public var prefix: String
        public var endsAt: Date

        public func text(now: Date) -> String {
            "\(prefix) \(Duration.seconds(max(0, endsAt.timeIntervalSince(now).rounded(.down))).formatted(.time(pattern: .minuteSecond)))"
        }

        /// For VoiceOver, at minute granularity so it isn't announced every second.
        public func spokenText(now: Date) -> String { "\(prefix) \(HomeCopy.spokenMinutes(endsAt.timeIntervalSince(now)))" }
    }

    /// The title at `now`.
    public func titleText(now: Date) -> String { titleCountdown?.text(now: now) ?? title.title }

    /// The title for VoiceOver, with a countdown at minute granularity.
    func spokenTitle(now: Date) -> String { titleCountdown?.spokenText(now: now) ?? title.title }

    /// One sentence for VoiceOver: the title, then the subtitle.
    public func spokenText(now: Date) -> String {
        let title = spokenTitle(now: now)
        guard let subtitle else { return title }
        return "\(title). \(subtitle.spokenText(now: now))"
    }

    public init(
        id: Slot, kind: Kind, icon: String, tint: Tint, title: Message, titleCountdown: TitleCountdown? = nil,
        subtitle: Subtitle? = nil, accessory: Accessory = .none, disabledReason: Message? = nil
    ) {
        self.id = id
        self.kind = kind
        self.icon = icon
        self.tint = tint
        self.title = title
        self.titleCountdown = titleCountdown
        self.subtitle = subtitle
        self.accessory = accessory
        self.disabledReason = disabledReason
    }
}

// MARK: - Building the rows

extension HomePresentation {
    static func rows(_ input: Input, _ snapshot: Snapshot?) -> [HomeRow] {
        let state = stateRow(input, snapshot)
        guard var block = blockRow(input, snapshot) else { return [state, placeRow(input, snapshot)].compactMap { $0 } }
        // Why Start is blocked beats the address. It takes the state slot, or the place slot when the state slot is busy.
        if let state {
            block.id = .place
            return [state, block]
        }
        return [block, placeRow(input, snapshot)].compactMap { $0 }
    }

    // MARK: State slot

    private static func stateRow(_ input: Input, _ snapshot: Snapshot?) -> HomeRow? {
        // 1. A command is running.
        if let kind = input.phase.kind, let row = inFlightRow(kind, phase: input.phase) { return row }
        // 2. A command just finished.
        if let row = resultRow(input) { return row }
        // 3. The relay can't be reached or rejects the app.
        if input.connection.isRelayBlocked { return relayRow(input) }
        // 4. The car is offline.
        if case .offline(let lastSeen) = input.connection { return offlineRow(lastSeen, input) }
        guard let snapshot else { return nil }
        // 5. The engine runs, so the run can be extended.
        if case .remoteRunning = snapshot.vehicleState { return extendRow(input) }
        return nil
    }

    private static func inFlightRow(_ kind: VehicleCommand.Kind, phase: CommandPhase) -> HomeRow? {
        switch kind {
        case .lock, .unlock, .panicPress, .trunkRelease, .extendRun: break
        default: return nil
        }
        let subtitle: Message = switch phase {
        case .authenticating: HomeText.authenticatingSubtitle()
        case .sending: HomeText.sendingSubtitle()
        case .waitingForCar, .idle: HomeText.waitingSubtitle()
        }
        let alert = kind == .panicPress
        return HomeRow(
            id: .state, kind: .command, icon: kind.symbolName, tint: alert ? .alert : .neutral,
            title: HomeText.inFlightTitle(kind), subtitle: .text(subtitle), accessory: .progress
        )
    }

    private static func resultRow(_ input: Input) -> HomeRow? {
        if let completed = input.completed, completed.expiresAt > input.now, CompletedCommand.isShown(completed.kind) {
            return HomeRow(id: .state, kind: .result, icon: "checkmark", tint: .success, title: HomeText.completedTitle(completed.kind))
        }
        guard let result = input.lastResult else { return nil }
        func failure(_ title: Message, _ subtitle: Message?, retry: Bool, tint: HomeRow.Tint = .alert) -> HomeRow {
            HomeRow(
                id: .state, kind: .result, icon: "exclamationmark", tint: tint, title: title,
                subtitle: subtitle.map { .text($0) },
                accessory: retry ? refreshButton(HomeText.tryAgain, .retry, input) : .button(HomeText.dismiss, action: .dismissResult)
            )
        }
        switch result {
        case .timeoutUnknown:
            // A second press of the fob's panic button would be a new press, not a retry, so it is left to the user.
            if input.lastAttemptedKind == .panicPress {
                return failure(HomeText.panicNotConfirmed, HomeText.panicNotConfirmedDetail, retry: false)
            }
            return failure(HomeText.couldntReachTheCar, HomeText.mayNotHaveReceivedIt, retry: canTryAgain(input))
        case .authenticationFailed:
            return failure(HomeText.couldntConfirmItsYou, nil, retry: canTryAgain(input))
        case .authenticationUnavailable:
            return failure(HomeText.setUpAPasscode, HomeText.noPasscodeSetUp, retry: false)
        case .refused(let reason, let kind):
            // These two are whole on their own, so they are the title.
            if reason == .busy || (reason == .notParked && kind == .trunkRelease) {
                return failure(reason.message(for: kind), nil, retry: false)
            }
            return failure(HomeText.didntWork(kind), reason.message(for: kind), retry: false)
        case .faultAborted(let fault):
            return failure(Message(fault.headline), fault.message, retry: false)
        case .relay(let error):
            // The relay row already explains these.
            if input.connection.isRelayBlocked { return nil }
            // By now the relay is back. A panic press is still left to the user.
            if error.isAboutConnection {
                return failure(HomeText.didntSend, nil, retry: input.lastAttemptedKind != .panicPress && canTryAgain(input))
            }
            var row = failure(HomeText.didntSend, error.message, retry: false)
            if error == .noSigningKey { row.accessory = .button(HomeText.openSettings, action: .openSettings) }
            return row
        }
    }

    /// Whether Try Again would do anything. It sends the command again, which the car may not allow any more, for example
    /// +5 min once the run has ended. While the relay can't be reached it asks for news instead.
    private static func canTryAgain(_ input: Input) -> Bool {
        guard let kind = input.lastAttemptedKind, !input.connection.isRelayBlocked else { return true }
        return VehicleAvailability.evaluate(
            kind, snapshot: input.status?.latestSnapshot, connection: input.connection, phase: input.phase,
            lastFault: input.lastFault, runTotalMinutes: input.runTotalMinutes
        ).isAvailable
    }

    /// A button that asks the relay for news, or a spinner while it does.
    private static func refreshButton(_ title: Message, _ action: HomeAction, _ input: Input) -> HomeRow.Accessory {
        input.isRefreshing ? .refreshing(title) : .button(title, action: action)
    }

    private static func relayRow(_ input: Input) -> HomeRow {
        let presentation = input.connection.presentation(now: input.now)
        let accessory: HomeRow.Accessory = switch presentation.action {
        case .retry?: refreshButton(HomeText.retry, .refresh, input)
        case .openSettings?: .button(HomeText.openSettings, action: .openSettings)
        case nil: .none
        }
        return HomeRow(
            id: .state, kind: .relay, icon: presentation.label.symbolName, tint: .neutral,
            title: Message(presentation.label.title),
            // The card still shows what the car said then.
            subtitle: input.status?.lastSeen.map { .text(HomeText.lastHeard($0, now: input.now)) },
            accessory: accessory
        )
    }

    private static func offlineRow(_ lastSeen: Date?, _ input: Input) -> HomeRow {
        HomeRow(
            id: .state, kind: .offline, icon: "clock.arrow.circlepath", tint: .neutral,
            title: lastSeen.map { HomeText.lastHeard($0, now: input.now) } ?? HomeText.notCheckedInYet,
            subtitle: lastSeen.map { .text(HomeText.showingDataFrom($0)) },
            accessory: refreshButton(HomeText.refresh, .refresh, input)
        )
    }

    /// Run time with a "+5 min" button, or what is left under the limit. The icon only labels, so it is grey. The button is
    /// blue because it is tapped.
    private static func extendRow(_ input: Input) -> HomeRow {
        let total = input.runTotalMinutes
        let room = total.map(RunSettings.extendMinutes(totalMinutes:)) ?? RunSettings.extendStepMinutes
        let atLimit = room == 0
        // At the limit the dimmed button keeps its usual words, because "+0 min" says nothing.
        let step = atLimit ? RunSettings.extendStepMinutes : room
        let length = input.knowsRunLength ? total : nil
        let subtitle: Message? = atLimit ? HomeText.atTheRunLimit : length.map { HomeText.runSetFor(minutes: Int($0.rounded())) }
        return HomeRow(
            id: .state, kind: .extendRun, icon: "timer", tint: .neutral, title: HomeText.runTime,
            subtitle: subtitle.map { .text($0) },
            accessory: .button(Message(LiveActivityCopy.addTime(step)), action: .extendRun(minutes: step)),
            disabledReason: input.phase.isBusy ? DisabledReason.busy : atLimit ? HomeText.atTheRunLimit : nil
        )
    }

    // MARK: Start blocked

    /// Why Start is blocked, when the car itself is fine to show on the card. The connection rows and driving
    /// explain themselves, so they get no row of their own.
    private static func blockRow(_ input: Input, _ snapshot: Snapshot?) -> HomeRow? {
        // A car that moves without the key explains itself, also one that reports it is asleep.
        if VehicleAvailability.isMovingWithoutKey(snapshot) { return nil }
        // Idle, because the row stays while a command runs.
        guard case .disabled(let reason) = VehicleAvailability.evaluate(
            .start, snapshot: snapshot, connection: input.connection, phase: .idle, lastFault: input.lastFault
        ) else { return nil }
        // The slot is a placeholder: `rows` moves the row to the place slot when the state slot is taken.
        switch reason {
        case .needsRepair:
            return HomeRow(
                id: .state, kind: .needsRepair, icon: "wrench.and.screwdriver", tint: .warning, title: HomeText.needsRepairTitle,
                subtitle: .text(HomeText.needsRepairDetail)
            )
        case .hibernating:
            return HomeRow(
                id: .state, kind: .asleep, icon: "moon.zzz", tint: .neutral, title: HomeText.carIsAsleep,
                subtitle: .text(HomeText.sleepingToSaveBattery)
            )
        case .startPaused(let endsAt, _):
            guard endsAt > input.now else { return nil }
            let countdown = HomeRow.TitleCountdown(prefix: HomeText.startAvailableIn, endsAt: endsAt)
            return HomeRow(
                id: .state, kind: .cooldown, icon: "timer", tint: .neutral, title: Message(countdown.text(now: input.now)),
                titleCountdown: countdown, subtitle: .text(HomeText.engineDidntStart)
            )
        case .batteryTooLow:
            return HomeRow(
                id: .state, kind: .batteryLow, icon: "battery.25percent", tint: .warning, title: HomeText.batteryTooLowToStartTitle,
                subtitle: .text(HomeText.voltsNeeded(BatteryStatus.lockoutClearThreshold))
            )
        case .fuelTooLow:
            return HomeRow(id: .state, kind: .fuelLow, icon: "fuelpump", tint: .warning, title: HomeText.fuelTooLowToStartTitle)
        // These have a row of their own, or never block Start.
        case .relay, .busy, .statusUnknown, .movingWithoutKey, .notParked, .runLimit, .otaUnsafe:
            return nil
        }
    }

    // MARK: Place slot

    private static func placeRow(_ input: Input, _ snapshot: Snapshot?) -> HomeRow? {
        guard let snapshot else { return nil }
        switch snapshot.location {
        case .parkedFix(let fix):
            // "Parked" and "2 hours ago" while the address is looked up, so the row doesn't show coordinates for a moment.
            let isLookingUp = input.address == nil && !input.addressLookupFailed
            return HomeRow(
                id: .place, kind: .place, icon: "mappin", tint: .neutral,
                title: placeTitle(input.address, fix.coordinate, fallback: isLookingUp ? HomeText.parkedTitle : nil),
                subtitle: .elapsed(isLookingUp ? .bare : .parked, since: fix.observedAt),
                accessory: .directions(walkingMinutes: input.walkingMinutes)
            )
        case .staleGarageFix(let fix):
            return HomeRow(
                id: .place, kind: .place, icon: "mappin", tint: .neutral,
                title: placeTitle(input.address, fix.coordinate, fallback: Message(LocationCopy.lastKnownLocation)),
                subtitle: .elapsed(.lastFix, since: fix.observedAt), accessory: .directions(walkingMinutes: input.walkingMinutes)
            )
        case .movingHidden:
            if VehicleAvailability.isMovingWithoutKey(snapshot), let departure = input.departure {
                let title: Message
                if let address = departure.address {
                    title = HomeText.left(address)
                } else {
                    title = HomeText.leftItsSpot
                }
                return HomeRow(
                    id: .place, kind: .departure, icon: "mappin.and.ellipse", tint: .neutral, title: title,
                    subtitle: .elapsed(.bare, since: departure.at)
                )
            }
            return HomeRow(
                id: .place, kind: .locationHidden, icon: "location.slash", tint: .neutral,
                title: HomeText.locationHidden, subtitle: .text(HomeText.shownAgainOnceParked)
            )
        case .unknown:
            let message = LocationCopy.unavailable
            return HomeRow(
                id: .place, kind: .locationUnknown, icon: "mappin.slash", tint: .neutral,
                title: Message(message.title), subtitle: message.detail.map { .text(Message($0)) }
            )
        }
    }

    /// The address, or the fallback, or the coordinates with latitude as the title and longitude as its detail.
    private static func placeTitle(_ address: String?, _ coordinate: Coordinate, fallback: Message?) -> Message {
        if let address { return Message(address) }
        if let fallback { return fallback }
        let parts = Formatting.coordinateParts(coordinate)
        return Message(parts.latitude, detail: parts.longitude)
    }
}
