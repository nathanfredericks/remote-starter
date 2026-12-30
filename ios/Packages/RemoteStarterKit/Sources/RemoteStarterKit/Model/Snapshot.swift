import Foundation

/// A door position, as named by the firmware's `doors_ajar_mask` (`DRIVER`, `PASSENGER`, `REAR_LEFT`, `REAR_RIGHT`, `TRUNK_AJAR`).
public enum Door: Int, Sendable, Hashable, Codable, CaseIterable {
    case driverFront, passengerFront, driverRear, passengerRear, trunk
}

/// Open-door bitmask (`doors_ajar_mask`, five bits): bit 0 driver, 1 passenger, 2 rear left, 3 rear right, 4 trunk.
/// The car has no hood sensor.
public struct DoorSet: OptionSet, Sendable, Hashable, Codable {
    public let rawValue: UInt8

    public init(rawValue: UInt8) {
        self.rawValue = rawValue & 0b0001_1111
    }

    public static let driverFront = DoorSet(rawValue: 1 << 0)
    public static let passengerFront = DoorSet(rawValue: 1 << 1)
    public static let driverRear = DoorSet(rawValue: 1 << 2)
    public static let passengerRear = DoorSet(rawValue: 1 << 3)
    public static let trunk = DoorSet(rawValue: 1 << 4)

    public init(_ door: Door) {
        self.init(rawValue: 1 << UInt8(door.rawValue))
    }

    /// The open doors, in a stable order.
    public var openDoors: [Door] {
        Door.allCases.filter { contains(DoorSet($0)) }
    }
}

public struct FuelReading: Sendable, Hashable {
    /// The car refuses a remote start below this percent, and stops a run that falls below it (`low_fuel_threshold_x2`).
    public static let startMinimum = 10.0

    /// 0 through 100.
    public var percent: Double
    public var observedAt: Date

    public init(percent: Double, observedAt: Date) {
        self.percent = percent
        self.observedAt = observedAt
    }
}

public enum BatteryStatus: Sendable, Hashable, CaseIterable {
    case good, low, critical

    /// PROVISIONAL thresholds, in volts, for a parked car, matching the firmware's `vbat_hibernate_mv` and
    /// `vbat_critical_lockout_mv`. Each applies when the voltage is below it.
    ///
    /// Below the first the car gives one last notice, and about an hour later its module switches off.
    public static let hibernateThreshold = 12.2
    public static let criticalThreshold = 11.85
    /// Once locked out, starting stays off until the battery reaches this (`vbat_lockout_clear_mv`). It also wakes a
    /// module that has switched off.
    public static let lockoutClearThreshold = 12.4
    /// The car refuses a firmware update below this (`ota_min_vbat_mv`).
    public static let otaMinimum = 12.2
}

/// Mirrors `rstart_proto::TelemetrySnapshot`, with flags decoded into Bools and ages into dates.
public struct Snapshot: Sendable, Hashable {
    public var batteryVolts: Double
    /// nil when the fuel level is unknown (`FUEL_VALID` clear).
    public var fuel: FuelReading?
    /// nil when doors are not verified (`DOORS_VALID` clear).
    public var doors: DoorSet?
    public var lockState: LockState
    /// False when `lockState` is the last known value rather than a reading from this session, because the body bus
    /// is asleep. Carried, not shown.
    public var lockIsLive: Bool
    /// True when `lockState` is what the car's module last pressed on its fob. The car can't say if it still holds: another
    /// fob, the door switch or the key may have changed it since.
    public var lockIsFromPress: Bool
    public var vehicleState: VehicleState
    public var location: LocationReport
    public var historyGap: Bool
    public var lowBatteryWarning: Bool
    public var startLockout: Bool
    /// The firmware latched a hardware fault (`ValidityFlags2::FAULT_LATCHED`). It refuses every start with
    /// `faultLatched` until it is cleared at the bench. The snapshot carries no fault code.
    public var needsRepair: Bool
    /// Estimated driving range in kilometres. nil when unknown (`UNKNOWN_RANGE_KM`).
    public var rangeKm: Int?
    /// True when the range is the car's own estimate (`RANGE_ESTIMATED`), not a cluster reading.
    public var rangeEstimated: Bool
    /// Odometer in kilometres. nil when unknown (`UNKNOWN_ODOMETER_KM`).
    public var odometerKm: Int?
    /// Engine coolant in degrees Celsius. Only reported while the engine runs; nil otherwise.
    public var coolantC: Int?
    /// The cabin sensor's reading. nil when the car has none yet.
    public var cabin: CabinReading?

    public init(
        batteryVolts: Double = 12.6,
        fuel: FuelReading? = nil,
        doors: DoorSet? = nil,
        lockState: LockState = .locked,
        lockIsLive: Bool = true,
        lockIsFromPress: Bool = false,
        vehicleState: VehicleState = .parked,
        location: LocationReport = .unknown,
        historyGap: Bool = false,
        lowBatteryWarning: Bool = false,
        startLockout: Bool = false,
        needsRepair: Bool = false,
        rangeKm: Int? = nil,
        rangeEstimated: Bool = false,
        odometerKm: Int? = nil,
        coolantC: Int? = nil,
        cabin: CabinReading? = nil
    ) {
        self.batteryVolts = batteryVolts
        self.fuel = fuel
        self.doors = doors
        self.lockState = lockState
        self.lockIsLive = lockIsLive
        self.lockIsFromPress = lockIsFromPress
        self.vehicleState = vehicleState
        self.location = location
        self.historyGap = historyGap
        self.lowBatteryWarning = lowBatteryWarning
        self.startLockout = startLockout
        self.needsRepair = needsRepair
        self.rangeKm = rangeKm
        self.rangeEstimated = rangeEstimated
        self.odometerKm = odometerKm
        self.coolantC = coolantC
        self.cabin = cabin
    }

    /// The lock state as the car itself reported it.
    public var reportedLockState: LockState { lockIsFromPress ? .unknown : lockState }

    public var battery: Measurement<UnitElectricPotentialDifference> {
        Measurement(value: batteryVolts, unit: .volts)
    }

    public var batteryStatus: BatteryStatus {
        if batteryVolts < BatteryStatus.criticalThreshold { return .critical }
        if batteryVolts < BatteryStatus.hibernateThreshold || lowBatteryWarning { return .low }
        return .good
    }
}
