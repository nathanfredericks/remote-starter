import Foundation

/// Titles and symbols for rows the store writes to the activity log.
public enum ActivityEntries {
    public static func confirmed(_ kind: VehicleCommand.Kind, at date: Date) -> ActivityEntry? {
        let spec: (ActivityKind, String, String)? = switch kind {
        case .lock: (.locked, "lock.fill", tr("Doors locked"))
        case .unlock: (.unlocked, "lock.open.fill", tr("Doors unlocked"))
        case .trunkRelease: (.trunkOpened, "car.side.rear.open", tr("Trunk opened"))
        case .panicPress: (.panicPressed, "speaker.wave.3.fill", tr("Panic button pressed"))
        case .stop: (.engineStopped, "power", tr("Engine stopped"))
        default: nil
        }
        guard let spec else { return nil }
        return ActivityEntry(date: date, kind: spec.0, symbolName: spec.1, title: spec.2)
    }

    public static func engineStarted(at date: Date) -> ActivityEntry {
        ActivityEntry(date: date, kind: .engineStarted, symbolName: "power", title: tr("Engine started"))
    }

    public static func refused(_ reason: RefusalReason, command: VehicleCommand.Kind, at date: Date) -> ActivityEntry {
        ActivityEntry(
            date: date, kind: .refused, symbolName: "hand.raised",
            title: command == .start ? tr("Start refused") : tr("Command refused"),
            detail: reason.message(for: command).title
        )
    }

    public static func fault(_ code: FaultCode, at date: Date) -> ActivityEntry {
        ActivityEntry(date: date, kind: .fault, symbolName: "exclamationmark.triangle", title: code.headline, detail: code.message.title)
    }

    public static func unconfirmed(at date: Date) -> ActivityEntry {
        ActivityEntry(
            date: date, kind: .unconfirmed, symbolName: "questionmark.circle",
            title: tr("Couldn’t confirm"), detail: tr("The car may not have received the command.")
        )
    }

    public static func alert(_ alert: AlertEvent, at date: Date) -> ActivityEntry {
        let message = alert.message
        return ActivityEntry(date: date, kind: alert.activityKind, symbolName: alert.symbolName, title: message.title, detail: message.detail)
    }

    /// `isUnlocked` is false when the car couldn't say if it was locked.
    public static func walkAwayReminder(isUnlocked: Bool, at date: Date) -> ActivityEntry {
        ActivityEntry(
            date: date, kind: .walkAwayReminder, symbolName: isUnlocked ? "lock.open.fill" : "lock.slash",
            title: tr("Reminded you to lock"),
            detail: isUnlocked ? tr("You walked away with the car unlocked.") : tr("You walked away, and the car can’t tell if it’s locked.")
        )
    }

    #if DEBUG
    /// Every static title, for the catalog scan.
    static var sampleStrings: [String] {
        let date = Date(timeIntervalSinceReferenceDate: 0)
        var out: [String] = []
        for kind in VehicleCommand.Kind.allCases {
            if let entry = confirmed(kind, at: date) { out.append(entry.title) }
        }
        for entry in [
            engineStarted(at: date), refused(.brakePressed, command: .start, at: date),
            refused(.brakePressed, command: .lock, at: date), unconfirmed(at: date), walkAwayReminder(isUnlocked: true, at: date), walkAwayReminder(isUnlocked: false, at: date),
        ] {
            out.append(entry.title)
            if let detail = entry.detail { out.append(detail) }
        }
        return out
    }
    #endif
}
