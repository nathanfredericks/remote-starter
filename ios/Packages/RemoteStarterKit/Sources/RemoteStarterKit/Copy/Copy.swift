import Foundation

// MARK: - Refusals and faults

extension RefusalReason {
    /// The copy for a refusal. Pass the command that was refused so the trunk and the Bluetooth window get their own wording.
    public func message(for command: VehicleCommand.Kind? = nil) -> Message {
        switch self {
        case .brakePressed:
            Message(tr("Someone is pressing the brake. Start was cancelled."))
        case .alreadyDriving:
            // The fob presses never return this reason. The firmware still uses it for the Bluetooth update window.
            switch command {
            case .enableBleOta: Message(tr("The car is moving."))
            default: Message(tr("The car is being driven."))
            }
        case .alreadyRemoteRunning:
            Message(tr("The engine is already running."))
        case .lowBatteryLockout:
            Message(tr("The battery is too low to start."))
        case .cooldownActive:
            Message(tr("Wait a minute before trying again."))
        // The car has one code for the file's signature and this iPhone's.
        case .invalidSignature where command == .otaBegin:
            Message(FirmwareCopy.invalidSignature)
        case .replayOrStaleCounter, .expiredOrUnknownNonce, .invalidSignature:
            Message(tr("The car didn’t accept this phone’s signature. Try again. If it keeps happening, check the signing key in Settings."))
        case .otaUnsafeState:
            Message(tr("Park the car with a healthy battery first."))
        case .otaDowngradeRejected:
            Message(tr("This version isn’t newer than the one installed."))
        case .lowFuelLockout:
            Message(tr("The fuel is too low to start."))
        case .runLimitReached:
            Message(tr("The run is already at its \(RunSettings.maxMinutes) minute limit."))
        case .notParked:
            // The trunk answers this whenever the engine is on or a start is under way, so "parked" alone would mislead.
            switch command {
            case .trunkRelease: Message(tr("The trunk opens only when the car is parked with the engine off."))
            default: Message(tr("The car has to be parked first."))
            }
        case .invalidArgument:
            Message(tr("The car didn’t understand that request."))
        case .notRunning:
            Message(tr("The car isn’t running a remote start."))
        case .carAwake:
            Message(tr("The car is awake. Try again in a minute."))
        case .faultLatched:
            Message(tr("The car found a fault. Start stays off until it is repaired."))
        case .fuelUnknown:
            Message(tr("The car hasn’t reported its fuel level yet. Drive it once, then try again."))
        case .busy:
            Message(tr("The car is busy. Try again in a moment."))
        case .unknown:
            Message(tr("The car refused this. Update the app to see why."))
        }
    }

    public var message: Message { message() }
}

extension FaultCode {
    public var message: Message {
        switch self {
        case .unauthorizedBrakeAbort: Message(tr("Engine stopped: the brake was pressed."))
        case .midRunStall: Message(tr("The engine stalled and was turned off."))
        case .crankFailedNoRpm: Message(NotificationCopy.crankFailedBody)
        case .lowFuelCutoff: Message(tr("Engine stopped: fuel too low."))
        case .expanderBusFault:
            Message(tr("The car’s controller had a hardware problem and reset."))
        case .canBusFault:
            Message(NotificationCopy.canBusFaultBody)
        case .otaVerifyFailed: Message(tr("The update couldn’t be verified."))
        case .otaRolledBack: Message(tr("The update failed and the car rolled back."))
        case .startStuck, .startSenseFault, .failSafeSelfTestFailed, .brakeSenseFault:
            Message(tr("The car found a hardware fault. Start stays off until it is repaired."))
        case .engineStillRunning: Message(tr("The engine is still running. Unplug the OBD connector, then pull F1."))
        case .startAbandonedCarAwake: Message(tr("The car was awake, so the start was cancelled. Try again in a minute."))
        case .unknown: Message(tr("Update the app to see what it was."))
        }
    }

    /// Short headline for the activity log and notifications. `message` is the detail.
    public var headline: String {
        switch self {
        case .unauthorizedBrakeAbort: tr("Engine stopped")
        case .midRunStall: tr("Engine stalled")
        case .crankFailedNoRpm: tr("Car didn’t start")
        case .expanderBusFault: tr("Controller reset")
        case .canBusFault: tr("Engine computer silent")
        case .otaVerifyFailed: tr("Firmware update failed")
        case .otaRolledBack: tr("Firmware rolled back")
        case .lowFuelCutoff: tr("Fuel too low")
        case .startStuck, .startSenseFault, .failSafeSelfTestFailed, .brakeSenseFault: tr("Car fault")
        case .engineStillRunning: tr("Engine still running")
        case .startAbandonedCarAwake: tr("Start cancelled")
        case .unknown: tr("Car fault")
        }
    }
}

