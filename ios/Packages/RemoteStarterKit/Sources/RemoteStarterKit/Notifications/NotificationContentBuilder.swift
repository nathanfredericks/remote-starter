import Foundation

/// How loudly a notification may interrupt. Mirrors `UNNotificationInterruptionLevel` without importing UserNotifications.
public enum NotificationLevel: String, Sendable, Hashable, CaseIterable {
    case passive
    case active
    case timeSensitive
}

/// The buttons a notification can offer. The raw values are the action identifiers.
/// Tapping a notification already opens the app, so there is no "open" button. Only actions that do something are listed.
public enum NotificationActionKind: String, Sendable, Hashable, CaseIterable {
    case lock = "rstart.action.lock"
    case editRefuel = "rstart.action.editRefuel"
    case start = "rstart.action.start"

    public var title: String {
        switch self {
        case .lock: NotificationCopy.lock
        case .editRefuel: NotificationCopy.edit
        case .start: NotificationCopy.start
        }
    }

    /// An SF Symbol for the action's icon.
    public var symbolName: String {
        switch self {
        case .lock: "lock.fill"
        case .editRefuel: "pencil"
        case .start: "power"
        }
    }

    /// Runs without opening the app, so one tap on the lock screen is enough.
    public var runsInBackground: Bool { self == .lock }
}

/// A group of actions under one category identifier. Most kinds have no buttons: the tap opens the app.
public enum NotificationCategoryKind: String, Sendable, Hashable, CaseIterable {
    /// The run ended in a way where trying again makes sense. The notification itself opens the app.
    case restartable = "rstart.category.restartable"
    /// The battery is low and a remote start can charge it: Start Car.
    case batteryLow = "rstart.category.batteryLow"
    /// Everything else.
    case activity = "rstart.category.activity"
    /// You walked away and the car is unlocked: Lock Car.
    case walkAwayUnlocked = "rstart.category.walkAwayUnlocked"
    /// It is cold or hot where the car is parked.
    case climateReminder = "rstart.category.climateReminder"
    /// A fill up was detected: Edit Fill-Up.
    case refuelDetected = "rstart.category.refuelDetected"

    public var actions: [NotificationActionKind] {
        switch self {
        case .restartable, .activity, .climateReminder: []
        case .batteryLow: [.start]
        case .walkAwayUnlocked: [.lock]
        case .refuelDetected: [.editRefuel]
        }
    }

    /// Shown instead of the body while the iPhone hides previews, which it does by default while it is locked. It says what
    /// kind of news it is and nothing about the car.
    public var hiddenPreview: String {
        switch self {
        case .restartable, .activity: NotificationCopy.hiddenStatus
        case .batteryLow, .walkAwayUnlocked, .climateReminder: NotificationCopy.hiddenReminder
        case .refuelDetected: NotificationCopy.hiddenFillUp
        }
    }
}

/// What a notification says and how it behaves. Platform neutral, so tests can check it.
public struct NotificationContent: Sendable, Hashable {
    public var title: String
    public var body: String
    public var level: NotificationLevel
    /// One thread per vehicle.
    public var threadIdentifier: String
    public var category: NotificationCategoryKind
    /// One per kind of notification, so a repeat replaces the one already showing instead of stacking up.
    public var identifier: String
    /// True for notices the Live Activity already says (the run ended, the start failed). Not posted while the activity is up.
    public var coveredByLiveActivity: Bool = false
    /// The voltage of a low battery alert.
    public var batteryVolts: Double?

    public var categoryIdentifier: String { category.rawValue }
}

/// The parts of a shown notification that tell whether a new one is the same news.
public struct NotificationStamp: Sendable, Hashable {
    public var identifier: String
    public var title: String
    public var body: String
    public var date: Date

    public init(identifier: String, title: String, body: String, date: Date) {
        self.identifier = identifier
        self.title = title
        self.body = body
        self.date = date
    }
}

