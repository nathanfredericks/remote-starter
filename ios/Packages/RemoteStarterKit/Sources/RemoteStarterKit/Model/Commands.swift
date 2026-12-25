import Foundation

/// Mirrors `rstart_proto::Command`.
public enum VehicleCommand: Sendable, Hashable {
    /// Starts the engine for `runMinutes` (1 through 30).
    case start(runMinutes: Int = RunSettings.defaultMinutes)
    case stop, lock, unlock, requestStatus
    case panicPress, trunkRelease
    /// Adds time to a remote run. The whole run never goes beyond 30 minutes from the start.
    case extendRun(minutes: Int)
    case otaBegin(FirmwareManifest)
    case otaAbort
    /// Opens the car's 5 minute Bluetooth update window, for the Mac update tool.
    case enableBleOta

    public enum Kind: String, Sendable, Hashable, Codable, CaseIterable {
        case start, stop, lock, unlock, requestStatus
        case panicPress, trunkRelease
        case otaBegin, otaAbort
        case extendRun, enableBleOta
    }

    public var kind: Kind {
        switch self {
        case .start: .start
        case .stop: .stop
        case .lock: .lock
        case .unlock: .unlock
        case .requestStatus: .requestStatus
        case .panicPress: .panicPress
        case .trunkRelease: .trunkRelease
        case .otaBegin: .otaBegin
        case .otaAbort: .otaAbort
        case .extendRun: .extendRun
        case .enableBleOta: .enableBleOta
        }
    }

    /// Commands that need a Face ID (or passcode) check before they are sent.
    public var requiresAuthentication: Bool { kind.requiresAuthentication }
}

extension VehicleCommand.Kind {
    public var requiresAuthentication: Bool {
        switch self {
        case .unlock, .start, .trunkRelease, .enableBleOta: true
        default: false
        }
    }

    /// Commands that need Face ID when they come from outside the app on a locked phone: the ones the app asks it for,
    /// and Panic, so a pocket can't set off the alarm.
    public var needsUnlockedPhone: Bool { requiresAuthentication || self == .panicPress }
}

/// Mirrors `rstart_proto::RefusalReason`. The raw value is the relay's JSON string.
public enum RefusalReason: String, Sendable, Hashable, Codable, CaseIterable {
    case brakePressed = "BrakePressed"
    case alreadyDriving = "AlreadyDriving"
    case alreadyRemoteRunning = "AlreadyRemoteRunning"
    case lowBatteryLockout = "LowBatteryLockout"
    case cooldownActive = "CooldownActive"
    case replayOrStaleCounter = "ReplayOrStaleCounter"
    case expiredOrUnknownNonce = "ExpiredOrUnknownNonce"
    case invalidSignature = "InvalidSignature"
    case otaUnsafeState = "OtaUnsafeState"
    case otaDowngradeRejected = "OtaDowngradeRejected"
    case lowFuelLockout = "LowFuelLockout"
    case runLimitReached = "RunLimitReached"
    case notParked = "NotParked"
    case invalidArgument = "InvalidArgument"
    case notRunning = "NotRunning"
    case carAwake = "CarAwake"
    case faultLatched = "FaultLatched"
    /// The car is still working through earlier fob presses. `Busy` on the wire.
    case busy = "Busy"
    /// No fuel reading has been taken since the module was installed. Starts stay off until the car is driven once.
    case fuelUnknown = "FuelUnknown"
    /// A reason this version of the app doesn't know. The relay mapping falls back to this.
    case unknown = "Unknown"
}