// MARK: - Alerts

extension AlertEvent {
    /// Title and detail for a notification or an activity row.
    public var message: Message {
        switch self {
        case .fault(let code): Message(code.headline, detail: code.message.title)
        case .lowBatteryWarning(let volts): Message(tr("Battery low"), detail: Formatting.volts(volts))
        case .remoteStartExpired: Message(tr("Run ended"), detail: tr("The run time was up"))
        case .otaCompleted(let version): Message(tr("Firmware updated"), detail: tr("Updated to \(version.description)"))
        case .warmupReady: Message(tr("Ready to go"), detail: tr("The engine is warm"))
        case .parked: Message(tr("Parked"), detail: tr("The car was parked."))
        case .refuelDetected: Message(tr("Fill-up detected"))
        case .unknown: Message(tr("Car alert"), detail: tr("Update the app to see what it was."))
        }
    }

    public var activityKind: ActivityKind {
        switch self {
        case .fault: .fault
        case .lowBatteryWarning: .lowBattery
        case .remoteStartExpired: .remoteStartExpired
        case .otaCompleted: .firmwareUpdated
        case .warmupReady: .warmupReady
        case .parked: .parked
        case .refuelDetected: .refuelDetected
        case .unknown: .otherAlert
        }
    }

    public var symbolName: String {
        switch self {
        case .fault: "exclamationmark.triangle"
        case .lowBatteryWarning: "minus.plus.batteryblock"
        case .remoteStartExpired: "timer"
        case .otaCompleted: "arrow.down.circle"
        case .warmupReady: "thermometer.sun"
        case .parked: "parkingsign"
        case .refuelDetected: "fuelpump"
        case .unknown: "bell"
        }
    }
}

// MARK: - Vehicle state

extension LockState {
    public var label: SymbolLabel {
        switch self {
        case .locked: SymbolLabel(tr("Locked"), symbolName: "lock.fill")
        case .unlocked: SymbolLabel(tr("Unlocked"), symbolName: "lock.open.fill")
        case .unknown: SymbolLabel(tr("Lock state unknown"), symbolName: "lock.slash")
        }
    }
}

extension BatteryStatus {
    public var label: SymbolLabel {
        switch self {
        case .good: SymbolLabel(tr("Good"), symbolName: "checkmark.circle")
        case .low: SymbolLabel(tr("Low"), symbolName: "exclamationmark.triangle")
        case .critical: SymbolLabel(tr("Critical"), symbolName: "exclamationmark.octagon")
        }
    }
}

// MARK: - Connection

public enum ConnectionAction: Sendable, Hashable {
    case retry
    case openSettings

    public var title: String {
        switch self {
        case .retry: tr("Retry")
        case .openSettings: tr("Open Settings")
        }
    }
}

public struct ConnectionPresentation: Sendable, Hashable {
    public var label: SymbolLabel
    public var action: ConnectionAction?
}

extension ConnectionState {
    public func presentation(now: Date = .now) -> ConnectionPresentation {
        switch self {
        case .loading:
            ConnectionPresentation(label: SymbolLabel(tr("Checking the connection"), symbolName: "arrow.trianglehead.2.clockwise.rotate.90"), action: nil)
        case .connected:
            ConnectionPresentation(label: SymbolLabel(tr("Connected"), symbolName: "checkmark.circle"), action: nil)
        case .offline(let lastSeen):
            if let lastSeen {
                ConnectionPresentation(label: SymbolLabel(HomeText.lastHeard(lastSeen, now: now).title, symbolName: "clock"), action: nil)
            } else {
                ConnectionPresentation(label: SymbolLabel(tr("The car hasn’t checked in yet"), symbolName: "clock"), action: nil)
            }
        case .unreachable:
            ConnectionPresentation(label: SymbolLabel(tr("Can’t reach your relay"), symbolName: "wifi.exclamationmark"), action: .retry)
        case .unauthorized:
            ConnectionPresentation(label: SymbolLabel(tr("Your relay rejected this app’s token"), symbolName: "key"), action: .openSettings)
        case .deviceNotFound:
            ConnectionPresentation(label: SymbolLabel(tr("Your relay doesn’t know this car"), symbolName: "questionmark.circle"), action: .openSettings)
        case .invalidConfiguration:
            ConnectionPresentation(label: SymbolLabel(tr("Check the relay settings"), symbolName: "gearshape"), action: .openSettings)
        }
    }