/// Maps an alert to its notification. Copy follows the plan's fault table, in plain Canadian English.
public enum NotificationContentBuilder {
    /// Used when the app has no device ID yet.
    public static let defaultVehicleID = "vehicle"

    public static func threadIdentifier(vehicleID: String) -> String { "vehicle.\(vehicleID)" }

    /// - Parameters:
    ///   - alert: The alert from the car.
    ///   - snapshot: The snapshot that came with it. A low battery alert reads the car's state to pick its tier.
    ///   - vehicleID: The device ID, used for the thread.
    public static func content(for alert: AlertEvent, snapshot: Snapshot? = nil, vehicleID: String = defaultVehicleID) -> NotificationContent {
        let (title, body, level, category) = parts(for: alert, snapshot: snapshot)
        let batteryVolts: Double? = if case .lowBatteryWarning(let volts) = alert { volts } else { nil }
        return NotificationContent(
            title: title, body: body, level: level,
            threadIdentifier: threadIdentifier(vehicleID: vehicleID), category: category,
            identifier: identifier(for: alert, vehicleID: vehicleID),
            coveredByLiveActivity: isCoveredByLiveActivity(alert), batteryVolts: batteryVolts
        )
    }

    /// The content for a notification that isn't a car alert.
    public static func content(for notification: AppNotification, vehicleID: String = defaultVehicleID) -> NotificationContent {
        let thread = threadIdentifier(vehicleID: vehicleID)
        switch notification {
        case .walkAwayUnlocked:
            let body = NotificationCopy.unlockedBody
            return NotificationContent(title: NotificationCopy.unlockedTitle, body: body, level: .active, threadIdentifier: thread, category: .walkAwayUnlocked, identifier: "rstart.\(vehicleID).walkAwayUnlocked")
        case .walkAwayLockUnknown:
            let body = NotificationCopy.unlockedBody
            // The same identity: whichever of the two comes second replaces the first.
            return NotificationContent(title: NotificationCopy.lockUnknownTitle, body: body, level: .active, threadIdentifier: thread, category: .walkAwayUnlocked, identifier: "rstart.\(vehicleID).walkAwayUnlocked")
        case .autoLocked:
            return NotificationContent(title: NotificationCopy.autoLockedTitle, body: NotificationCopy.unlockedBody, level: .passive, threadIdentifier: thread, category: .activity, identifier: "rstart.\(vehicleID).autoLock")
        case .autoLockOpen(let doors):
            let body = doors == .trunk ? NotificationCopy.autoLockTrunkOpenBody : NotificationCopy.autoLockDoorOpenBody
            return NotificationContent(title: NotificationCopy.autoLockOpenTitle, body: body, level: .timeSensitive, threadIdentifier: thread, category: .activity, identifier: "rstart.\(vehicleID).autoLock")
        case .autoLockFailed(let reason):
            return NotificationContent(title: NotificationCopy.autoLockFailedTitle, body: reason ?? NotificationCopy.autoLockFailedBody, level: .timeSensitive, threadIdentifier: thread, category: .walkAwayUnlocked, identifier: "rstart.\(vehicleID).autoLock")
        case .climateReminder(let need, let outsideC):
            let reading = Formatting.temperature(Measurement(value: Double(outsideC), unit: UnitTemperature.celsius))
            let title = need == .cool ? NotificationCopy.climateCoolTitle : need == .heat ? NotificationCopy.climateHeatTitle : NotificationCopy.climateMildTitle
            return NotificationContent(title: title, body: NotificationCopy.climateBody(reading), level: .active, threadIdentifier: thread, category: .climateReminder, identifier: "rstart.\(vehicleID).climate")
        case .commandFailed(let kind, let reason):
            return NotificationContent(
                title: HomeText.didntWork(kind).title, body: reason, level: .active, threadIdentifier: thread, category: .activity,
                identifier: "rstart.\(vehicleID).commandFailed"
            )
        case .commandNotConfirmed(let kind):
            // Same words as in the app. A second panic press would switch off an alarm the first one set off.
            let isPanic = kind == .panicPress
            return NotificationContent(
                title: isPanic ? HomeText.panicNotConfirmed.title : NotificationCopy.notConfirmed(kind),
                body: (isPanic ? HomeText.panicNotConfirmedDetail : HomeText.mayNotHaveReceivedIt).title, level: .active,
                threadIdentifier: thread, category: .activity, identifier: "rstart.\(vehicleID).commandFailed"
            )
        case .refuelDetected(let refuel):
            let litres = Formatting.litres(refuel.estimatedLitres)
            let body = refuel.estimatedCostCAD.map { NotificationCopy.refuelBody(litres: litres, cost: Formatting.currency($0)) }
                ?? NotificationCopy.refuelBodyNoPrice(litres: litres)
            return NotificationContent(
                title: NotificationCopy.refuelTitle, body: body,
                level: .passive, threadIdentifier: thread, category: .refuelDetected, identifier: "rstart.\(vehicleID).refuel"
            )
        }
    }

