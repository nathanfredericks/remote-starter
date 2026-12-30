#if DEBUG
import Foundation

/// One named, static situation for previews, tests and screenshots. Dates are relative to `now`.
public enum PreviewFixture: Sendable, Hashable, Identifiable {
    // Parked
    case parkedLocked, parkedUnlocked, parkedLockUnknown, parkedLockPressed
    // Engine
    case starting
    case running
    /// Running with the engine warm.
    case runningWarm
    // Other vehicle states
    case drivingHidden, cooldown, lowBatteryLockout, hibernating
    /// The firmware latched a hardware fault: Start stays off until it is repaired.
    case needsRepair
    /// Moving without the key and no engine: a tow.
    case towed
    case fuelTooLow
    /// No status yet: the first load, before the relay has answered.
    case checking
    /// Parked with a very long street name, for the place row.
    case longAddress
    /// Running with the 30 minute limit already reached, so Extend is disabled.
    case runAtLimit
    // Connection
    case offline, unreachable, unauthorized, deviceNotFound, invalidConfiguration
    // Location
    case staleGarageFix, unknownLocation, geocodeFailure
    // Vitals
    case fuelUnknown, doorsOpen, doorsNotVerified
    case batteryGood, batteryLow, batteryCritical
    case historyGap
    // In flight
    case authenticating, sending, waitingForCar
    /// Lock in flight, waiting for the car.
    case locking
    // Results
    case timeoutUnknown, authenticationFailed
    /// Lock just succeeded.
    case doneLocked
    case refusal(RefusalReason)
    case fault(FaultCode)

    public var id: String { name }

    /// A stable name for previews and screenshot file names.
    public var name: String {
        switch self {
        case .parkedLocked: "parkedLocked"
        case .parkedUnlocked: "parkedUnlocked"
        case .parkedLockUnknown: "parkedLockUnknown"
        case .parkedLockPressed: "parkedLockPressed"
        case .starting: "starting"
        case .running: "running"
        case .runningWarm: "runningWarm"
        case .towed: "towed"
        case .fuelTooLow: "fuelTooLow"
        case .checking: "checking"
        case .longAddress: "longAddress"
        case .runAtLimit: "runAtLimit"
        case .locking: "locking"
        case .doneLocked: "doneLocked"
        case .drivingHidden: "drivingHidden"
        case .cooldown: "cooldown"
        case .lowBatteryLockout: "lowBatteryLockout"
        case .needsRepair: "needsRepair"
        case .hibernating: "hibernating"
        case .offline: "offline"
        case .unreachable: "unreachable"
        case .unauthorized: "unauthorized"
        case .deviceNotFound: "deviceNotFound"
        case .invalidConfiguration: "invalidConfiguration"
        case .staleGarageFix: "staleGarageFix"
        case .unknownLocation: "unknownLocation"
        case .geocodeFailure: "geocodeFailure"
        case .fuelUnknown: "fuelUnknown"
        case .doorsOpen: "doorsOpen"
        case .doorsNotVerified: "doorsNotVerified"
        case .batteryGood: "batteryGood"
        case .batteryLow: "batteryLow"
        case .batteryCritical: "batteryCritical"
        case .historyGap: "historyGap"
        case .authenticating: "authenticating"
        case .sending: "sending"
        case .waitingForCar: "waitingForCar"
        case .timeoutUnknown: "timeoutUnknown"
        case .authenticationFailed: "authenticationFailed"
        case .refusal(let reason): "refusal\(reason.rawValue)"
        case .fault(let code): "fault\(code.rawValue)"
        }
    }

    /// Every fixture, including one per refusal and one per fault.
    public static var allCases: [PreviewFixture] {
        let basics: [PreviewFixture] = [
            .parkedLocked, .parkedUnlocked, .parkedLockUnknown, .parkedLockPressed,
            .starting, .running, .runningWarm,
            .towed, .fuelTooLow, .checking, .longAddress, .runAtLimit, .locking, .doneLocked,
            .drivingHidden, .cooldown, .lowBatteryLockout, .needsRepair, .hibernating,
            .offline, .unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration,
            .staleGarageFix, .unknownLocation, .geocodeFailure,
            .fuelUnknown, .doorsOpen, .doorsNotVerified, .batteryGood, .batteryLow, .batteryCritical, .historyGap,
            .authenticating, .sending, .waitingForCar, .timeoutUnknown, .authenticationFailed,
        ]
        return basics + RefusalReason.allCases.map { .refusal($0) } + FaultCode.allCases.map { .fault($0) }
    }
}

