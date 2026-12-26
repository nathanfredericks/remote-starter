import Foundation

/// What became of the last button pressed on the Lock Screen. Panic and Trunk change nothing the car reports, so without
/// this a press looks like it did nothing, and a second Panic press turns the alarm off again.
public struct GlancePress: Sendable, Hashable, Codable {
    public enum Status: String, Sendable, Hashable, Codable, CaseIterable {
        case sending, done, failed
        /// The car never answered, so the command may have worked.
        case unconfirmed
    }

    public var kind: VehicleCommand.Kind
    public var status: Status
    public var at: Date

    public init(kind: VehicleCommand.Kind, status: Status, at: Date) {
        self.kind = kind
        self.status = status
        self.at = at
    }

    /// When the button goes back to its usual look.
    public var expiresAt: Date {
        switch status {
        case .sending: at.addingTimeInterval(45)
        case .done: at.addingTimeInterval(5)
        case .failed, .unconfirmed: at.addingTimeInterval(60)
        }
    }
}

/// The little the Lock Screen needs to know about the car: a small, saveable summary of a `DeviceStatus`.
/// It carries no location, because the Lock Screen is visible to anyone.
public struct GlanceState: Sendable, Hashable, Codable {
    public var lockState: LockState
    /// `Snapshot.lockIsFromPress`. nil in a state saved before it existed.
    public var lockIsFromPress: Bool?
    public var vehicleState: VehicleState
    /// A whole percent, so everything that shows or judges it agrees. The car reports halves.
    public var fuelPercent: Double?
    public var rangeKm: Int?
    public var batteryVolts: Double?
    public var batteryIsLow: Bool
    public var cabinC: Double?
    /// Open doors and trunk. nil when the car can't tell.
    public var doors: DoorSet?
    /// Start is blocked by the battery, the fuel level or a latched fault.
    public var startIsBlocked: Bool
    /// A tow or a theft, without saying where. nil before the first status.
    public var isMovingWithoutKey: Bool?
    /// When the car last reported. nil before the first status.
    public var seenAt: Date?
    public var isOnline: Bool
    /// The last button pressed, while its result still shows.
    public var press: GlancePress?

    /// A reading older than this is shown dimmed, as is anything from a car that is offline.
    public static let freshWindow: TimeInterval = 2 * 60 * 60
    /// Cranking takes seconds, so an older report of it means an update was missed.
    public static let crankingWindow: TimeInterval = 2 * 60

    public init(
        lockState: LockState = .unknown, lockIsFromPress: Bool = false, vehicleState: VehicleState = .parked, fuelPercent: Double? = nil, rangeKm: Int? = nil,
        batteryVolts: Double? = nil, batteryIsLow: Bool = false, cabinC: Double? = nil, doors: DoorSet? = nil,
        startIsBlocked: Bool = false, isMovingWithoutKey: Bool? = nil, seenAt: Date? = nil, isOnline: Bool = false
    ) {
        self.lockState = lockState
        self.lockIsFromPress = lockIsFromPress
        self.vehicleState = vehicleState
        self.fuelPercent = fuelPercent
        self.rangeKm = rangeKm
        self.batteryVolts = batteryVolts
        self.batteryIsLow = batteryIsLow
        self.cabinC = cabinC
        self.doors = doors
        self.startIsBlocked = startIsBlocked
        self.isMovingWithoutKey = isMovingWithoutKey
        self.seenAt = seenAt
        self.isOnline = isOnline
    }

    /// Nothing has been loaded yet.
    public static let unknown = GlanceState()

    public init(status: DeviceStatus) {
        guard let snapshot = status.latestSnapshot else {
            self = .unknown
            seenAt = status.lastSeen
            isOnline = status.online
            return
        }
        self.init(
            lockState: snapshot.lockState, lockIsFromPress: snapshot.lockIsFromPress, vehicleState: snapshot.vehicleState, fuelPercent: snapshot.fuel?.percent.rounded(),
            rangeKm: snapshot.rangeKm, batteryVolts: snapshot.batteryVolts, batteryIsLow: snapshot.batteryStatus != .good,
            cabinC: snapshot.cabin?.temperatureC, doors: snapshot.doors,
            startIsBlocked: VehicleAvailability.startBlock(in: snapshot, lastFault: nil) != nil,
            isMovingWithoutKey: VehicleAvailability.isMovingWithoutKey(snapshot),
            seenAt: status.lastSeen, isOnline: status.online
        )
    }

    /// `status` on top of what was `known`. A relay that restarted has no reading until the car speaks again, so until
    /// then the last one stays, as old as it was. The last button pressed always stays.
    init(status: DeviceStatus, over known: GlanceState?) {
        if status.latestSnapshot == nil, let known {
            self = known
            isOnline = status.online
        } else {
            self.init(status: status)
            press = known?.press
        }
    }

    public var isLoaded: Bool { seenAt != nil }

    /// The lock state as the car itself reported it.
    public var reportedLockState: LockState { lockIsFromPress == true ? .unknown : lockState }

    public func isFresh(at now: Date = .now) -> Bool {
        guard isOnline, let seenAt else { return false }
        return now.timeIntervalSince(seenAt) <= Self.freshWindow
    }