    /// The request identifier for an alert: stable per kind, so the newest replaces the last. The relay sends the same
    /// string as `apns-collapse-id`, which iOS uses as the push's request identifier, so its push for an alert and this
    /// notification are one notification (pinned by `crates/relay-server/tests/fixtures/alert_notifications.json`).
    static func identifier(for alert: AlertEvent, vehicleID: String) -> String {
        "rstart.\(vehicleID).\(kind(for: alert))"
    }

    /// The last part of an alert's request identifier, after `rstart.<vehicle ID>.`.
    static func kind(for alert: AlertEvent) -> String {
        switch alert {
        case .fault(let code): "fault.\(code)"
        case .lowBatteryWarning: "lowBattery"
        case .remoteStartExpired: "runEnded"
        case .otaCompleted: "firmwareUpdated"
        case .warmupReady: "engineWarm"
        case .parked: "parked"
        case .refuelDetected: "refuelAlert"
        case .unknown: "unknownAlert"
        }
    }

    /// False for alerts that only feed the activity log: a parking and a fill-up (the relay pushes its own notification for
    /// those) and an alert this version doesn't know. The relay pushes the same set of alerts.
    public static func notifies(_ alert: AlertEvent) -> Bool {
        switch alert {
        case .parked, .refuelDetected, .unknown: false
        default: true
        }
    }

    /// How long a notification counts as the same news arriving a second way. The relay's push and the app's own
    /// notification for one alert land seconds apart. The relay's walk-away push and the phone's geofence reminder can be
    /// far apart, but both are about the same parking: the store removes the old reminder at the next one.
    static let repeatWindow: TimeInterval = 10 * 60
    static let walkAwayRepeatWindow: TimeInterval = 2 * 60 * 60

    /// True when `new` tells the user nothing `earlier` didn't: the same identifier, delivered after it, and either the same
    /// wording within ten minutes (an alert arriving both by relay push and by the app) or a walk-away reminder within two
    /// hours (the relay and the phone word theirs differently). How a command or an auto-lock went is never a repeat: it
    /// only arrives one way, so the same words again mean that it happened again.
    public static func isRepeat(_ new: NotificationStamp, of earlier: NotificationStamp) -> Bool {
        guard new.identifier == earlier.identifier, earlier.date < new.date else { return false }
        if new.identifier.hasSuffix(".commandFailed") || new.identifier.hasSuffix(".autoLock") { return false }
        let age = new.date.timeIntervalSince(earlier.date)
        if new.identifier.hasSuffix(".walkAwayUnlocked") { return age <= walkAwayRepeatWindow }
        return age <= repeatWindow && new.title == earlier.title && new.body == earlier.body
    }

    /// The run ending, a stall and a failed start all show on the Live Activity, so a banner on top of it is noise.
    static let liveActivityCoveredAlerts: [AlertEvent] = [.remoteStartExpired, .fault(.crankFailedNoRpm), .fault(.midRunStall)]