public enum PreviewFixtures {
    /// Infinite Loop, Cupertino, California.
    public static let parkedCoordinate = Coordinate(latitude: 37.3318, longitude: -122.0312)
    public static let address = "1 Infinite Loop"
    public static let longAddress = "Dr. Alexandra Featherstonehaugh-Montgomery Memorial Parkway Extension, Halifax"

    public static func address(for fixture: PreviewFixture) -> String {
        fixture == .longAddress ? longAddress : address
    }

    public static func parkedFix(now: Date = .now, ageMinutes: Double = 120, accuracy: Double = 8) -> Fix {
        Fix(coordinate: parkedCoordinate, accuracyMeters: accuracy, observedAt: now.addingTimeInterval(-ageMinutes * 60))
    }

    /// A healthy parked car: locked, 62 % fuel, doors closed, 12.6 V, a parked fix two hours old.
    public static func baseSnapshot(now: Date = .now) -> Snapshot {
        Snapshot(
            batteryVolts: 12.6,
            fuel: FuelReading(percent: 62, observedAt: now.addingTimeInterval(-3 * 3600)),
            doors: [],
            lockState: .locked,
            vehicleState: .parked,
            location: .parkedFix(parkedFix(now: now)),
            rangeKm: 410,
            odometerKm: 48_213,
            cabin: CabinReading(temperatureC: -9.5, observedAt: now.addingTimeInterval(-4 * 60))
        )
    }

    public static func snapshot(for fixture: PreviewFixture, now: Date = .now) -> Snapshot {
        var s = baseSnapshot(now: now)
        switch fixture {
        case .parkedLocked, .unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration, .geocodeFailure,
             .authenticating, .sending, .waitingForCar, .timeoutUnknown, .authenticationFailed, .refusal, .fault, .batteryGood,
             .doneLocked, .checking, .longAddress:
            break
        case .locking: s.lockState = .unlocked
        case .parkedUnlocked: s.lockState = .unlocked
        case .parkedLockUnknown: s.lockState = .unknown
        case .parkedLockPressed: s.lockIsFromPress = true; s.doors = nil
        case .starting: s.vehicleState = .cranking
        case .running:
            s.vehicleState = .remoteRunning(endsAt: now.addingTimeInterval(24 * 60))
            s.batteryVolts = 13.9
            s.coolantC = 31
        case .runAtLimit:
            s.vehicleState = .remoteRunning(endsAt: now.addingTimeInterval(4 * 60))
            s.batteryVolts = 13.9
            s.coolantC = 62
        case .runningWarm:
            s.vehicleState = .remoteRunning(endsAt: now.addingTimeInterval(24 * 60 + 12))
            s.batteryVolts = 13.9
            s.coolantC = 62
        case .towed:
            s.location = .movingHidden
        case .fuelTooLow:
            s.fuel = FuelReading(percent: 8, observedAt: now.addingTimeInterval(-3 * 3600))
            s.rangeKm = 53
        case .drivingHidden: s.vehicleState = .drivingHidden; s.location = .movingHidden; s.batteryVolts = 14.1
        case .cooldown: s.vehicleState = .faultCooldown(endsAt: now.addingTimeInterval(45))
        case .lowBatteryLockout: s.vehicleState = .lowBatteryLockout; s.startLockout = true; s.lowBatteryWarning = true; s.batteryVolts = 11.6
        case .needsRepair: s.needsRepair = true
        case .hibernating: s.vehicleState = .hibernating; s.batteryVolts = 12.1; s.lowBatteryWarning = true
        case .offline: break
        case .staleGarageFix: s.location = .staleGarageFix(parkedFix(now: now, ageMinutes: 26 * 60, accuracy: 120))
        case .unknownLocation: s.location = .unknown
        case .fuelUnknown: s.fuel = nil
        case .doorsOpen: s.doors = [.driverFront, .trunk]
        case .doorsNotVerified: s.doors = nil
        case .batteryLow: s.batteryVolts = 12.0; s.lowBatteryWarning = true
        case .batteryCritical: s.batteryVolts = 11.5; s.lowBatteryWarning = true
        case .historyGap: s.historyGap = true
        }
        return s
    }