    /// Under "Couldn't load trips" and the like: what helps. With a wrong setup, trying again doesn't.
    public var loadFailureAdvice: String { setupAdvice ?? FuelCopy.checkConnection }

    /// What to change in Settings, or nil when the setup isn't known to be wrong.
    public var setupAdvice: String? {
        switch self {
        case .unauthorized: tr("Your relay rejected this app’s token. Check the token in Settings.")
        case .deviceNotFound: RelayError.deviceNotFound.message.title
        case .invalidConfiguration: tr("Check the relay address, token and device ID in Settings.")
        case .loading, .connected, .offline, .unreachable: nil
        }
    }
}

// MARK: - Commands

extension VehicleCommand.Kind {
    public var title: String {
        switch self {
        case .start: tr("Start")
        case .stop: tr("Stop")
        case .lock: tr("Lock")
        case .unlock: tr("Unlock")
        case .requestStatus: tr("Refresh status")
        case .panicPress: tr("Panic")
        case .trunkRelease: tr("Trunk")
        case .otaBegin: tr("Install")
        case .otaAbort: tr("Cancel")
        case .extendRun: tr("Extend")
        case .enableBleOta: tr("Allow update from Mac")
        }
    }

    /// The system symbol for the control.
    public var symbolName: String {
        switch self {
        case .start, .stop: "power"
        case .lock: "lock.fill"
        case .unlock: "lock.open.fill"
        case .requestStatus: "arrow.clockwise"
        case .panicPress: "speaker.wave.3.fill"
        case .trunkRelease: "car.side.rear.open"
        case .otaBegin: "arrow.down.circle"
        case .otaAbort: "xmark.circle"
        case .extendRun: "timer"
        case .enableBleOta: "laptopcomputer.and.arrow.down"
        }
    }

    /// The Face ID prompt reason.
    public var authenticationReason: String {
        switch self {
        case .unlock: tr("Unlock your car")
        case .start: tr("Start your car")
        case .trunkRelease: tr("Open the trunk")
        case .enableBleOta: tr("Allow a firmware update from your Mac")
        default: tr("Confirm it’s you")
        }
    }
}

extension BlockReason {
    /// The whole sentence, for a tap on a dimmed control and for a command from outside the app.
    public var message: Message {
        switch self {
        case .relay(let connection): DisabledReason.relay(connection)
        case .busy: DisabledReason.busy
        case .hibernating: DisabledReason.hibernating
        case .statusUnknown: DisabledReason.statusUnknown
        case .movingWithoutKey: DisabledReason.moving
        case .needsRepair: DisabledReason.startNeedsRepair
        case .startPaused(_, let lastFault): DisabledReason.startPaused(lastFault: lastFault)
        case .batteryTooLow: DisabledReason.startLocked
        case .fuelTooLow: DisabledReason.fuelTooLow
        case .notParked: RefusalReason.notParked.message(for: .trunkRelease)
        case .runLimit: DisabledReason.runLimit
        case .otaUnsafe: DisabledReason.otaUnsafe
        }
    }
}

/// The copy for `BlockReason` and for the other reasons a command can't be sent.
public enum DisabledReason {
    public static var hibernating: Message { Message(tr("The car is sleeping to save battery.")) }
    public static var busy: Message { Message(tr("Another command is in progress.")) }
    public static var statusUnknown: Message { Message(tr("Waiting for the car’s status.")) }
    public static var startLocked: Message { Message(tr("Start is locked."), detail: tr("The battery is low.")) }
    public static var startNeedsRepair: Message {
        Message(tr("Start is locked."), detail: tr("The car found a hardware fault. Start stays off until it is repaired."))
    }
    public static var otaUnsafe: Message { Message(tr("Park the car with a healthy battery first.")) }
    public static var fuelTooLow: Message { Message(tr("The fuel is too low to start.")) }
    public static var moving: Message { Message(tr("The car is moving.")) }
    public static var phoneLocked: Message { Message(tr("Unlock your iPhone and try again.")) }
    public static var runLimit: Message { Message(tr("The run is at its 30 minute limit.")) }

    public static func startPaused(lastFault: FaultCode?) -> Message {
        Message(tr("Start is paused."), detail: lastFault?.message.title)
    }

