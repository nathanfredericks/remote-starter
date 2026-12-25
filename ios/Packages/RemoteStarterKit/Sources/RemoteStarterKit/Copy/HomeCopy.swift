import Foundation

// MARK: - Formatting used by the Home screen

extension Formatting {
    /// For example "62%". Locale aware. A half rounds up, as `rounded()` does where the number is drawn without its unit.
    public static func percent(_ value: Double) -> String {
        (value / 100).formatted(.percent.precision(.fractionLength(0)).rounded(rule: .toNearestOrAwayFromZero))
    }

    /// For example "34 km/h". Metric, as provided.
    public static func speed(kmh: Double) -> String {
        Measurement(value: kmh, unit: UnitSpeed.kilometersPerHour)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))).locale(locale))
    }

    /// For example "410 km". Metric, as provided.
    public static func kilometres(_ value: Int) -> String {
        Measurement(value: Double(value), unit: UnitLength.kilometers)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))))
    }

    /// Whole minutes in the shortest or the spoken form: "5 min" or "5 minutes". One helper for every duration on Home.
    public static func duration(minutes value: Int, width: Measurement<UnitDuration>.FormatStyle.UnitWidth = .abbreviated) -> String {
        // The system's abbreviated minutes read "5 mins", so the short form is our own "5 min".
        if width == .abbreviated { return tr("\(value) min") }
        return Measurement(value: Double(value), unit: UnitDuration.minutes)
            .formatted(.measurement(width: width, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))))
    }

    /// How long ago, in the short style and without "ago": "12 min", "3 hr" or "2 days".
    public static func shortElapsed(since date: Date, now: Date) -> String {
        let minutes = max(1, Int((now.timeIntervalSince(date) / 60).rounded(.down)))
        if minutes < 60 { return duration(minutes: minutes) }
        if minutes < 24 * 60 { return tr("\(minutes / 60) hr") }
        let days = minutes / (24 * 60)
        return days == 1 ? tr("1 day") : tr("\(days) days")
    }

    /// For example "−18°C", with an ASCII hyphen. Celsius, as provided. A half rounds as in `percent`.
    public static func temperature(_ value: Measurement<UnitTemperature>) -> String {
        // Rounded here, and `+ 0` turns -0 into 0, or -0.4 would read "-0°C".
        Measurement(value: value.value.rounded() + 0, unit: value.unit).formatted(.measurement(
            width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))
        ).locale(locale))
    }

    /// For example "12.6 volts", for VoiceOver.
    public static func voltsSpoken(_ value: Double) -> String {
        Measurement(value: value, unit: UnitElectricPotentialDifference.volts)
            .formatted(.measurement(width: .wide, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(1))))
    }

    /// Each coordinate on its own line, for example "37.3318° N" and "122.0312° W".
    public static func coordinateParts(_ coordinate: Coordinate) -> (latitude: String, longitude: String) {
        func part(_ value: Double, positive: String, negative: String) -> String {
            let number = abs(value).formatted(.number.precision(.fractionLength(4)))
            return "\(number)° \(value >= 0 ? positive : negative)"
        }
        return (part(coordinate.latitude, positive: "N", negative: "S"), part(coordinate.longitude, positive: "E", negative: "W"))
    }
}

// MARK: - Home copy

extension LocationCopy {
    /// The first minute isn't counted in seconds, which would change the words, and their length, all the time.
    public static func parked(_ date: Date, now: Date = .now) -> String {
        now.timeIntervalSince(date) < 60 ? tr("Parked just now") : tr("Parked \(Formatting.relative(date, to: now))")
    }

    public static func lastFix(_ date: Date, now: Date = .now) -> String {
        now.timeIntervalSince(date) < 60 ? tr("Last fix just now") : tr("Last fix \(Formatting.relative(date, to: now))")
    }

    public static var marker: String { tr("Your car") }
}

public enum HomeCopy {
    public static var activity: String { tr("Activity") }
    public static var settings: String { tr("Settings") }
    public static var scenarios: String { tr("Scenarios") }
    public static var weather: String { tr("Weather") }
    public static var keyFob: String { tr("Key fob") }
    public static var sending: String { tr("Spoken value while sending") }