    /// When the remote run ends. nil when the engine isn't running remotely, or the run is over by `now` and the car hasn't said so yet.
    public func runEnd(at now: Date = .now) -> Date? {
        guard case .remoteRunning(let endsAt) = vehicleState, endsAt > now else { return nil }
        return endsAt
    }

    /// Cranking, by a report recent enough to believe.
    public func isCranking(at now: Date = .now) -> Bool {
        guard case .cranking = vehicleState, let seenAt else { return false }
        return now.timeIntervalSince(seenAt) <= Self.crankingWindow
    }

    /// Cranking, or running remotely with time left.
    public func isEngineActive(at now: Date = .now) -> Bool { isCranking(at: now) || runEnd(at: now) != nil }

    /// How the last press of `kind` is going, until it expires.
    public func pressStatus(of kind: VehicleCommand.Kind, at now: Date = .now) -> GlancePress.Status? {
        guard let press, press.kind == kind, now < press.expiresAt else { return nil }
        return press.status
    }

    /// The command a tap on `spot` sends right now: Start becomes Stop while the engine is on.
    public func command(for spot: CarSpot, at now: Date = .now) -> VehicleCommand.Kind? {
        if spot == .start, isEngineActive(at: now) { return .stop }
        return spot.command
    }

    /// Whether the app would refuse `kind` right now, as `VehicleAvailability.evaluate` decides it. Worked out again here
    /// because the widgets are drawn ahead of time: a run can be over by the clock before the car says so.
    func isBlocked(_ kind: VehicleCommand.Kind, at now: Date) -> Bool {
        if vehicleState.isHibernating { return true }
        let isMoving = vehicleState.isDriving || isMovingWithoutKey == true
        return switch kind {
        case .start: startIsBlocked || isMoving
        case .trunkRelease: isEngineActive(at: now) || isMoving
        default: false
        }
    }
}

extension GlanceState {
    /// The run, from the first crank to its end. nil without one.
    public func runLabel(at now: Date = .now) -> SymbolLabel? {
        if isCranking(at: now) { return SymbolLabel(GlanceCopy.starting, symbolName: "power") }
        if runEnd(at: now) != nil { return SymbolLabel(GlanceCopy.running, symbolName: "engine.combustion.fill") }
        return nil
    }

    /// The title of the status layout: the run first, then an open door, then the lock state.
    public func headline(at now: Date = .now) -> SymbolLabel {
        guard isLoaded else { return SymbolLabel(GlanceCopy.noStatus, symbolName: "car.fill") }
        if let run = runLabel(at: now) { return run }
        if vehicleState.isDriving { return SymbolLabel(GlanceCopy.driving, symbolName: "car.fill") }
        return openLabel(at: now) ?? lockLabel(at: now)
    }

    /// A door or the trunk that is open now. A locked car isn't secure while one is.
    private func openLabel(at now: Date) -> SymbolLabel? {
        guard isFresh(at: now), let doors, !doors.isEmpty else { return nil }
        let onlyTrunk = doors == .trunk
        return SymbolLabel(onlyTrunk ? GlanceCopy.trunkOpen : GlanceCopy.doorOpen, symbolName: onlyTrunk ? "car.side.rear.open" : "car.top.door.front.left.open")
    }

    /// The lock state, in the past tense once the reading is old.
    public func lockLabel(at now: Date = .now) -> SymbolLabel {
        if lockIsFromPress == true {
            let isLocked = lockState == .locked
            return SymbolLabel(isLocked ? GlanceCopy.lockedByApp : GlanceCopy.unlockedByApp, symbolName: isLocked ? "lock" : "lock.open")
        }
        let label = lockState.label
        guard !isFresh(at: now) else { return label }
        return switch lockState {
        case .locked: SymbolLabel(GlanceCopy.wasLocked, symbolName: label.symbolName)
        case .unlocked: SymbolLabel(GlanceCopy.wasUnlocked, symbolName: label.symbolName)
        case .unknown: label
        }
    }

    /// How old the reading is, shown only when it isn't fresh.
    public func ageText(at now: Date = .now) -> String? {
        guard isLoaded, !isFresh(at: now) else { return nil }
        return GlanceCopy.oldReading(seenAt, now: now)
    }

    /// The line can't be dimmed, so an old reading says "Was 62%".
    private func lineReading(_ value: String?, at now: Date) -> String {
        guard let value else { return GlanceCopy.noReading }
        return isFresh(at: now) ? value : GlanceCopy.oldValue(value)
    }

    /// The single label above the clock.
    public func line(_ line: CarLine, at now: Date = .now) -> SymbolLabel {
        switch line {
        case .lockState:
            // An open door comes first, as in the headline.
            return isLoaded ? openLabel(at: now) ?? lockLabel(at: now) : LockState.unknown.label
        case .fuel:
            let text = lineReading(fuelPercent.map(Formatting.percent), at: now)
            return SymbolLabel(text, symbolName: CarSpot.fuel.symbolName)
        case .range:
            let text = lineReading(rangeKm.map(Formatting.kilometres), at: now)
            return SymbolLabel(text, symbolName: CarSpot.range.symbolName)
        }
    }
}
