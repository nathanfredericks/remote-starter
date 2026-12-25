#if DEBUG
import Foundation

/// A stand-in for the relay and the car. It follows the intended firmware behaviour:
/// a self-test and listen phase before cranking, one crank attempt, a run time of 1 to 30 minutes counted from when the engine
/// catches that can be extended up to 30 in all, a cooldown, key fob presses (lock, unlock, trunk and panic) and OTA refusals.
/// Pass `timeScale` above 1 (and any `Clock`) to run fast in tests and the scenario player.
public actor MockVehicleService: VehicleService {
    public struct Timings: Sendable {
        /// Self-tests and listen checks between accepting a start and the starter turning (10 to 15 s on the car).
        public var preCrank = 12.0
        public var crankCap = 5.0
        public var successfulCrank = 1.5
        /// The longest a run can last in all, counted from when the engine is confirmed running.
        public var runCap = 30.0 * 60
        public var cooldown = 60.0
        public var challengeDelay = 0.4
        public var carDelay = 1.2
        public var otaStep = 0.8
        public var otaRestart = 3.0
        public var otaUpload = 1.5
        /// Coolant when the engine starts, in degrees Celsius.
        public var startCoolantC = 8.0
        /// How fast the coolant rises while the engine runs, in degrees per minute.
        public var coolantRisePerMinute = 6.0
        public var coolantMaxC = 90.0
        /// `WarmupReady` fires when the coolant reaches this.
        public var warmupC = 55.0
        /// How often a running engine publishes fresh telemetry, in seconds.
        public var runTelemetryInterval = 60.0

        public init() {}
    }

    public enum CrankBehaviour: Sendable, Hashable {
        case succeeds
        case alwaysFails
    }

    public enum OtaBehaviour: Sendable, Hashable {
        case succeeds
        case rollsBack
    }

    /// Kilometres of range per percent of fuel in the tank.
    public static let rangeKmPerFuelPercent = 6.6

    /// The mock car's lists are never kept.
    public nonisolated var cacheScope: String? { nil }

    /// The mock car has no setup and no connection.
    public nonisolated func forgetOldSetup() {}

    // MARK: State

    public let timings: Timings
    private var timeScale: Double
    private var paused = false
    private let initialFirmwareVersion: FirmwareVersion
    private let clock: any Clock<Duration>
    private let nowProvider: @Sendable () -> Date
    private let hub = EventHub()

    private var snapshot: Snapshot
    private var connection: ConnectionState = .connected
    private var lastSeen: Date
    private var firmwareVersion: FirmwareVersion
    private var crankBehaviour: CrankBehaviour = .succeeds
    private var otaBehaviour: OtaBehaviour = .succeeds
    private var refusalOverride: RefusalReason?
    private var faultOverride: FaultCode?
    private var timeoutOverride = false
    private var sentCommands: [VehicleCommand] = []
    private var runTask: Task<Void, Never>?
    private var otaTask: Task<Void, Never>?
    private var uploaded: [FirmwareManifest] = []
    private var maintenanceRecord: Maintenance
    /// The length of the current run in virtual seconds, from the moment the engine is confirmed running. Extensions add to it, up to `runCap`.
    private var runTotalSeconds = 0.0
    private var cabinStartC = 0.0
    private var storedTrips: [Trip]
    private var storedRefuels: [Refuel]
    private let storedRuns: [IdleSession]
    /// The gauge reading the tank's history starts from.
    private let tankOpening: FuelReading
    private var additions: [UUID: UUID] = [:]
    private var runID: UInt64 = 100
    private var storedPrices: [FuelPrice]
    private var storedSettings = AppSettings.default
    private var savedSettingsCount = 0
    private let fuelLoad: FuelLoadBehavior

    public init(
        initial: Snapshot = Snapshot(),
        firmwareVersion: FirmwareVersion = FirmwareVersion(1, 2, 0),
        maintenance: Maintenance = Maintenance(lastOilChangeKm: 44_000),
        timings: Timings = Timings(),
        timeScale: Double = 1,
        clock: any Clock<Duration> = ContinuousClock(),
        now: @escaping @Sendable () -> Date = { Date() },
        fuelLoad: FuelLoadBehavior = .normal
    ) {
        self.fuelLoad = fuelLoad
        self.snapshot = initial
        self.maintenanceRecord = maintenance
        self.firmwareVersion = firmwareVersion
        self.initialFirmwareVersion = firmwareVersion
        self.timings = timings
        self.timeScale = max(timeScale, 0.001)
        self.clock = clock
        self.nowProvider = now
        self.lastSeen = now()
        let moment = now()
        let isNewCar = fuelLoad == .opening
        self.storedTrips = isNewCar ? [] : MockFuelData.trips(now: moment)
        self.storedRefuels = isNewCar ? [] : MockFuelData.refuels(now: moment)
        self.storedRuns = isNewCar ? [] : MockFuelData.idleSessions(now: moment)
        self.tankOpening = isNewCar
            ? initial.fuel ?? FuelReading(percent: 50, observedAt: moment)
            : FuelReading(percent: 25, observedAt: moment.addingTimeInterval(-34 * 86_400))
        if fuelLoad == .uncertain { storedRefuels.append(MockFuelData.refuelWithoutLitres(now: moment)) }
        for index in storedRefuels.indices { storedRefuels[index].relayID = UInt64(index + 1) }
        // Trips older than a year are from before the car said how it measured them.
        let firstMeasured = moment.addingTimeInterval(-365 * 86_400)
        for index in storedTrips.indices {
            storedTrips[index].relayID = UInt32(index + 1)
            storedTrips[index].distanceQuality = storedTrips[index].start < firstMeasured ? .legacy
                : (index + 1).isMultiple(of: 5) ? .estimated : .odometer
            storedTrips[index].inventoryCostCAD = storedTrips[index].costCAD
            storedTrips[index].averageCentsPerLitre = storedTrips[index].centsPerLitre
        }
        if fuelLoad == .uncertain {
            storedTrips[0].distanceQuality = .incomplete
            storedTrips[1].distanceQuality = .unavailable
            storedTrips[1].distanceKm = 0
        }
        self.storedPrices = MockFuelData.prices(now: moment)
    }

    // MARK: VehicleService

    public func status() async throws -> DeviceStatus {
        try throwIfBlocked()
        let online = connection == .connected
        return DeviceStatus(online: online, lastSeen: online ? nowProvider() : lastSeen, latestSnapshot: snapshot, firmwareVersion: firmwareVersion)
    }

    public func send(_ command: VehicleCommand) async throws -> CommandResult {
        try throwIfBlocked()
        sentCommands.append(command)
        try await pause(timings.challengeDelay)
        hub.yield(.waitingForCar)
        try await pause(timings.carDelay)
        if timeoutOverride || connection != .connected || snapshot.vehicleState.isHibernating {
            throw RelayError.timeoutUnknown
        }
        let outcome = execute(command)
        return CommandResult(outcome: outcome, snapshot: snapshot)
    }

    public nonisolated func events() -> AsyncStream<VehicleEvent> {
        hub.stream()
    }

    public func uploadFirmware(data: Data, manifest: FirmwareManifest) async throws {
        try throwIfBlocked()
        hub.yield(.firmware(.uploadingToRelay))
        try await pause(timings.otaUpload)
        uploaded.append(manifest)
    }

    public func maintenance() async throws -> Maintenance {
        try throwIfBlocked()
        try await pause(0.3)
        return maintenanceRecord
    }

    public func logOilChange(odometerKm: Int, intervalKm: Int?) async throws -> Maintenance {
        try throwIfBlocked()
        try await pause(0.6)
        maintenanceRecord.lastOilChangeKm = odometerKm
        if let intervalKm { maintenanceRecord.oilIntervalKm = intervalKm }
        return maintenanceRecord
    }

    /// Screenshot launches ask for a request that never answers or one that fails.
    private func applyFuelLoadBehavior() async throws {
        switch fuelLoad {
        case .normal, .opening, .uncertain: break
        case .loading: try await Task.sleep(for: .seconds(3600))
        case .failed: throw RelayError.unreachable
        }
    }

    public func distanceHistory() async throws -> [DistanceSample] {
        try throwIfBlocked()
        try await pause(0.2)
        return storedTrips.compactMap { trip in
            guard let id = trip.relayID, let quality = trip.distanceQuality else { return nil }
            return DistanceSample(id: id, start: trip.start, metres: Int((trip.distanceKm * 1000).rounded()), quality: quality)
        }
    }

    public func trips(in interval: DateInterval) async throws -> [Trip] {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        try await pause(0.2)
        return storedTrips.filter { interval.contains($0.start) }.sorted { $0.start < $1.start }
    }

    public func refuels() async throws -> [Refuel] {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        try await pause(0.2)
        return storedRefuels.sorted { $0.date < $1.date }
    }

    /// Worked out on every request, so an added, corrected or deleted fill-up changes every balance after it, as on the relay.
    private var tank: MockTank {
        MockTank(opening: tankOpening, centsPerLitre: MockFuelData.homePrice, trips: storedTrips, runs: storedRuns,
                 refuels: storedRefuels, gauge: snapshot.fuel)
    }

    public func fuelInventory() async throws -> FuelInventory {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        let tank = tank
        let average = tank.centsPerLitre
        var active: IdleSession?
        if case .remoteRunning = snapshot.vehicleState {
            let elapsed = runClockSeconds > 0 ? runClockSeconds : (runTotalSeconds == 0 ? 332 : 0)
            // The car first says how much fuel a run used after a minute.
            let fuel: Double? = elapsed < timings.runTelemetryInterval ? nil : elapsed * 0.16 / 332
            var cost: Decimal?
            if let fuel, let average { cost = FuelCost.cad(litres: fuel, centsPerLitre: average) }
            active = IdleSession(id: runID, start: nowProvider().addingTimeInterval(-elapsed),
                duration: elapsed, fuelUsedL: fuel, coveragePct: 100, outcome: .running,
                costCAD: cost, averageCentsPerLitre: average)
        }
        return FuelInventory(litres: tank.litres, valueCAD: tank.value, averageCentsPerLitre: average,
                             currentCentsPerLitre: 159.9, confidence: tank.confidence, active: active,
                             tankLitres: MockTank.tankLitres)
    }

    public func idleSessions() async throws -> [IdleSession] {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        return storedRuns
    }

    public func fuelHistory() async throws -> [FuelHistoryEntry] {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        return tank.history.reversed()
    }

    public func addRefuel(date: Date, actualLitres: Double?, actualTotal: Decimal?, requestID: UUID) async throws -> Refuel {
        try throwIfBlocked()
        if let existing = storedRefuels.first(where: { $0.id == additions[requestID] }) { return existing }
        guard let litres = actualLitres ?? actualTotal.map({ NSDecimalNumber(decimal: $0).doubleValue / 1.599 }),
              litres > 0 else { throw RelayError.rejected }
        let fill = Refuel(relayID: UInt64(storedRefuels.count + 1), date: date, pctBefore: 0, pctAfter: 0,
            estimatedLitres: litres, priceZone: .zone(1), centsPerLitre: 159.9,
            actualLitres: actualLitres, actualTotalCAD: actualTotal)
        storedRefuels.append(fill)
        additions[requestID] = fill.id
        return fill
    }

    public func deleteRefuel(_ refuel: Refuel) async throws {
        try throwIfBlocked()
        storedRefuels.removeAll { $0.id == refuel.id }
    }

    public func updateRefuel(_ refuel: Refuel, actualLitres: Double?, actualTotal: Decimal?) async throws -> Refuel {
        try throwIfBlocked()
        try await pause(0.3)
        guard let index = storedRefuels.firstIndex(where: { $0.id == refuel.id }) else { throw RelayError.rejected }
        storedRefuels[index].actualLitres = actualLitres
        storedRefuels[index].actualTotalCAD = actualTotal
        return storedRefuels[index]
    }

    public func fuelPrices() async throws -> [FuelPrice] {
        try throwIfBlocked()
        try await applyFuelLoadBehavior()
        return storedPrices
    }

    public func settings() async throws -> AppSettings {
        try throwIfBlocked()
        return storedSettings
    }

    public func saveSettings(_ settings: AppSettings) async throws {
        try throwIfBlocked()
        storedSettings = settings
        savedSettingsCount += 1
    }

    public func registerPushToken(_ token: Data, kind: PushTokenKind) async throws {
        try throwIfBlocked()
    }

    // MARK: Scripting hooks

    /// Replaces the car's snapshot and stops any running sequence. The scenario player uses this.
    public func inject(snapshot newSnapshot: Snapshot) {
        runTask?.cancel()
        runTask = nil
        snapshot = newSnapshot
        touch()
        hub.yield(.telemetry(snapshot))
    }

    /// Pushes an alert with the current snapshot.
    public func emit(alert: AlertEvent) {
        touch()
        hub.yield(.alert(alert, snapshot, raisedAt: nil))
    }

    public func setConnection(_ state: ConnectionState) {
        if case .connected = connection { lastSeen = nowProvider() }
        connection = state
        hub.yield(.connection(state))
    }

    /// Makes every command refuse with `reason`, until set back to nil.
    public func setRefusalOverride(_ reason: RefusalReason?) { refusalOverride = reason }
    /// Makes the next commands end in a fault abort, until set back to nil.
    public func setFaultOverride(_ fault: FaultCode?) { faultOverride = fault }
    /// The firmware latches a hardware fault: the snapshot reports `needsRepair` and every start is refused with
    /// `faultLatched`. Only the bench clears it on the car, so nothing here does.
    public func latchFault() {
        guard !snapshot.needsRepair else { return }
        snapshot.needsRepair = true
        publish()
    }
    /// Makes every command end in `timeoutUnknown`.
    public func setTimeoutUnknown(_ enabled: Bool) { timeoutOverride = enabled }
    public func setCrankBehaviour(_ behaviour: CrankBehaviour) { crankBehaviour = behaviour }
    public func setOtaBehaviour(_ behaviour: OtaBehaviour) { otaBehaviour = behaviour }


    // MARK: Scenario player hooks

    /// Changes the speed of every timer, including those already running.
    public func setTimeScale(_ scale: Double) { timeScale = max(scale, 0.001) }
    /// Freezes the car's timers (crank, run countdown, cooldown) until resumed.
    public func setPaused(_ isPaused: Bool) { paused = isPaused }

    /// Cancels every running sequence, clears all overrides and puts the car in `snapshot`, connected.
    public func resetScripting(snapshot newSnapshot: Snapshot) {
        runTask?.cancel(); runTask = nil
        otaTask?.cancel(); otaTask = nil
        refusalOverride = nil
        faultOverride = nil
        timeoutOverride = false
        crankBehaviour = .succeeds
        otaBehaviour = .succeeds
        paused = false
        firmwareVersion = initialFirmwareVersion
        sentCommands = []
        uploaded = []
        connection = .connected
        snapshot = newSnapshot
        touch()
        hub.yield(.connection(.connected))
        hub.yield(.telemetry(snapshot))
    }

    /// Changes the snapshot in place without stopping any running sequence.
    public func modifySnapshot(_ transform: @Sendable (inout Snapshot) -> Void) {
        transform(&snapshot)
        publish()
    }

    /// A key is inserted, turned to RUN and the brake pressed while the remote start runs:
    /// the car hands over to the driver without the engine stopping.
    public func simulateKeyTakeover() {
        guard snapshot.vehicleState.isEngineActive else { return }
        runTask?.cancel(); runTask = nil
        snapshot.vehicleState = .drivingHidden
        snapshot.batteryVolts = 14.1
        publish()
    }

    /// The brake is pressed. Any brake press ends the remote run. With the key already in RUN the engine keeps running and the car
    /// hands over to the driver; without it the engine stops, the car parks (no cooldown) and raises `UnauthorizedBrakeAbort`.
    public func simulateBrake(withKey: Bool) {
        guard snapshot.vehicleState.isEngineActive else { return }
        if withKey {
            simulateKeyTakeover()
        } else {
            runTask?.cancel(); runTask = nil
            snapshot.vehicleState = .parked
            normalise()
            hub.yield(.alert(.fault(.unauthorizedBrakeAbort), snapshot, raisedAt: nil))
        }
    }

    /// The key is inserted in OFF and the brake pressed: the outputs drop, the engine stalls and the car parks.
    public func simulateBotchedTakeover() {
        guard snapshot.vehicleState.isEngineActive else { return }
        runTask?.cancel(); runTask = nil
        snapshot.vehicleState = .parked
        snapshot.batteryVolts = 12.6
        publish()
    }

    /// The engine stalls mid-run. The firmware drops the relays, returns to Parked (no cooldown, no second crank)
    /// and raises the `MidRunStall` alert (rstart-core ignition.rs).
    public func simulateStall() {
        guard snapshot.vehicleState.isEngineActive else { return }
        runTask?.cancel(); runTask = nil
        snapshot.vehicleState = .parked
        normalise()
        // One event carries both the alert and the parked snapshot, so the store can tell a stall from a stop.
        hub.yield(.alert(.fault(.midRunStall), snapshot, raisedAt: nil))
    }

    /// The driver drives away. The location is hidden while the car moves.
    public func simulateDrive(to destination: Coordinate? = nil) {
        runTask?.cancel(); runTask = nil
        snapshot.vehicleState = .drivingHidden
        snapshot.location = .movingHidden
        snapshot.batteryVolts = 14.1
        publish()
    }

    /// The fuel level changes, and the range with it. Below 10 % the car refuses to start, and a run in
    /// progress is cut off with `LowFuelCutoff`.
    public func simulateFuel(percent: Double) {
        snapshot.fuel = FuelReading(percent: percent, observedAt: nowProvider())
        snapshot.rangeKm = Int((percent * Self.rangeKmPerFuelPercent).rounded())
        if percent < FuelReading.startMinimum, snapshot.vehicleState.isEngineActive {
            runTask?.cancel(); runTask = nil
            snapshot.vehicleState = .parked
            normalise()
            hub.yield(.alert(.fault(.lowFuelCutoff), snapshot, raisedAt: nil))
        } else {
            publish()
        }
    }

    /// The fuel drops to `percent` (8 % by default), low enough to block a remote start.
    public func simulateLowFuel(percent: Double = 8) {
        simulateFuel(percent: percent)
    }

    /// The car parks and takes one GPS fix at `coordinate`. The trip adds a few kilometres to the odometer.
    public func simulatePark(at coordinate: Coordinate) {
        runTask?.cancel(); runTask = nil
        snapshot.vehicleState = .parked
        if snapshot.location == .movingHidden {
            let trip = 12
            snapshot.odometerKm = snapshot.odometerKm.map { $0 + trip }
            snapshot.rangeKm = snapshot.rangeKm.map { max($0 - trip, 0) }
        }
        snapshot.batteryVolts = 12.6
        snapshot.location = .parkedFix(Fix(coordinate: coordinate, accuracyMeters: 8, observedAt: nowProvider()))
        publish()
    }

    /// GPS is lost (an underground garage). The last fix becomes a stale garage fix.
    public func simulateGPSLoss() {
        if let fix = snapshot.location.fix {
            snapshot.location = .staleGarageFix(fix)
        } else {
            snapshot.location = .unknown
        }
        publish()
    }

    /// The settled battery voltage changes. Like the firmware's guardian it warns below 12.15 V, locks starting out
    /// below 11.85 V and hibernates below 11.6 V. A lockout holds until the battery is above 12.4 V. The warning flag
    /// is only set outside the lockout tiers. The firmware's 30 minute settle is not modelled: the reading applies at once.
    public func simulateBattery(volts: Double) {
        snapshot.batteryVolts = volts
        if volts < 11.6 {
            runTask?.cancel(); runTask = nil
            snapshot.vehicleState = .hibernating
            snapshot.startLockout = true
            snapshot.lowBatteryWarning = false
            publish()
            hub.yield(.alert(.lowBatteryWarning(volts: volts), snapshot, raisedAt: nil))
        } else if volts < BatteryStatus.criticalThreshold {
            if snapshot.vehicleState.isParked { snapshot.vehicleState = .lowBatteryLockout }
            snapshot.startLockout = true
            snapshot.lowBatteryWarning = false
            publish()
            hub.yield(.alert(.lowBatteryWarning(volts: volts), snapshot, raisedAt: nil))
        } else if snapshot.startLockout, volts <= BatteryStatus.lockoutClearThreshold {
            // Still locked out: the battery has not recovered enough to clear it.
            snapshot.lowBatteryWarning = false
            publish()
        } else if volts < BatteryStatus.lowThreshold {
            snapshot.lowBatteryWarning = true
            publish()
            hub.yield(.alert(.lowBatteryWarning(volts: volts), snapshot, raisedAt: nil))
        } else {
            snapshot.lowBatteryWarning = false
            snapshot.startLockout = false
            if case .lowBatteryLockout = snapshot.vehicleState { snapshot.vehicleState = .parked }
            publish()
        }
    }

    /// A key start with the engine above 400 RPM: the alternator recovers the battery and ends the lockout.
    public func simulateKeyStartRecovery() {
        snapshot.batteryVolts = 13.8
        snapshot.lowBatteryWarning = false
        snapshot.startLockout = false
        if case .lowBatteryLockout = snapshot.vehicleState { snapshot.vehicleState = .parked }
        publish()
    }

    /// Sets the offline queue wrap flag that the car reports after a blackout.
    public func setHistoryGap(_ gap: Bool) {
        snapshot.historyGap = gap
        publish()
    }

    // MARK: Inspection (tests)

    public func currentSnapshot() -> Snapshot { snapshot }
    public func commandLog() -> [VehicleCommand] { sentCommands }
    public func uploadedFirmware() -> [FirmwareManifest] { uploaded }
    public func installedVersion() -> FirmwareVersion { firmwareVersion }
    /// The settings last saved to the "relay", and how many saves there were.
    public func savedSettings() -> (settings: AppSettings, count: Int) { (storedSettings, savedSettingsCount) }

    // MARK: Firmware behaviour

    private func throwIfBlocked() throws {
        switch connection {
        case .unreachable: throw RelayError.unreachable
        case .unauthorized: throw RelayError.unauthorized
        case .deviceNotFound: throw RelayError.deviceNotFound
        case .invalidConfiguration: throw RelayError.invalidConfiguration
        default: break
        }
    }

    private func execute(_ command: VehicleCommand) -> CommandOutcome {
        if command.kind == .requestStatus {
            touch()
            hub.yield(.telemetry(snapshot))
            return .confirmed
        }
        if let faultOverride {
            if faultOverride.isLatching { latchFault() }
            return .faultAborted(faultOverride)
        }
        if let refusalOverride { return .refused(refusalOverride) }

        switch command {
        case .start(let runMinutes): return start(runMinutes: runMinutes)
        case .stop:
            if snapshot.vehicleState.isDriving { return .refused(.alreadyDriving) }
            stopEngine()
            return .confirmed
        // Lock, unlock and panic are presses of the fob and work in every state, a remote run and driving included.
        case .lock:
            snapshot.lockState = .locked
        case .unlock:
            snapshot.lockState = .unlocked
        case .panicPress:
            // One press of the panic button. The module cannot tell whether the alarm sounds, so nothing is kept.
            break
        case .trunkRelease:
            // Only parked with the engine off: no start under way, no run, no key driving, and not moving.
            if snapshot.vehicleState.isEngineActive || snapshot.vehicleState.isDriving || snapshot.location == .movingHidden {
                return .refused(.notParked)
            }
        case .otaBegin(let manifest):
            return beginOta(manifest)
        case .otaAbort:
            otaTask?.cancel()
            otaTask = nil
        case .extendRun(let minutes):
            return extendRun(minutes: minutes)
        case .enableBleOta:
            // The firmware only refuses this while the car is driven; it has no state check.
            if snapshot.vehicleState.isDriving { return .refused(.alreadyDriving) }
        case .requestStatus:
            break
        }
        publish()
        return .confirmed
    }

    private func start(runMinutes: Int) -> CommandOutcome {
        if !RunSettings.minutesRange.contains(runMinutes) { return .refused(.invalidArgument) }
        if snapshot.needsRepair { return .refused(.faultLatched) }
        switch snapshot.vehicleState {
        case .drivingHidden: return .refused(.alreadyDriving)
        case .cranking, .remoteRunning: return .refused(.alreadyRemoteRunning)
        case .lowBatteryLockout: return .refused(.lowBatteryLockout)
        case .faultCooldown: return .refused(.cooldownActive)
        case .hibernating: return .refused(.lowBatteryLockout)
        case .parked: break
        }
        // From the lockout flag only, never from the live voltage, as the firmware does.
        if snapshot.startLockout { return .refused(.lowBatteryLockout) }
        guard let fuel = snapshot.fuel else { return .refused(.fuelUnknown) }
        if fuel.percent < FuelReading.startMinimum { return .refused(.lowFuelLockout) }
        runID += 1
        runTotalSeconds = Double(runMinutes) * 60 * runScale
        snapshot.vehicleState = .cranking
        publish()
        runTask?.cancel()
        runTask = Task { await runStartSequence() }
        return .confirmed
    }

    private func runStartSequence() async {
        do {
            // Self-tests and listen checks come before the first START request.
            try await pause(timings.preCrank)
            // One crank attempt. A failed one ends the start with its fault and the cooldown.
            let succeeds = crankBehaviour == .succeeds
            try await pause(succeeds ? timings.successfulCrank : timings.crankCap)
            if succeeds {
                try await runEngine()
                return
            }
            let fault = FaultCode.crankFailedNoRpm
            snapshot.vehicleState = .faultCooldown(endsAt: wallDate(after: timings.cooldown))
            publish()
            hub.yield(.alert(.fault(fault), snapshot, raisedAt: nil))
            try await pause(timings.cooldown)
            snapshot.vehicleState = .parked
            publish()
        } catch {
            // Cancelled by Stop or inject.
        }
    }

    /// Adds time to the run. The whole run never goes past `runCap`, so an extension that doesn't fit is trimmed,
    /// and one that doesn't fit at all is refused.
    private func extendRun(minutes: Int) -> CommandOutcome {
        guard RunSettings.minutesRange.contains(minutes) else { return .refused(.invalidArgument) }
        if snapshot.vehicleState.isDriving { return .refused(.alreadyDriving) }
        guard case .remoteRunning = snapshot.vehicleState else { return .refused(.notRunning) }
        let room = timings.runCap - runTotalSeconds
        guard room > 0.5 else { return .refused(.runLimitReached) }
        runTotalSeconds += min(Double(minutes) * 60 * runScale, room)
        let remaining = max(runTotalSeconds - runClockSeconds, 0)
        snapshot.vehicleState = .remoteRunning(endsAt: wallDate(after: remaining))
        publish()
        return .confirmed
    }

    /// Tests lengthen `runCap` to keep a run from ending. Run minutes scale with it, so 30 minutes is always the whole cap.
    private var runScale: Double { timings.runCap / (Double(RunSettings.maxMinutes) * 60) }

    /// Virtual seconds the engine has run in the current run.
    private var runClockSeconds = 0.0

    private func runEngine() async throws {
        runClockSeconds = 0
        cabinStartC = snapshot.cabin?.temperatureC ?? 0
        var remaining: Double { max(runTotalSeconds - runClockSeconds, 0) }
        snapshot.vehicleState = .remoteRunning(endsAt: wallDate(after: remaining))
        snapshot.coolantC = Int(timings.startCoolantC.rounded())
        publish()

        // Coolant rises steadily. WarmupReady fires once, when it crosses the target.
        let rate = timings.coolantRisePerMinute / 60
        let warmupAt = rate > 0 && timings.startCoolantC < timings.warmupC ? (timings.warmupC - timings.startCoolantC) / rate : nil
        var warmupFired = false
        var runTime = 0.0
        var nextPublish = timings.runTelemetryInterval
        while runTime < runTotalSeconds {
            var target = min(nextPublish, runTotalSeconds)
            if let warmupAt, !warmupFired, warmupAt > runTime, warmupAt < target { target = warmupAt }
            // Sleep in short slices, so an extension that lands mid-sleep moves the end.
            let sliceEnd = target
            while runTime < sliceEnd, runTime < runTotalSeconds {
                let step = min(sliceEnd - runTime, 5)
                try await pause(step)
                runTime += step
                runClockSeconds = runTime
            }
            if runTime < sliceEnd { continue }
            runTime = sliceEnd
            runClockSeconds = runTime
            if var cabin = snapshot.cabin {
                cabin.temperatureC = min(cabinStartC + runTime / 60 * 0.9, 21)
                cabin.observedAt = nowProvider()
                snapshot.cabin = cabin
            }
            snapshot.coolantC = Int(min(timings.startCoolantC + rate * runTime, timings.coolantMaxC).rounded())
            if let warmupAt, !warmupFired, runTime >= warmupAt {
                warmupFired = true
                snapshot.coolantC = Int(timings.warmupC.rounded())
                touch()
                hub.yield(.alert(.warmupReady(coolantC: Int(timings.warmupC.rounded())), snapshot, raisedAt: nil))
            } else if runTime >= nextPublish {
                publish()
            }
            if runTime >= nextPublish { nextPublish += timings.runTelemetryInterval }
        }
        snapshot.vehicleState = .parked
        publish()
        hub.yield(.alert(.remoteStartExpired, snapshot, raisedAt: nil))
    }

    private func stopEngine() {
        // The run task also holds the cooldown timer, so Stop during a cooldown ends it, as on the car.
        runTask?.cancel()
        runTask = nil
        if snapshot.vehicleState.isEngineActive {
            snapshot.vehicleState = .parked
        } else if case .faultCooldown = snapshot.vehicleState {
            snapshot.vehicleState = .parked
        }
        publish()
    }

    private func beginOta(_ manifest: FirmwareManifest) -> CommandOutcome {
        if !snapshot.vehicleState.isParked || snapshot.batteryVolts < BatteryStatus.otaMinimum { return .refused(.otaUnsafeState) }
        // The firmware answers an empty image with the downgrade refusal too.
        if manifest.version <= firmwareVersion || manifest.sizeBytes == 0 { return .refused(.otaDowngradeRejected) }
        otaTask?.cancel()
        otaTask = Task { await runOta(manifest) }
        return .confirmed
    }

    private func runOta(_ manifest: FirmwareManifest) async {
        do {
            for percent in stride(from: 0, through: 100, by: 10) {
                hub.yield(.firmware(.carDownloading(percent: percent)))
                try await pause(timings.otaStep)
            }
            hub.yield(.firmware(.restarting))
            try await pause(timings.otaRestart)
            switch otaBehaviour {
            case .succeeds:
                firmwareVersion = manifest.version
                hub.yield(.firmware(.completed(manifest.version)))
                hub.yield(.alert(.otaCompleted(version: manifest.version), snapshot, raisedAt: nil))
            case .rollsBack:
                hub.yield(.firmware(.rolledBack(to: firmwareVersion)))
                hub.yield(.alert(.fault(.otaRolledBack), snapshot, raisedAt: nil))
            }
        } catch {
            // Aborted.
        }
        otaTask = nil
    }

    // MARK: Helpers

    /// The coolant reading only exists while the engine runs remotely.
    private func normalise() {
        if case .remoteRunning = snapshot.vehicleState { return }
        snapshot.coolantC = nil
    }

    private func publish() {
        normalise()
        touch()
        hub.yield(.telemetry(snapshot))
    }

    private func touch() {
        lastSeen = nowProvider()
    }

    /// Sleeps for `seconds` of virtual time. Sleeps in short slices so the time scale can change
    /// and `setPaused(_:)` can freeze the countdown while a sleep is in flight.
    private func pause(_ seconds: Double) async throws {
        var remaining = seconds
        while remaining > 0 {
            try Task.checkCancellation()
            if paused {
                try await clock.sleep(for: .milliseconds(50))
                continue
            }
            let scale = timeScale
            let slice = min(remaining, 0.1 * scale)
            try await clock.sleep(for: .seconds(slice / scale))
            remaining -= slice
        }
    }

    /// A wall clock date for a virtual delay, so countdowns on screen match the scaled clock.
    private func wallDate(after seconds: Double) -> Date {
        nowProvider().addingTimeInterval(seconds / timeScale)
    }
}
#endif