    public static func deviceStatus(for fixture: PreviewFixture, now: Date = .now) -> DeviceStatus {
        let snapshot = snapshot(for: fixture, now: now)
        switch fixture {
        case .offline:
            return DeviceStatus(online: false, lastSeen: now.addingTimeInterval(-12 * 60), latestSnapshot: snapshot, firmwareVersion: FirmwareVersion(1, 2, 0))
        default:
            return DeviceStatus(online: true, lastSeen: now.addingTimeInterval(-20), latestSnapshot: snapshot, firmwareVersion: FirmwareVersion(1, 2, 0))
        }
    }

    public static func connection(for fixture: PreviewFixture, now: Date = .now) -> ConnectionState {
        switch fixture {
        case .offline: .offline(lastSeen: now.addingTimeInterval(-12 * 60))
        case .unreachable: .unreachable
        case .unauthorized: .unauthorized
        case .deviceNotFound: .deviceNotFound
        case .invalidConfiguration: .invalidConfiguration
        default: .connected
        }
    }

    public static func phase(for fixture: PreviewFixture) -> CommandPhase {
        switch fixture {
        case .authenticating: .authenticating(.start)
        case .sending: .sending(.start)
        case .waitingForCar: .waitingForCar(.start)
        case .locking: .waitingForCar(.lock)
        default: .idle
        }
    }

    public static func lastResult(for fixture: PreviewFixture) -> CommandFeedback? {
        switch fixture {
        case .timeoutUnknown: .timeoutUnknown
        case .authenticationFailed: .authenticationFailed
        // The Firmware screen shows these two, never Home.
        case .refusal(.otaUnsafeState), .refusal(.otaDowngradeRejected): nil
        case .refusal(let reason): .refused(reason, .start)
        case .fault(let code): .faultAborted(code)
        default: nil
        }
    }

    public static func lastFault(for fixture: PreviewFixture) -> FaultCode? {
        switch fixture {
        case .cooldown: .crankFailedNoRpm
        case .fault(let code): code
        default: nil
        }
    }

    /// The fixture's success row, valid for the two seconds the store shows it.
    public static func completed(for fixture: PreviewFixture, now: Date = .now) -> CompletedCommand? {
        fixture == .doneLocked ? CompletedCommand(kind: .lock, expiresAt: now.addingTimeInterval(2)) : nil
    }

    public static func departure(for fixture: PreviewFixture, now: Date = .now) -> Departure? {
        switch fixture {
        case .towed: Departure(address: address, coordinate: parkedCoordinate, at: now.addingTimeInterval(-3 * 60))
        default: nil
        }
    }

    /// The run length the fixture is part way through. Running fixtures started a minute ago with 25 minutes set.
    public static func runTotalMinutes(for fixture: PreviewFixture) -> Double? {
        switch fixture {
        case .running, .runningWarm: 25
        case .runAtLimit: Double(RunSettings.maxMinutes)
        default: nil
        }
    }

    /// Cabin warm once the coolant is up, as after a `WarmupReady` alert.
    public static func cabinWarm(for fixture: PreviewFixture) -> Bool { fixture == .runningWarm }

    /// Sample activity rows across two days, for the Activity sheet previews.
    public static func activity(now: Date = .now) -> [ActivityEntry] {
        let minute: TimeInterval = 60
        return [
            ActivityEntries.engineStarted(at: now.addingTimeInterval(-24 * minute)),
            ActivityEntries.alert(.lowBatteryWarning(volts: 12.1), at: now.addingTimeInterval(-3 * 3600)),
            ActivityEntries.refused(.brakePressed, command: .start, at: now.addingTimeInterval(-5 * 3600)),
            ActivityEntries.confirmed(.unlock, at: now.addingTimeInterval(-8 * 3600)),
            ActivityEntries.confirmed(.lock, at: now.addingTimeInterval(-26 * 3600)),
            ActivityEntries.alert(.remoteStartExpired, at: now.addingTimeInterval(-30 * 3600)),
        ].compactMap { $0 }
    }
}

extension PreviewFixtures {
    /// Forty days of activity, several rows a day, so the Activity list scrolls through many sections.
    public static func longActivity(now: Date = .now) -> [ActivityEntry] {
        let hour: TimeInterval = 3600
        var entries: [ActivityEntry?] = []
        for day in 0..<40 {
            let base = TimeInterval(day) * 24 * hour
            entries.append(ActivityEntries.confirmed(.lock, at: now.addingTimeInterval(-base - 1 * hour)))
            entries.append(ActivityEntries.engineStarted(at: now.addingTimeInterval(-base - 5 * hour)))
            entries.append(ActivityEntries.confirmed(.unlock, at: now.addingTimeInterval(-base - 8 * hour)))
            if day % 3 == 0 { entries.append(ActivityEntries.alert(.lowBatteryWarning(volts: 12.1), at: now.addingTimeInterval(-base - 10 * hour))) }
        }
        return entries.compactMap { $0 }
    }
}

