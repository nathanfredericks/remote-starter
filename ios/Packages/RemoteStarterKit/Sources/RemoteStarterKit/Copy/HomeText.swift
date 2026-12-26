import Foundation

/// Copy for `HomePresentation`. Each phrase is its own string, never joined with a separator.
public enum HomeText {
    // Card
    public static var checkingTheCar: Message { Message(tr("Checking the car")) }
    /// The title when the car can't be asked and the app has nothing from before.
    public static var statusUnknown: Message { Message(tr("Status unknown")) }
    public static var off: Message { Message(tr("Off")) }
    public static var starting: Message { Message(tr("Starting")) }
    public static var running: Message { Message(tr("Running")) }
    public static var moving: Message { Message(tr("Moving")) }
    public static var driving: Message { Message(tr("Driving")) }
    public static var withoutTheKey: Message { Message(tr("Without the key")) }
    public static var withTheKey: Message { Message(tr("With the key")) }

    public static func timeLeft(_ remaining: TimeInterval) -> String {
        let clamped = max(0, remaining.rounded(.down))
        let time = Duration.seconds(clamped).formatted(.time(pattern: .minuteSecond))
        return tr("Time remaining \(time)")
    }

    // Facts
    public static func fuel(percent: Int) -> Message { Message(tr("\(Formatting.percent(Double(percent))) fuel")) }
    public static var fuelUnknown: Message { Message(tr("Fuel unknown")) }
    public static func rangeRemaining(km: Int) -> Message { Message(tr("\(unbroken(km)) remaining")) }
    public static func rangeAbout(km: Int) -> Message { Message(tr("About \(unbroken(km)) remaining")) }
    /// "410 km" with a no-break space, so a narrow card doesn't leave the number at the end of a line without its unit.
    private static func unbroken(_ km: Int) -> String { Formatting.kilometres(km).replacing(" ", with: "\u{A0}") }
    public static var rangeUnknown: Message { Message(tr("Range unknown")) }
    public static func batteryVolts(_ volts: Double) -> Message { Message(tr("\(Formatting.volts(volts)) battery")) }
    public static var batteryUnknown: Message { Message(tr("Battery unknown")) }
    public static func engineTemperature(celsius: Int) -> Message { Message(tr("Engine \(Formatting.temperature(Measurement(value: Double(celsius), unit: .celsius)))")) }
    public static var engineWarmingUp: Message { Message(tr("Engine warming up")) }

    // Track
    public static var slideToStart: Message { Message(tr("slide to start")) }
    public static var slideToStop: Message { Message(tr("slide to stop")) }
    public static var stopping: Message { Message(tr("Stopping")) }
    public static var unavailableWhileMoving: Message { Message(tr("Unavailable while moving")) }
    public static var unavailableWhileDriving: Message { Message(tr("Unavailable while driving")) }
    public static var unavailableWhileSleeping: Message { Message(tr("Unavailable while sleeping")) }
    public static var waitingForTheCarsStatus: Message { Message(tr("Waiting for the car")) }

    // Rows: commands
    public static func inFlightTitle(_ kind: VehicleCommand.Kind) -> Message {
        switch kind {
        case .lock: Message(tr("Locking"))
        case .unlock: Message(tr("Unlocking"))
        case .panicPress: Message(tr("Pressing Panic"))
        case .trunkRelease: Message(tr("Opening the trunk"))
        case .extendRun: Message(tr("Extending"))
        default: Message(kind.title)
        }
    }

    public static func authenticatingSubtitle() -> Message { Message(tr("Confirming it’s you")) }
    public static func sendingSubtitle() -> Message { Message(tr("Sending to the car")) }
    public static func waitingSubtitle() -> Message { Message(tr("Waiting for the car")) }

    public static func completedTitle(_ kind: VehicleCommand.Kind) -> Message {
        switch kind {
        case .lock: Message(tr("Locked"))
        case .unlock: Message(tr("Unlocked"))
        case .trunkRelease: Message(tr("Trunk opened"))
        case .panicPress: Message(tr("Panic button pressed"))
        default: Message(kind.title)
        }
    }

    /// What failed, on Home and in a notification. The reason goes under it, and says whether trying again helps.
    public static func didntWork(_ kind: VehicleCommand.Kind) -> Message { Message(tr("\(kind.title) didn’t work")) }
    public static var didntSend: Message { Message(tr("Couldn’t send it")) }
    public static var setUpAPasscode: Message { Message(tr("Set up a passcode, then try again")) }
    public static var noPasscodeSetUp: Message { Message(tr("This iPhone has no Face ID or passcode.")) }
    public static var couldntReachTheCar: Message { Message(tr("Couldn’t reach the car")) }
    public static var mayNotHaveReceivedIt: Message { Message(tr("The car may not have received the command.")) }
    public static var panicNotConfirmed: Message { Message(tr("Couldn’t confirm the panic press")) }
    public static var panicNotConfirmedDetail: Message { Message(tr("The car may not have received it. Press Panic again if you still need it.")) }
    public static var couldntConfirmItsYou: Message { Message(tr("Couldn’t confirm it’s you")) }
    public static var tryAgain: Message { Message(tr("Try Again")) }
    public static var dismiss: Message { Message(tr("Dismiss")) }
    public static var refresh: Message { Message(tr("Refresh")) }
    public static var retry: Message { Message(tr("Retry")) }
    /// Spoken for the spinner in place of Retry, Refresh or Try Again.
    public static var checkingTheConnection: Message { Message(tr("Checking the connection")) }
    public static var openSettings: Message { Message(tr("Open Settings")) }