    public static func relay(_ connection: ConnectionState) -> Message {
        if case .loading = connection { return Message(tr("Checking the connection")) }
        return Message(connection.presentation().label.title)
    }
}

// MARK: - Results

extension CommandFeedback {
    public var message: Message {
        switch self {
        case .refused(let reason, let command): reason.message(for: command)
        case .faultAborted(let fault): fault.message
        case .timeoutUnknown: Message(tr("Couldn’t confirm. The car may not have received the command."))
        case .authenticationFailed: Message(tr("Couldn’t confirm it’s you. Try again."))
        case .authenticationUnavailable: Message(tr("Set up Face ID or a passcode on this iPhone to use this."))
        case .relay(let error): error.message
        }
    }
}

extension RelayError {
    public var message: Message {
        switch self {
        case .unreachable: Message(tr("Can’t reach your relay"))
        case .unauthorized: Message(tr("Your relay rejected this app’s token"))
        case .deviceNotFound: Message(tr("Your relay doesn’t know this car. Check the device ID in Settings."))
        case .timeoutUnknown: Message(tr("Couldn’t confirm. The car may not have received the command."))
        case .invalidConfiguration: Message(tr("Check the relay settings"))
        case .noSigningKey: Message(tr("This iPhone has no signing key. Create one in Settings."))
        case .rejected: Message(tr("Your relay refused this request."))
        case .invalidResponse: Message(tr("Your relay sent a reply this app can’t read."))
        }
    }
}

// MARK: - Home content

public enum LocationCopy {
    public static var lastKnownLocation: String { tr("Last known location") }
    public static var unavailable: Message { Message(tr("Location not available yet"), detail: tr("The car reports it after its next drive.")) }
    public static var directions: String { tr("Directions") }
}

public enum VitalsCopy {
    public static func openMessage(for door: Door) -> String {
        switch door {
        case .driverFront: tr("Driver’s door open")
        case .passengerFront: tr("Passenger’s door open")
        case .driverRear: tr("Rear driver’s door open")
        case .passengerRear: tr("Rear passenger’s door open")
        case .trunk: tr("Trunk open")
        }
    }
}

public enum ActivityCopy {
    public static var emptyTitle: String { tr("No activity yet") }
    public static var historyGap: String { tr("Some events were lost while the car was offline.") }
}

public enum FirmwareCopy {
    public static var versionUnknown: String { tr("Unknown") }
    public static var uploading: String { tr("Uploading to relay") }
    public static var waitingForCar: String { tr("Waiting for the car") }
    public static func downloading(percent: Int) -> String {
        tr("Car downloading \((Double(percent) / 100).formatted(.percent))")
    }
    /// While the percentage is unknown.
    public static var downloadingUnknown: String { tr("Car downloading") }
    public static var restarting: String { tr("Restarting") }
    public static func updated(to version: FirmwareVersion) -> String { tr("Updated to \(version.description)") }
    /// Without a version when the app doesn't know which one the car went back to.
    public static func rolledBack(to version: FirmwareVersion?) -> String {
        guard let version else { return tr("Update failed. The car rolled back to its old firmware.") }
        return tr("Update failed. The car rolled back to \(version.description).")
    }
    public static var notInstalled: String { tr("The update didn’t finish, so the car kept its old firmware. Try installing it again.") }
    public static var unconfirmed: String {
        tr("Couldn’t confirm the update. Wait a few minutes, then install it again. If the update worked, the car will say this version isn’t newer.")
    }
    public static var invalidSignature: String {
        tr("The car didn’t accept a signature. Check that the file is signed with your firmware key, and that the car has this iPhone’s signing key.")
    }

    public static func message(for progress: FirmwareProgress) -> String {
        switch progress {
        case .uploadingToRelay: uploading
        case .waitingForCar: waitingForCar
        case .carDownloading(let percent?): downloading(percent: percent)
        case .carDownloading(nil): downloadingUnknown
        case .restarting: restarting
        case .completed(let version): updated(to: version)
        case .rolledBack(let version): rolledBack(to: version)
        case .notInstalled: notInstalled
        }
    }
}

// MARK: - Live Activity

extension RunEndReason {
    public var title: String {
        switch self {
        case .expired: tr("Engine turned off")
        case .stopped: tr("Stopped")
        case .failedToStart: tr("Car didn’t start")
        case .stalled: tr("Engine stalled")
        case .drivingWithKey: tr("Now driving with the key")
        }
    }
}