    static func isCoveredByLiveActivity(_ alert: AlertEvent) -> Bool {
        liveActivityCoveredAlerts.contains(alert)
    }

    /// The same test for a delivered notification, by its request identifier `rstart.<vehicle ID>.<kind>` (the relay's push
    /// carries the app's identifier).
    static func isCoveredByLiveActivity(identifier: String) -> Bool {
        let parts = identifier.split(separator: ".", maxSplits: 2)
        guard parts.count == 3, parts[0] == "rstart" else { return false }
        return liveActivityCoveredAlerts.contains { kind(for: $0) == parts[2] }
    }

    private static func parts(
        for alert: AlertEvent, snapshot: Snapshot?
    ) -> (String, String, NotificationLevel, NotificationCategoryKind) {
        switch alert {
        case .fault(let code):
            return fault(code)
        case .lowBatteryWarning(let volts):
            return lowBattery(volts: volts, snapshot: snapshot)
        case .remoteStartExpired:
            return (NotificationCopy.expiredTitle, NotificationCopy.expiredBody, .active, .restartable)
        case .otaCompleted(let version):
            return (NotificationCopy.updatedTitle, NotificationCopy.updatedBody(version), .active, .activity)
        case .warmupReady(let coolantC):
            return (NotificationCopy.warmTitle, NotificationCopy.warmBody(coolantC: coolantC), .active, .activity)
        case .parked:
            return (NotificationCopy.parkedTitle, NotificationCopy.parkedBody, .passive, .activity)
        case .refuelDetected:
            return (NotificationCopy.refuelTitle, NotificationCopy.refuelAlertBody, .passive, .refuelDetected)
        case .unknown:
            return (NotificationCopy.unknownTitle, NotificationCopy.unknownBody, .passive, .activity)
        }
    }

    private static func fault(_ code: FaultCode) -> (String, String, NotificationLevel, NotificationCategoryKind) {
        switch code {
        case .unauthorizedBrakeAbort:
            (code.headline, NotificationCopy.brakeAbortBody, .active, .activity)
        case .midRunStall:
            (code.headline, NotificationCopy.stallBody, .active, .restartable)
        case .crankFailedNoRpm:
            (code.headline, NotificationCopy.crankFailedBody, .active, .restartable)
        case .lowFuelCutoff:
            (code.headline, NotificationCopy.lowFuelBody, .active, .activity)
        case .expanderBusFault:
            (code.headline, NotificationCopy.resetBody, .passive, .activity)
        case .canBusFault:
            (code.headline, NotificationCopy.canBusFaultBody, .passive, .activity)
        case .otaVerifyFailed:
            (code.headline, NotificationCopy.verifyFailedBody, .active, .activity)
        case .otaRolledBack:
            (code.headline, NotificationCopy.rolledBackBody, .active, .activity)
        case .startStuck, .startSenseFault, .failSafeSelfTestFailed, .brakeSenseFault:
            (code.headline, NotificationCopy.carFaultBody, .active, .activity)
        case .engineStillRunning:
            (code.headline, NotificationCopy.engineStillRunningBody, .active, .activity)
        case .startAbandonedCarAwake:
            (code.headline, NotificationCopy.carAwakeBody, .active, .restartable)
        case .unknown:
            (code.headline, NotificationCopy.unknownBody, .active, .activity)
        }
    }