    /// VoiceOver prefix for a flagged fact, for example "Warning, 8% fuel".
    public static func warning(_ fact: String) -> String { tr("Warning, \(fact)") }

    /// A countdown for VoiceOver at minute granularity, for example "24 minutes left", so it isn't re-announced every second.
    public static func spokenTimeLeft(_ remaining: TimeInterval) -> String {
        tr("Spoken time left \(spokenMinutes(remaining))")
    }

    /// Whole minutes, rounded up, for example "2 minutes".
    public static func spokenMinutes(_ remaining: TimeInterval) -> String {
        let minutes = max(1, Int((max(0, remaining) / 60).rounded(.up)))
        return Formatting.duration(minutes: minutes, width: .wide)
    }

    /// What VoiceOver says when a command is confirmed.
    public static func announcement(confirmed kind: VehicleCommand.Kind) -> String? {
        switch kind {
        case .lock: tr("Locked")
        case .unlock: tr("Unlocked")
        case .start: tr("Run started")
        case .stop: tr("Run stopped")
        case .panicPress: tr("Panic button pressed")
        case .trunkRelease: tr("Trunk opened")
        case .extendRun: tr("Added more time.")
        case .requestStatus, .otaBegin, .otaAbort, .enableBleOta: nil
        }
    }

    /// Alternative names for Voice Control and Switch Control.
    public static func inputLabels(for kind: VehicleCommand.Kind) -> [String] {
        switch kind {
        case .start: [kind.title, tr("Start engine")]
        case .stop: [kind.title, tr("Stop engine")]
        case .lock: [kind.title, tr("Lock car")]
        case .unlock: [kind.title, tr("Unlock car")]
        case .trunkRelease: [kind.title, tr("Open trunk")]
        case .panicPress: [kind.title, tr("Find my car")]
        default: [kind.title]
        }
    }

    /// What a double tap on the slider does, for VoiceOver users, who don't slide it.
    public static func activationHint(for kind: VehicleCommand.Kind) -> String {
        kind == .stop ? tr("Stops the engine") : tr("Starts the engine")
    }

    #if DEBUG
    /// Every static string, with samples for the dynamic ones, for the catalog tests.
    static var sampleStrings: [String] {
        let date = Date(timeIntervalSinceReferenceDate: 0)
        var out = [
            activity, settings, scenarios, weather,
            activationHint(for: .start), activationHint(for: .stop),
            Formatting.voltsSpoken(12.6),
            LocationCopy.parked(date), LocationCopy.lastFix(date),
            LocationCopy.marker,
            keyFob, sending, warning("8% fuel"), spokenTimeLeft(1452),
            Formatting.percent(62),
            Formatting.temperature(Measurement(value: -18, unit: .celsius)),
        ]
        for kind in VehicleCommand.Kind.allCases {
            if let text = announcement(confirmed: kind) { out.append(text) }
            out.append(contentsOf: inputLabels(for: kind))
        }
        let parts = Formatting.coordinateParts(PreviewFixtures.parkedCoordinate)
        out.append(contentsOf: [parts.latitude, parts.longitude])
        return out
    }
    #endif
}

// MARK: - Symbols

extension VehicleCommand.Kind {
    /// Lock and Unlock read as a fob: the control matching the current lock state is filled, the other is an outline.
    public func fobSymbolName(isCurrent: Bool) -> String {
        switch self {
        case .lock: isCurrent ? "lock.fill" : "lock"
        case .unlock: isCurrent ? "lock.open.fill" : "lock.open"
        default: symbolName
        }
    }
}

extension CommandFeedback {
    public var symbolName: String {
        switch self {
        case .refused: "hand.raised"
        case .faultAborted: "exclamationmark.triangle"
        case .timeoutUnknown: "questionmark.circle"
        case .authenticationFailed, .authenticationUnavailable: "faceid"
        case .relay: "wifi.exclamationmark"
        }
    }
}