extension RunEndReason {
    /// The second line under the title on a finished Live Activity.
    public var detail: String {
        switch self {
        case .expired: NotificationCopy.expiredBody
        case .stopped: tr("You turned the engine off.")
        // Any fault while cranking ends here, so the line can't name one.
        case .failedToStart: tr("Open the app to see why.")
        case .stalled: tr("The engine turned off on its own.")
        case .drivingWithKey: tr("The Run ended.")
        }
    }
}

/// Words on the Live Activity that aren't part of a run's state.
public enum LiveActivityCopy {
    /// What VoiceOver says for the Stop button: the visible word alone doesn't say what stops.
    public static var stopEngine: String { tr("Stop engine") }
    public static var timeLeft: String { tr("Time left") }
    /// The Extend button, here and on Home, for example "+5 min". The catalog turns "Add" into the plus sign, so VoiceOver has its own words.
    public static func addTime(_ minutes: Int) -> String { tr("Add \(Formatting.duration(minutes: minutes))") }
    public static func addTimeSpoken(_ minutes: Int) -> String { tr("Extend the run by \(Formatting.duration(minutes: minutes, width: .wide))") }
    public static var addingTime: String { tr("Adding time") }
    public static var couldntAddTime: String { tr("Couldn’t add time") }
    public static var engine: String { tr("Engine") }
    /// Once the content is out of date: the countdown is over, or the start was never confirmed.
    public static var stale: String { tr("No update from the car") }
    public static var staleDetail: String { tr("Open the app to check.") }
    public static var engineWarm: String { tr("Engine warm") }
    public static func engineTemperature(_ celsius: Int) -> String {
        Formatting.temperature(Measurement(value: Double(celsius), unit: UnitTemperature.celsius))
    }
}

extension RunActivityState {
    /// Title and detail for the Lock Screen. While running the detail is the word under the timer.
    public var message: Message {
        switch (phase, stopStatus) {
        case (.ended(let reason), _): Message(reason.title, detail: reason.detail)
        case (.starting, .none): Message(tr("Starting"))
        case (.running, .none):
            switch extendStatus {
            case .none: Message(tr("Running"), detail: tr("left"))
            case .adding: Message(LiveActivityCopy.addingTime, detail: tr("left"))
            case .failed: Message(LiveActivityCopy.couldntAddTime, detail: tr("left"), footnote: tr("Open the app to try again."))
            case .unconfirmed: Message(tr("Couldn’t confirm"), detail: tr("left"), footnote: tr("Open the app to check."))
            }
        case (.starting, .stopping): Message(tr("Stopping"))
        case (.running, .stopping): Message(tr("Stopping"), detail: tr("left"))
        case (.starting, .failed): Message(tr("Couldn’t stop"), footnote: tr("Open the app to try again."))
        case (.running, .failed): Message(tr("Couldn’t stop"), detail: tr("left"), footnote: tr("Open the app to try again."))
        case (.starting, .unconfirmed): Message(tr("Couldn’t confirm"), footnote: tr("Open the app to check."))
        case (.running, .unconfirmed): Message(tr("Couldn’t confirm"), detail: tr("left"), footnote: tr("Open the app to check."))
        }
    }
}

// MARK: - Catalog (for tests)