    /// The daily reminder, the last notice before the module switches off, the lockout and hibernation share one alert.
    /// Only a lockout and hibernation are time sensitive, because the next Start will fail until the driver acts.
    private static func lowBattery(
        volts: Double, snapshot: Snapshot?
    ) -> (String, String, NotificationLevel, NotificationCategoryKind) {
        let reading = Formatting.volts(volts)
        if snapshot?.vehicleState.isHibernating == true {
            return (NotificationCopy.hibernatingTitle, NotificationCopy.hibernatingBody(reading), .timeSensitive, .activity)
        }
        let isLastNotice = isLastNotice(volts: volts)
        let isCritical = volts < BatteryStatus.criticalThreshold
        let isLocked = snapshot?.vehicleState == .lowBatteryLockout || snapshot?.startLockout == true
        if isLocked, isCritical || !isLastNotice {
            // The lockout comes up to five hours before the module switches off, the last notice one hour. A broken sense
            // wire reads 0 and switches nothing off.
            let body = isCritical && volts > 0 ? NotificationCopy.lockedDriveBody(reading) : NotificationCopy.lockedBody(reading)
            return (NotificationCopy.lockedTitle, body, .timeSensitive, .activity)
        }
        if !isLocked, let snapshot, canStart(snapshot) {
            let body = isLastNotice ? NotificationCopy.lastNoticeStartBody(reading) : NotificationCopy.batteryLowStartBody(reading)
            return (NotificationCopy.batteryLowTitle, body, .active, .batteryLow)
        }
        let body = isLastNotice ? NotificationCopy.lastNoticeDriveBody(reading) : NotificationCopy.batteryLowDriveBody(reading)
        return (NotificationCopy.batteryLowTitle, body, .active, .activity)
    }

    private static func isLastNotice(volts: Double) -> Bool { volts < BatteryStatus.hibernateThreshold }

    /// How long Start Car on a low battery notification starts the car, from its delivery. The daily reminder says nothing
    /// about the car a day later. An hour after the last notice the module has switched off, or the car was used.
    static func startOfferLifetime(volts: Double?) -> TimeInterval {
        volts.map(isLastNotice) == true ? 60 * 60 : 24 * 60 * 60
    }

    /// Whether the car would take a start now, as far as `snapshot` tells. The battery is judged apart.
    private static func canStart(_ snapshot: Snapshot) -> Bool {
        guard snapshot.vehicleState == .parked, !snapshot.needsRepair, let fuel = snapshot.fuel else { return false }
        return fuel.percent >= FuelReading.startMinimum
    }
}

/// Notification wording. Titles are short, bodies are one to three short sentences.
public enum NotificationCopy {
    static var lock: String { tr("Lock Car") }
    /// The title when the car never answered, so the command may have worked. Panic has its own, `HomeText.panicNotConfirmed`.
    static func notConfirmed(_ kind: VehicleCommand.Kind) -> String { tr("Couldn’t confirm \(kind.title)") }
    static var edit: String { tr("Edit Fill-Up") }
    static var start: String { tr("Start Car") }

    static var hiddenStatus: String { tr("Car status") }
    static var hiddenReminder: String { tr("Reminder") }
    static var hiddenFillUp: String { tr("Fill-up") }

    static var unlockedTitle: String { tr("Your car is unlocked") }
    static var lockUnknownTitle: String { tr("Check your car is locked") }
    static var unlockedBody: String { tr("You walked away from it.") }
    static var autoLockedTitle: String { tr("Locked your car") }
    static var autoLockOpenTitle: String { tr("Your car is still unlocked") }
    static var autoLockDoorOpenBody: String { tr("A door is open, so it wasn’t locked.") }
    static var autoLockTrunkOpenBody: String { tr("The trunk is open, so it wasn’t locked.") }
    static var autoLockFailedTitle: String { tr("Couldn’t lock your car") }
    static var autoLockFailedBody: String { tr("The car didn’t answer. It may still be unlocked.") }
    static var parkedTitle: String { tr("Parked") }
    static var parkedBody: String { tr("The car was parked.") }
    static var refuelAlertBody: String { tr("The car’s fuel level jumped.") }
    static var unknownTitle: String { tr("Car alert") }
    static var unknownBody: String { tr("Update the app to see what it was.") }

    static var climateHeatTitle: String { tr("It’s cold out") }
    static var climateCoolTitle: String { tr("It’s hot out") }
    static var climateMildTitle: String { tr("It’s mild out") }
    static func climateBody(_ reading: String) -> String { tr("It’s \(reading) where the car is parked.") }