/// Mirrors `rstart_proto::FaultCode`. The raw value is the relay's JSON string.
public enum FaultCode: String, Sendable, Hashable, Codable, CaseIterable {
    case unauthorizedBrakeAbort = "UnauthorizedBrakeAbort"
    case midRunStall = "MidRunStall"
    case crankFailedNoRpm = "CrankFailedNoRpm"
    case expanderBusFault = "ExpanderBusFault"
    case canBusFault = "CanBusFault"
    case otaVerifyFailed = "OtaVerifyFailed"
    case otaRolledBack = "OtaRolledBack"
    case lowFuelCutoff = "LowFuelCutoff"
    case startStuck = "StartStuck"
    case startSenseFault = "StartSenseFault"
    case failSafeSelfTestFailed = "FailSafeSelfTestFailed"
    case engineStillRunning = "EngineStillRunning"
    case brakeSenseFault = "BrakeSenseFault"
    /// Not a hardware fault: an accepted start was abandoned because the car was awake.
    case startAbandonedCarAwake = "StartAbandonedCarAwake"
    /// A fault this version of the app doesn't know. The relay mapping falls back to this. Not latching.
    case unknown = "Unknown"

    /// The faults the firmware latches. From then on it refuses every start with `faultLatched` until the bench clears
    /// it, and the snapshot reports `needsRepair`.
    public var isLatching: Bool {
        switch self {
        case .startStuck, .startSenseFault, .failSafeSelfTestFailed, .brakeSenseFault: true
        default: false
        }
    }
}

/// Mirrors `rstart_proto::CommandOutcome`.
public enum CommandOutcome: Sendable, Hashable {
    case confirmed
    case refused(RefusalReason)
    case faultAborted(FaultCode)
}

/// The relay's `CommandResponse`: an outcome and the snapshot taken after it.
public struct CommandResult: Sendable, Hashable {
    public var outcome: CommandOutcome
    public var snapshot: Snapshot

    public init(outcome: CommandOutcome, snapshot: Snapshot) {
        self.outcome = outcome
        self.snapshot = snapshot
    }
}

/// Mirrors `rstart_proto::AlertEvent`. The relay's alert JSON is read by the relay mapping, not by this type's
/// `Codable`, which is synthesized and only used to keep a value (for example in scenarios).
public enum AlertEvent: Sendable, Hashable, Codable {
    case fault(FaultCode)
    case lowBatteryWarning(volts: Double)
    case remoteStartExpired
    case otaCompleted(version: FirmwareVersion)
    /// The coolant reached the warm-up target. `WarmupReady` on the wire.
    case warmupReady(coolantC: Int)
    /// The car was parked. The details (source, last fix, fuel, odometer) reach the app through the trip and telemetry feeds.
    case parked
    /// The relay noticed a fill-up. The fill-up itself comes from the refuels feed.
    case refuelDetected
    /// An alert this version of the app doesn't know. The relay mapping falls back to this.
    case unknown
}

extension AlertEvent {
    /// An alert raised longer ago than this (replayed by the car after an outage) is logged but not shown or notified.
    public static let staleAge: TimeInterval = 10 * 60

}

/// Errors the relay layer can throw. Only `unreachable`, `unauthorized`, `deviceNotFound` and, for a status,
/// `invalidConfiguration` say anything about the connection; the others are about one request.
public enum RelayError: Error, Sendable, Hashable {
    /// No answer: a transport failure or a 5xx.
    case unreachable
    /// HTTP 401: the token is wrong.
    case unauthorized
    /// HTTP 404: the relay doesn't know this device id.
    case deviceNotFound
    /// The command went out but the car's answer never came, so it may or may not have run: HTTP 504, or a 5xx, an
    /// unreadable reply or a lost connection after the command was sent. Also for a change to a fill-up.
    case timeoutUnknown
    /// The relay address, token or device id in Settings is empty or malformed. Raised before any request.
    case invalidConfiguration
    /// This iPhone has no key to sign a command with. Raised before any request.
    case noSigningKey
    /// The relay refused the request as invalid: HTTP 400, or a fill-up it doesn't know (404 on the refuel edit).
    case rejected
    /// The relay answered with something the app can't read.
    case invalidResponse

    /// It says that the relay can't be used. The app shows that for as long as it lasts, so of a command that failed with
    /// it only one thing stays true: it wasn't sent.
    var isAboutConnection: Bool {
        switch self {
        case .unreachable, .unauthorized, .deviceNotFound: true
        case .timeoutUnknown, .invalidConfiguration, .noSigningKey, .rejected, .invalidResponse: false
        }
    }
}
