import Foundation

/// Words on the Lock Screen widgets, the Control Center buttons and Siri's status card.
public enum GlanceCopy {
    static var noStatus: String { tr("No status yet") }
    static var starting: String { tr("Starting") }
    static var running: String { tr("Running") }
    static var driving: String { tr("Driving") }
    static var doorOpen: String { tr("Door open") }
    static var trunkOpen: String { tr("Trunk open") }
    static var noReading: String { tr("No reading") }
    static var unavailable: String { tr("Not available right now") }
    static var wasLocked: String { tr("Was locked") }
    static var wasUnlocked: String { tr("Was unlocked") }
    /// What the app last did, for a car that can't say how its locks are.
    static var lockedByApp: String { tr("Locked by app") }
    static var unlockedByApp: String { tr("Unlocked by app") }
    static var sending: String { tr("Sending…") }
    static var done: String { tr("Sent") }
    static var failed: String { tr("Didn’t work") }
    static var unconfirmed: String { tr("Couldn’t confirm") }
    static var kilometresUnit: String { tr("km") }

    static func oldReading(_ date: Date?, now: Date) -> String {
        guard let date else { return noReading }
        return tr("Updated \(Formatting.relative(date, to: now))")
    }

    /// An old reading on the line above the clock, for example "Was 62%".
    static func oldValue(_ value: String) -> String { tr("Was \(value)") }

    #if DEBUG
    static var sampleStrings: [String] {
        let date = Date(timeIntervalSinceReferenceDate: 0)
        return [
            noStatus, starting, running, driving, doorOpen, trunkOpen, noReading, unavailable, wasLocked, wasUnlocked, lockedByApp, unlockedByApp, sending, done, failed, unconfirmed, kilometresUnit,
            oldReading(date, now: date.addingTimeInterval(3 * 3600)), oldValue("62%"),
        ] + CarSpot.allCases.map(\.title)
    }
    #endif
}

extension GlancePress.Status {
    public var symbolName: String {
        switch self {
        case .sending: "ellipsis"
        case .done: "checkmark"
        case .failed, .unconfirmed: "exclamationmark.triangle.fill"
        }
    }

    public var label: String {
        switch self {
        case .sending: GlanceCopy.sending
        case .done: GlanceCopy.done
        case .failed: GlanceCopy.failed
        case .unconfirmed: GlanceCopy.unconfirmed
        }
    }
}

extension CarSpot {
    /// The name in the widget's settings and for VoiceOver.
    public var title: String {
        switch self {
        case .lock, .unlock, .start, .panic, .trunk: command?.title ?? ""
        case .fuel: tr("Fuel")
        case .range: tr("Range")
        case .battery: tr("Battery")
        case .cabin: tr("Cabin temperature")
        }
    }
}