    static var refuelTitle: String { tr("Fill-up detected") }
    static func refuelBody(litres: String, cost: String) -> String { tr("About \(litres) for \(cost).") }

    static func refuelBodyNoPrice(litres: String) -> String { tr("About \(litres).") }


    static var brakeAbortBody: String { tr("The brake was pressed.") }
    static var stallBody: String { tr("The engine stalled and was turned off.") }
    static var crankFailedBody: String { tr("The car tried to start, but the engine didn’t run.") }
    static var lowFuelBody: String { tr("The engine stopped because the fuel is too low.") }
    static var verifyFailedBody: String { tr("The update couldn’t be verified.") }
    static var rolledBackBody: String { tr("The update failed and the car went back to its old firmware.") }
    static var carFaultBody: String { tr("The car found a hardware fault. Start stays off until it is repaired.") }
    static var canBusFaultBody: String { tr("The engine computer didn’t respond.") }
    static var engineStillRunningBody: String { tr("The engine is still running. Unplug the OBD connector, then pull F1.") }
    static var carAwakeBody: String { tr("The car wasn’t ready, so the start was cancelled. Try again in a minute.") }

    static var resetBody: String { tr("The car’s controller had a hardware problem and reset.") }

    static var expiredTitle: String { tr("Run ended") }
    static var expiredBody: String { tr("The engine turned off when the run time was up.") }

    static var updatedTitle: String { tr("Firmware updated") }
    static func updatedBody(_ version: FirmwareVersion) -> String { tr("The car is now running firmware \(version.description).") }

    static var warmTitle: String { tr("Ready to go") }
    static func warmBody(coolantC: Int) -> String {
        let reading = Formatting.temperature(Measurement(value: Double(coolantC), unit: UnitTemperature.celsius))
        return tr("The engine is warm at \(reading).")
    }

    static var batteryLowTitle: String { tr("Battery low") }
    static func batteryLowStartBody(_ reading: String) -> String {
        tr("The battery is at \(reading). Start the car to charge it. Make sure it’s out in the open first.")
    }
    static func batteryLowDriveBody(_ reading: String) -> String { tr("The battery is at \(reading). Drive the car to charge it.") }

    static func lastNoticeStartBody(_ reading: String) -> String {
        tr("The battery is at \(reading). The module switches off in about an hour so the car can still start. Start the car now to charge it. Make sure it’s out in the open first.")
    }
    static func lastNoticeDriveBody(_ reading: String) -> String {
        tr("The battery is at \(reading). The module switches off in about an hour so the car can still start. Drive the car to charge it.")
    }

    static var lockedTitle: String { tr("Start locked") }
    static func lockedBody(_ reading: String) -> String { tr("The battery is at \(reading), so Start is turned off.") }
    static func lockedDriveBody(_ reading: String) -> String {
        tr("The battery is at \(reading), so Start is turned off. Drive the car to charge it, or the module switches off within a few hours.")
    }

    static var hibernatingTitle: String { tr("Car hibernating") }
    static func hibernatingBody(_ reading: String) -> String {
        tr("The battery is at \(reading), so the car is sleeping to save power.")
    }