/// How the mock relay answers the trips, fill-ups and prices requests. Launch argument `-DebugFuelLoad`.
public enum FuelLoadBehavior: String, Sendable, Hashable {
    case normal
    /// Holds the request for an hour, so the loading spinner stays on screen.
    case loading
    /// Throws, so Trips and Fuel show their retry screens.
    case failed
    /// A car the relay has only just met: the tank's first gauge reading, and no trips, fill-ups or remote starts.
    case opening
    /// The last fill-up has no litres, so what the tank's fuel cost is unknown. The last two trips miss some or all of
    /// their distance.
    case uncertain
}

/// The oil change situations the Service sheet shows. The odometer is 48,213 km and the interval 8,000 km.
public enum PreviewMaintenance: String, Sendable, Hashable, CaseIterable {
    case normal, dueSoon, overdue, never, odometerUnknown

    public var record: Maintenance {
        switch self {
        case .normal, .odometerUnknown: Maintenance(lastOilChangeKm: 44_000)
        case .dueSoon: Maintenance(lastOilChangeKm: 40_900)
        case .overdue: Maintenance(lastOilChangeKm: 39_000)
        case .never: Maintenance(lastOilChangeKm: nil)
        }
    }
}

/// Builds a `VehicleStore` in a fixture's state, wired to mock services. Previews use this.
public enum PreviewStore {
    @MainActor
    public static func make(
        _ fixture: PreviewFixture = .parkedLocked,
        now: Date = .now,
        maintenance: PreviewMaintenance = .normal,
        activity: [ActivityEntry]? = nil,
        firmwareProgress: FirmwareProgress? = nil,
        firmwareOutcome: FirmwareOutcome? = nil,
        bleWindow: BleUpdateWindow? = nil,
        fuelLoad: FuelLoadBehavior = .normal
    ) -> VehicleStore {
        var snapshot = PreviewFixtures.snapshot(for: fixture, now: now)
        if maintenance == .odometerUnknown { snapshot.odometerKm = nil }
        let activityEntries = activity ?? PreviewFixtures.activity(now: now)
        let service = MockVehicleService(initial: snapshot, maintenance: maintenance.record, now: { now }, fuelLoad: fuelLoad)
        // The store reads the same frozen clock, so ages and expiries are deterministic.
        let store = VehicleStore(
            service: service,
            authenticator: MockAuthenticator(),
            weather: MockWeatherProvider(),
            geocoder: MockGeocoder(),
            walkingTime: MockWalkingTimeProvider(),
            liveActivity: RecordingLiveActivityController(),
            notifications: RecordingNotificationPoster(),
            activityLog: InMemoryActivityLog(activityEntries),
            stations: MockGasStationLookup(),
            now: { now },
            holdBackgroundTime: MockBackgroundTime.hold
        )
        let isGeocodeFailure = fixture == .geocodeFailure
        let isChecking = fixture == .checking
        let hasFix = snapshot.location.fix != nil
        store.applyPreview(
            status: isChecking ? nil : PreviewFixtures.deviceStatus(for: fixture, now: now),
            connection: PreviewFixtures.connection(for: fixture, now: now),
            phase: PreviewFixtures.phase(for: fixture),
            lastResult: PreviewFixtures.lastResult(for: fixture),
            lastFault: PreviewFixtures.lastFault(for: fixture),
            address: hasFix && !isGeocodeFailure && !isChecking ? PreviewFixtures.address(for: fixture) : nil,
            weather: hasFix && !isChecking ? MockWeatherProvider.snowy : nil,
            activity: activityEntries,
            firmwareProgress: firmwareProgress,
            completed: PreviewFixtures.completed(for: fixture, now: now),
            departure: PreviewFixtures.departure(for: fixture, now: now),
            cabinWarm: PreviewFixtures.cabinWarm(for: fixture),
            walkingMinutes: hasFix && !isChecking ? 6 : nil,
            runTotalMinutes: PreviewFixtures.runTotalMinutes(for: fixture),
            firmwareOutcome: firmwareOutcome,
            bleWindow: bleWindow,
            maintenance: maintenance.record
        )
        return store
    }
}
#endif
