import Foundation

/// What Siri says, and what its card asks before Start and Unlock. Whole sentences, because people may only hear them.
public enum SiriCopy {
    public static var startQuestion: String { tr("Start the engine?") }
    /// For someone who only hears the question, and not what the card says about the run.
    public static func startQuestionSpoken(minutes: Int) -> String { tr("Start the engine for \(Formatting.minutes(minutes))?") }
    public static func startDetail(minutes: Int) -> String { tr("The engine runs for \(Formatting.minutes(minutes)).") }
    public static var unlockQuestion: String { tr("Unlock the car?") }
    public static var unlockDetail: String { tr("All doors unlock.") }

    /// After a command worked.
    public static func done(_ kind: VehicleCommand.Kind) -> String {
        switch kind {
        case .lock: tr("The car is locked.")
        case .unlock: tr("The car is unlocked.")
        case .start: tr("The car is starting.")
        case .stop: tr("The engine is off.")
        case .extendRun: tr("Added more time.")
        // The same press sets the alarm off and stops it, and the car doesn't say which it did.
        case .panicPress: tr("Pressed Panic once. If the alarm is on, ask again to stop it.")
        default: GlanceCopy.done
        }
    }

    static func timeAdded(_ left: String) -> String { tr("Added time. The engine runs for another \(left).") }
    static var lockUnknown: String { tr("The car hasn’t said if it’s locked.") }
    static var wasLocked: String { tr("The car was locked.") }
    static var wasUnlocked: String { tr("The car was unlocked.") }
    static var lockedByApp: String { tr("It was last locked from the app. The car can’t say if it still is.") }
    static var unlockedByApp: String { tr("It was last unlocked from the app. The car can’t say if it still is.") }
    static var doorIsOpen: String { tr("A door is open.") }
    static var trunkIsOpen: String { tr("The trunk is open.") }
    static var noFuelReading: String { tr("The car hasn’t reported its fuel level.") }
    static func fuel(_ percent: String) -> String { tr("The tank is at \(percent).") }
    static func oldFuel(_ percent: String) -> String { tr("The tank was at \(percent).") }
    static func range(_ distance: String) -> String { tr("That’s about \(distance).") }

    #if DEBUG
    static var sampleStrings: [String] {
        [VehicleCommand.Kind.lock, .unlock, .start, .stop, .extendRun, .panicPress].map(done) + [
            startQuestion, startQuestionSpoken(minutes: 15), startDetail(minutes: 15), unlockQuestion, unlockDetail,
            timeAdded("17 minutes"), lockUnknown, wasLocked, wasUnlocked, lockedByApp, unlockedByApp, doorIsOpen, trunkIsOpen, noFuelReading, fuel("62%"), oldFuel("62%"), range("310 km"),
        ]
    }
    #endif
}

extension GlanceState {
    /// "Is my car locked?" An old answer is in the past tense and says how old it is.
    public func spokenLock(at now: Date = .now) -> String {
        if lockIsFromPress == true { return lockState == .locked ? SiriCopy.lockedByApp : SiriCopy.unlockedByApp }
        let isFresh = isFresh(at: now)
        let answer = switch lockState {
        case .locked: isFresh ? SiriCopy.done(.lock) : SiriCopy.wasLocked
        case .unlocked: isFresh ? SiriCopy.done(.unlock) : SiriCopy.wasUnlocked
        case .unknown: SiriCopy.lockUnknown
        }
        guard isFresh else { return withAge(answer, at: now) }
        guard let doors, !doors.isEmpty else { return answer }
        return "\(answer) \(doors == .trunk ? SiriCopy.trunkIsOpen : SiriCopy.doorIsOpen)"
    }

    /// "How much fuel do I have?"
    public func spokenFuel(at now: Date = .now) -> String {
        guard let fuelPercent else { return SiriCopy.noFuelReading }
        let percent = Formatting.percent(fuelPercent)
        guard isFresh(at: now) else { return withAge(SiriCopy.oldFuel(percent), at: now) }
        guard let rangeKm else { return SiriCopy.fuel(percent) }
        return "\(SiriCopy.fuel(percent)) \(SiriCopy.range(Formatting.kilometres(rangeKm)))"
    }

    /// After Add time. The car can add less than it was asked for, so this is what is left by its own answer.
    public func spokenTimeAdded(at now: Date = .now) -> String {
        guard let end = runEnd(at: now) else { return SiriCopy.done(.extendRun) }
        return SiriCopy.timeAdded(HomeCopy.spokenMinutes(end.timeIntervalSince(now)))
    }

    private func withAge(_ answer: String, at now: Date) -> String {
        guard isLoaded else { return answer }
        return "\(answer) \(GlanceCopy.oldReading(seenAt, now: now))."
    }
}