    #if DEBUG
    /// Every static notification string, for the separator test.
    public static var sampleStrings: [String] {
        let version = FirmwareVersion(1, 3, 0)
        var out: [String] = [
            lock, edit, start, notConfirmed(.lock), HomeText.panicNotConfirmed.title, HomeText.panicNotConfirmedDetail.title,
            hiddenStatus, hiddenReminder, hiddenFillUp,
            unlockedTitle, lockUnknownTitle, unlockedBody, autoLockedTitle, autoLockOpenTitle, autoLockDoorOpenBody, autoLockTrunkOpenBody, autoLockFailedTitle, autoLockFailedBody, parkedTitle, parkedBody, refuelAlertBody, unknownTitle, unknownBody, climateHeatTitle, climateCoolTitle, climateMildTitle, climateBody("-8 °C"),
            refuelTitle, refuelBody(litres: "38.2 L", cost: "$59.10"),
            refuelBodyNoPrice(litres: "38.2 L"),
            brakeAbortBody, stallBody, crankFailedBody, lowFuelBody, verifyFailedBody, rolledBackBody,
            carFaultBody, canBusFaultBody, engineStillRunningBody, carAwakeBody,
            resetBody, expiredTitle, expiredBody, updatedTitle, updatedBody(version),
            warmTitle, warmBody(coolantC: 55),
            batteryLowTitle, batteryLowStartBody("12.3 V"), batteryLowDriveBody("12.3 V"),
            lastNoticeStartBody("12.1 V"), lastNoticeDriveBody("12.1 V"), lockedTitle, lockedBody("0.0 V"), lockedDriveBody("11.8 V"),
            hibernatingTitle, hibernatingBody("11.5 V"),
        ]
        out.append(contentsOf: FaultCode.allCases.map(\.headline))
        return out
    }
    #endif
}

/// A notification that isn't a car alert.
public enum AppNotification: Sendable, Hashable {
    /// The user walked away from the car and it is unlocked.
    case walkAwayUnlocked
    /// The user walked away from the car and it can't say if it is locked.
    case walkAwayLockUnknown
    /// The user walked away and the app locked the car for them.
    case autoLocked
    /// The user walked away, but a door or the trunk is open.
    case autoLockOpen(DoorSet)
    /// The user walked away and the car wasn't locked. `reason` says why, and is nil when the car didn't answer. It offers Lock.
    case autoLockFailed(reason: String?)
    case climateReminder(need: ClimateReminderSettings.Need, outsideC: Int)
    case refuelDetected(Refuel)
    /// A Lock Screen, Control Center or notification button didn't work. `reason` says why.
    case commandFailed(VehicleCommand.Kind, reason: String)
    /// The car never answered one of those buttons, so the command may have worked.
    case commandNotConfirmed(VehicleCommand.Kind)
}

/// What to do when the user walks away from the car.
public enum WalkAwayDecision: Sendable, Hashable {
    case nothing, remind, lock
    /// The car can't say if it is locked.
    case remindToCheck
    /// The car can't be locked usefully: this is open.
    case tellOpen(DoorSet)
    /// The car wasn't known to be locked when it last reported, and doesn't answer now.
    case tellUnreachable

    /// The car's state counts as fresh for this long.
    public static let freshWindow: TimeInterval = 15 * 60

    /// Only a parked car with its engine off needs anything. Doors the car can't check count as closed.
    ///
    /// Lock is pressed unless the car itself says it is locked: a press too many only flashes the lamps. A press from
    /// before still counts where the alternative is to bother the user.
    public static func make(_ action: WalkAwayAction, status: DeviceStatus?, isReachable: Bool, now: Date) -> WalkAwayDecision {
        guard action != .off, let status, let snapshot = status.latestSnapshot, let seen = status.lastSeen,
              snapshot.reportedLockState != .locked, !snapshot.vehicleState.isEngineActive, !snapshot.vehicleState.isDriving
        else { return .nothing }
        let isCurrent = isReachable && status.online && now.timeIntervalSince(seen) <= freshWindow
        let open = snapshot.doors ?? []
        switch action {
        case .off: return .nothing
        case .remind:
            // An open door means they are still loading, so a reminder would be a nuisance.
            guard isCurrent, open.isEmpty else { return .nothing }
            return switch snapshot.lockState {
            case .locked: .nothing
            case .unlocked: .remind
            case .unknown: .remindToCheck
            }
        case .lock:
            guard isCurrent else { return snapshot.lockState == .locked ? .nothing : .tellUnreachable }
            return open.isEmpty ? .lock : .tellOpen(open)
        }
    }
}