    // Rows: state
    public static var runTime: Message { Message(tr("Run time")) }
    public static func runSetFor(minutes: Int) -> Message { Message(tr("Run set for \(Formatting.duration(minutes: minutes, width: .wide))")) }
    public static var atTheRunLimit: Message { Message(tr("At the \(RunSettings.minutesRange.upperBound) minute limit")) }
    public static var locationHidden: Message { Message(tr("Location hidden")) }
    public static var shownAgainOnceParked: Message { Message(tr("Shown again once parked")) }

    public static func lastHeard(_ date: Date, now: Date) -> Message { Message(tr("Last heard \(Formatting.shortElapsed(since: date, now: now)) ago")) }
    public static func showingDataFrom(_ date: Date) -> Message {
        Message(tr("Showing data from \(date.formatted(date: .omitted, time: .shortened))"))
    }
    public static var notCheckedInYet: Message { Message(tr("The car hasn’t checked in yet")) }

    // Rows: why Start is blocked
    public static var startAvailableIn: String { tr("Start available in") }
    public static var engineDidntStart: Message { Message(tr("The engine didn’t start")) }
    public static var batteryTooLowToStartTitle: Message { Message(tr("Battery too low to start")) }
    public static func voltsNeeded(_ volts: Double) -> Message { Message(tr("\(Formatting.volts(volts)) needed")) }
    public static var needsRepairTitle: Message { Message(tr("Needs repair")) }
    public static var needsRepairDetail: Message { Message(tr("The car found a hardware fault. Start stays off until it is repaired.")) }
    public static var fuelTooLowToStartTitle: Message { Message(tr("Fuel too low to start")) }
    public static var carIsAsleep: Message { Message(tr("Car is asleep")) }
    public static var sleepingToSaveBattery: Message { Message(tr("Sleeping to save battery")) }

    // Rows: place
    /// The parked car's row while its address is looked up.
    public static var parkedTitle: Message { Message(tr("Parked")) }
    public static func left(_ place: String) -> Message { Message(tr("Left \(place)")) }
    public static var leftItsSpot: Message { Message(tr("Left its parking spot")) }
    public static func parked(_ date: Date, now: Date) -> String { LocationCopy.parked(date, now: now) }
    /// The car can't say if it is locked, so this says what the app did, and when if that is known.
    public static func lockPressed(_ state: LockState, at date: Date?, now: Date) -> String {
        let isLocked = state == .locked
        guard let date else { return isLocked ? tr("Locked from the app") : tr("Unlocked from the app") }
        guard Calendar.autoupdatingCurrent.isDate(date, inSameDayAs: now) else {
            let elapsed = Formatting.shortElapsed(since: date, now: now)
            return isLocked ? tr("Locked from the app \(elapsed) ago") : tr("Unlocked from the app \(elapsed) ago")
        }
        let time = date.formatted(date: .omitted, time: .shortened)
        return isLocked ? tr("Locked from the app at \(time)") : tr("Unlocked from the app at \(time)")
    }
    public static func lastFix(_ date: Date, now: Date) -> String { LocationCopy.lastFix(date, now: now) }

    #if DEBUG
    /// Every static string with samples for the dynamic ones, for the catalog tests.
    static var sampleStrings: [String] {
        let date = Date(timeIntervalSinceReferenceDate: 0)
        var out: [String] = []
        func add(_ message: Message) {
            out.append(message.title)
            if let detail = message.detail { out.append(detail) }
        }
        [checkingTheCar, statusUnknown, off, starting, running, moving, driving, withoutTheKey, withTheKey,
         fuel(percent: 62), fuelUnknown, rangeRemaining(km: 410), rangeAbout(km: 410), rangeUnknown,
         batteryVolts(12.6), batteryUnknown, engineTemperature(celsius: 48), engineWarmingUp, slideToStart, slideToStop, stopping,
         unavailableWhileMoving, unavailableWhileDriving, unavailableWhileSleeping,
         waitingForTheCarsStatus, authenticatingSubtitle(), sendingSubtitle(), waitingSubtitle(), didntWork(.start), didntSend, setUpAPasscode, noPasscodeSetUp, couldntReachTheCar,
         mayNotHaveReceivedIt, panicNotConfirmed, panicNotConfirmedDetail, couldntConfirmItsYou, tryAgain, dismiss, refresh, retry, checkingTheConnection, openSettings,
         runTime, runSetFor(minutes: 15), atTheRunLimit, locationHidden,
         batteryTooLowToStartTitle, needsRepairTitle, needsRepairDetail, voltsNeeded(12.4), fuelTooLowToStartTitle, carIsAsleep, sleepingToSaveBattery, engineDidntStart,
         shownAgainOnceParked, lastHeard(date, now: date.addingTimeInterval(360)), showingDataFrom(date), notCheckedInYet,
         parkedTitle, left("128 Maple Avenue"), leftItsSpot].forEach(add)
        for kind in [VehicleCommand.Kind.lock, .unlock, .panicPress, .trunkRelease, .extendRun] {
            add(inFlightTitle(kind))
            add(completedTitle(kind))
        }
        out.append(contentsOf: [Formatting.shortElapsed(since: date, now: date.addingTimeInterval(3 * 3600)), Formatting.shortElapsed(since: date, now: date.addingTimeInterval(86_400)), Formatting.shortElapsed(since: date, now: date.addingTimeInterval(3 * 86_400))])
        out.append(contentsOf: [timeLeft(1452), startAvailableIn, parked(date, now: date), lastFix(date, now: date)])
        for state in [LockState.locked, .unlocked] {
            out.append(contentsOf: [lockPressed(state, at: nil, now: date), lockPressed(state, at: date, now: date), lockPressed(state, at: date, now: date.addingTimeInterval(2 * 86_400))])
        }
        return out
    }
    #endif
}