#if DEBUG
/// Every static message RemoteStarterKit can produce, with sample values for the dynamic ones.
public enum CopyCatalog {
    public static var allStrings: [String] {
        var out: [String] = []
        func add(_ message: Message) {
            out.append(message.title)
            if let detail = message.detail { out.append(detail) }
            if let footnote = message.footnote { out.append(footnote) }
        }
        for reason in RefusalReason.allCases {
            add(reason.message)
            add(reason.message(for: .panicPress))
            add(reason.message(for: .trunkRelease))
        }
        for fault in FaultCode.allCases {
            add(fault.message)
            out.append(fault.headline)
        }
        let sampleDate = Date(timeIntervalSinceReferenceDate: 0)
        let alerts: [AlertEvent] = FaultCode.allCases.map { .fault($0) } + [
            .lowBatteryWarning(volts: 12.1), .remoteStartExpired, .otaCompleted(version: FirmwareVersion(1, 3, 0)),
            .warmupReady(coolantC: 55), .parked, .refuelDetected, .unknown,
        ]
        alerts.forEach { add($0.message) }
        for lock in LockState.allCases { out.append(lock.label.title) }
        for battery in BatteryStatus.allCases { out.append(battery.label.title) }
        let connections: [ConnectionState] = [
            .loading, .connected, .offline(lastSeen: sampleDate), .offline(lastSeen: nil), .unreachable, .unauthorized, .deviceNotFound,
            .invalidConfiguration,
        ]
        for connection in connections {
            let presentation = connection.presentation(now: sampleDate.addingTimeInterval(720))
            out.append(presentation.label.title)
            if let action = presentation.action { out.append(action.title) }
            out.append(connection.loadFailureAdvice)
        }
        for kind in VehicleCommand.Kind.allCases {
            out.append(kind.title)
            out.append(kind.authenticationReason)
        }
        add(DisabledReason.hibernating)
        add(DisabledReason.busy)
        add(DisabledReason.phoneLocked)
        add(DisabledReason.statusUnknown)
        add(DisabledReason.startLocked)
        add(DisabledReason.startNeedsRepair)
        add(DisabledReason.startPaused(lastFault: .crankFailedNoRpm))
        add(DisabledReason.otaUnsafe)
        add(DisabledReason.fuelTooLow)
        add(DisabledReason.moving)
        add(DisabledReason.runLimit)
        let feedback: [CommandFeedback] = [
            .timeoutUnknown, .authenticationFailed, .authenticationUnavailable,
            .relay(.unreachable), .relay(.unauthorized), .relay(.deviceNotFound), .relay(.invalidConfiguration),
            .relay(.noSigningKey), .relay(.rejected), .relay(.invalidResponse),
        ]
        for item in feedback { add(item.message) }
        out.append(LocationCopy.lastKnownLocation)
        add(LocationCopy.unavailable)
        out.append(LocationCopy.directions)
        out.append(contentsOf: Door.allCases.map(VitalsCopy.openMessage(for:)))
        out.append(ActivityCopy.emptyTitle)
        out.append(ActivityCopy.historyGap)
        let version = FirmwareVersion(1, 3, 0)
        out.append(contentsOf: [
            FirmwareCopy.versionUnknown, FirmwareCopy.uploading, FirmwareCopy.waitingForCar, FirmwareCopy.downloading(percent: 42), FirmwareCopy.downloadingUnknown, FirmwareCopy.restarting,
            FirmwareCopy.updated(to: version), FirmwareCopy.rolledBack(to: FirmwareVersion(1, 2, 0)), FirmwareCopy.rolledBack(to: nil),
            FirmwareCopy.notInstalled, FirmwareCopy.unconfirmed, FirmwareCopy.invalidSignature,
        ])
        for reason in RunEndReason.allCases { out.append(reason.title); out.append(reason.detail) }
        out.append(contentsOf: NotificationCopy.sampleStrings)
        out.append(contentsOf: [
            LiveActivityCopy.stopEngine, LiveActivityCopy.timeLeft, LiveActivityCopy.addTime(5), LiveActivityCopy.addTimeSpoken(5),
            LiveActivityCopy.addingTime, LiveActivityCopy.couldntAddTime, LiveActivityCopy.engine, LiveActivityCopy.engineWarm, LiveActivityCopy.stale, LiveActivityCopy.staleDetail,
        ])
        let liveStates = [RunActivityState(phase: .starting), RunActivityState(phase: .running)]
        for state in liveStates {
            add(state.message)
            for status in [RunStopStatus.stopping, .failed, .unconfirmed] {
                var changed = state
                changed.stopStatus = status
                add(changed.message)
            }
        }
        add(RunActivityState(phase: .ended(.failedToStart)).message)
        out.append(Formatting.volts(12.6))
        out.append(contentsOf: ActivityEntries.sampleStrings)
        out.append(contentsOf: HomeCopy.sampleStrings)
        out.append(contentsOf: HomeText.sampleStrings)
        out.append(contentsOf: SheetsCopy.sampleStrings)
        out.append(contentsOf: TripsCopy.sampleStrings)
        out.append(contentsOf: FuelCopy.sampleStrings)
        out.append(contentsOf: RunCopy.sampleStrings + ClimateCopy.sampleStrings + FuelPriceCopy.sampleStrings + ReminderCopy.sampleStrings)
        out.append(contentsOf: GlanceCopy.sampleStrings + SiriCopy.sampleStrings)
        out.append(contentsOf: WeatherDetailCopy.sampleStrings + ZonesCopy.sampleStrings + [MoreMenuCopy.trips, MoreMenuCopy.fuel])
        for reason in [RefusalReason.runLimitReached, .notParked, .invalidArgument, .notRunning] { add(reason.message) }
        return out
    }
}
#endif
