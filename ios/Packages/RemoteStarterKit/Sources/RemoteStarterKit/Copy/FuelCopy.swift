import Foundation

extension Formatting {
    /// For example "154.6 ¢/L".
    public static func centsPerLitre(_ value: Double) -> String {
        tr("\(value.formatted(.number.precision(.fractionLength(1)))) ¢/L")
    }

    /// The text for a cost the relay couldn't work out because it has no price.
    public static var noPrice: String { tr("No price") }

    /// A cost, or "No price" when it is unknown.
    public static func currency(_ value: Decimal?) -> String {
        value.map { currency($0) } ?? noPrice
    }

    /// A price per litre, or "No price" when it is unknown.
    public static func centsPerLitre(_ value: Double?) -> String {
        value.map { centsPerLitre($0) } ?? noPrice
    }

    /// For example "154.6 cents per litre", for VoiceOver.
    public static func centsPerLitreSpoken(_ value: Double) -> String {
        tr("\(value.formatted(.number.precision(.fractionLength(1)))) cents per litre")
    }

    /// An amount for chart axes, with cents only when it has any, for example "$40" or "$0.50".
    public static func currencyCompact(_ value: Double) -> String {
        value.formatted(.currency(code: "CAD").locale(Locale(identifier: "en_CA")).precision(.fractionLength(value == value.rounded() ? 0 : 2)))
    }

    /// For example "38.2 L".
    public static func litres(_ value: Double) -> String {
        Measurement(value: value, unit: UnitVolume.liters)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(1))).locale(locale))
    }

    /// For example "7.2 L/100 km", from the system's fuel efficiency unit.
    public static func litresPer100Km(_ value: Double) -> String {
        Measurement(value: value, unit: UnitFuelEfficiency.litersPer100Kilometers)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(1))))
    }

    /// For example "12.4 km" for a trip or a day, and "1,677 km" for the total of a month, a year or all trips.
    public static func distanceKm(_ km: Double, isTotal: Bool = false) -> String {
        tr("\(distanceNumber(km, isTotal: isTotal)) km")
    }

    /// The same number without its unit. A total has no decimals unless it is under 1 km, and neither has zero.
    static func distanceNumber(_ km: Double, isTotal: Bool) -> String {
        km.formatted(.number.precision(.fractionLength(km < 0.05 || (isTotal && km >= 1) ? 0 : 1)).rounded(rule: .toNearestOrAwayFromZero))
    }

    /// A trip's distance with what its measurement can't promise, for example "12.4 km recorded" when readings were missing.
    public static func distance(km: Double, quality: DistanceQuality?) -> String {
        switch quality {
        case .unavailable: tr("Unavailable")
        case .incomplete: tr("\(distanceKm(km)) recorded")
        case .estimated: tr("\(distanceKm(km)) estimated")
        case .odometer, .legacy, nil: distanceKm(km)
        }
    }

    /// How long something took: "1 h 12 min", "12 min", or "45 s" under a minute. Our own words, because the system's read
    /// "1 hr, 12 mins." VoiceOver gets `durationSpoken`.
    public static func duration(_ seconds: TimeInterval) -> String {
        let seconds = wholeUnits(seconds)
        if seconds < 60 { return tr("\(seconds) s") }
        let hours = seconds / 3600
        let minutes = seconds / 60 % 60
        if hours == 0 { return duration(minutes: minutes) }
        return minutes == 0 ? tr("\(hours) h") : tr("\(hours) h \(minutes) min")
    }

    /// The same length in words, for example "1 hour, 12 minutes".
    public static func durationSpoken(_ seconds: TimeInterval) -> String {
        Duration.seconds(wholeUnits(seconds)).formatted(.units(allowed: [.hours, .minutes, .seconds], width: .wide))
    }

    /// Only whole minutes, or whole seconds under a minute. Rounded down, as a clock that runs on is.
    private static func wholeUnits(_ seconds: TimeInterval) -> Int {
        let seconds = max(0, Int(seconds))
        return seconds < 60 ? seconds : seconds / 60 * 60
    }

    /// For example "15 minutes".
    public static func minutes(_ value: Int) -> String {
        duration(minutes: value, width: .wide)
    }

    /// For example "150 m".
    public static func metres(_ value: Int) -> String {
        Measurement(value: Double(value), unit: UnitLength.meters)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))))
    }
}

extension TripGrouping {
    /// "Today", "Yesterday" or the weekday and date.
    public static func dayTitle(_ day: Date, now: Date, calendar: Calendar = .current) -> String {
        ActivitySections.title(for: day, now: now, calendar: calendar)
    }
}

extension FuelMethod {
    public var title: String {
        switch self {
        case .maf: tr("Car sensor")
        case .levelDelta: tr("Fuel gauge")
        case .estimate: tr("Typical use")
        case .unknown: tr("Unknown")
        }
    }

    /// What the method means, shown under the facts when the fuel wasn't measured.
    public var explanation: String? {
        switch self {
        case .maf: nil
        case .levelDelta: tr("Estimated from the change in the fuel gauge, which is only roughly accurate on a short trip.")
        case .estimate: tr("Estimated from the distance and a typical fuel use, because the car couldn’t measure it.")
        case .unknown: tr("The car couldn’t tell how much fuel this trip used.")
        }
    }
}

public enum TripsCopy {
    public static var title: String { tr("Trips") }
    public static var emptyTitle: String { tr("No trips yet") }
    public static var emptyDetail: String { tr("Trips show up here after you drive.") }
    public static var unknownPlace: String { tr("Unknown place") }
    public static var distance: String { tr("Distance") }
    public static var duration: String { tr("Duration") }
    public static var fuelUsed: String { tr("Fuel used") }
    public static var fuelEconomy: String { tr("Fuel economy") }
    public static var priceZone: String { tr("Price zone") }
    public static var price: String { tr("Price") }
    public static var cost: String { tr("Cost") }
    public static var fuelMethod: String { tr("Fuel source") }
    public static var maxSpeed: String { tr("Top speed") }
    public static var startLabel: String { tr("Start") }
    public static var endLabel: String { tr("End") }
    public static var loadFailed: String { tr("Couldn’t load trips") }
    public static var retry: String { tr("Retry") }
    public static var openInMapsUnavailable: String { tr("This fill-up has no location.") }
    /// Spoken for a row in the list, for example "From Halifax to Truro, at 8:15 AM, 12.4 km, $3.20".
    public static func rowLabel(from: String, to: String, time: String, distance: String, cost: String) -> String {
        tr("From \(from) to \(to), at \(time), \(distance), \(cost)")
    }
    public static func routeLabel(from: String, to: String, distance: String) -> String {
        tr("Route from \(from) to \(to), \(distance)")
    }

    #if DEBUG
    static var sampleStrings: [String] {
        var out = [title, emptyTitle, emptyDetail, unknownPlace, distance, duration, fuelUsed, fuelEconomy, priceZone, price, cost, fuelMethod, maxSpeed, startLabel, endLabel, loadFailed, retry, openInMapsUnavailable,
                   rowLabel(from: "A", to: "B", time: "8:15 AM", distance: "12.4 km", cost: "$3.20"), routeLabel(from: "A", to: "B", distance: "12.4 km"), Formatting.centsPerLitreSpoken(154.6), Formatting.currencyCompact(40)]
        for method in FuelMethod.allCases {
            out.append(method.title)
            if let explanation = method.explanation { out.append(explanation) }
        }
        for zone in PriceZone.allCases { out.append(zone.displayName) }
        out.append(contentsOf: [Formatting.centsPerLitre(154.6), Formatting.litres(38.2), Formatting.litresPer100Km(7.2), Formatting.distanceKm(12.4), Formatting.distance(km: 12.4, quality: .incomplete), Formatting.distance(km: 12.4, quality: .estimated), Formatting.distance(km: 0, quality: .unavailable), Formatting.duration(4320), Formatting.duration(3600), Formatting.duration(45), Formatting.minutes(15), Formatting.metres(150)])
        out.append(contentsOf: [TripGrouping.dayTitle(Date(timeIntervalSinceReferenceDate: 0), now: Date(timeIntervalSinceReferenceDate: 0))])
        return out
    }
    #endif
}

public enum FuelCopy {
    public static var title: String { tr("Fuel") }
    /// A week on the Fuel chart, for example "Week of Nov 8".
    public static func week(of start: String) -> String { tr("Week of \(start)") }
    public static var fillUps: String { tr("Fill-ups") }
    public static var estimated: String { tr("Estimated") }
    public static var noFillUps: String { tr("No fill-ups yet") }
    public static var noFillUpsDetail: String { tr("The app notices when you fill the tank and lists it here.") }
    public static var edit: String { tr("Edit") }
    public static var litres: String { tr("Litres") }
    public static var amountPaid: String { tr("Total paid") }
    public static var save: String { tr("Save") }
    public static var cancel: String { tr("Cancel") }
    public static var useEstimate: String { tr("Go back to the estimate") }
    public static var litresInvalid: String { tr("Enter litres above 0, up to \(Formatting.litres(RefuelEditDraft.maxLitres)).") }
    public static var amountInvalid: String { tr("Enter a total above $0, up to \(Formatting.currency(Decimal(RefuelEditDraft.maxTotal))).") }
    /// The relay refuses a new fill-up every time when it matches one that was already corrected.
    public static var alreadyListed: String { tr("Your relay refused this fill-up. It may already be in the list, where you can edit it.") }
    /// Why a fill-up wasn't saved.
    public static func saveFailed(_ error: RelayError, isNew: Bool) -> String {
        isNew && error == .rejected ? alreadyListed : error.message.sentences
    }
    /// A new fill-up can't be changed until it is confirmed, so this also says when it can.
    public static var saveUnconfirmed: String { tr("Couldn’t confirm the save. Save again to make sure. It won’t be saved twice, and you can correct it afterwards.") }
    /// For an existing fill-up. It follows both Save and Go back to the estimate, so it names neither.
    public static var changeUnconfirmed: String { tr("Couldn’t confirm the change. Try again.") }
    public static var deleteFailed: String { tr("Couldn’t delete the fill-up") }
    public static var deleteUnconfirmed: String { tr("Couldn’t confirm the delete") }
    /// Under the alert that a delete could not be confirmed, and where a list could not be loaded.
    public static var checkConnection: String { tr("Check your connection and try again.") }
    public static var retry: String { tr("Retry") }
    public static var section: String { tr("Section") }
    public static var layout: String { tr("Layout") }
    public static var period: String { tr("Period") }
    public static var show: String { tr("Show") }
    /// Spoken for a fill-up row, with "cents per litre" written out.
    public static func rowLabel(place: String, date: String, estimated: Bool, cost: String, litres: String, cents: Double?) -> String {
        let spoken = cents.map { Formatting.centsPerLitreSpoken($0) } ?? Formatting.noPrice
        return estimated
            ? tr("Estimated fill-up at \(place) on \(date), \(cost), \(litres), \(spoken)")
            : tr("\(place) on \(date), \(cost), \(litres), \(spoken)")
    }
    public static var tankBefore: String { tr("Tank before") }
    public static var tankAfter: String { tr("Tank after") }

    #if DEBUG
    static var sampleStrings: [String] {
        var out = [
            title, week(of: "Nov 8"), fillUps, estimated, noFillUps, noFillUpsDetail, edit, litres, amountPaid, save, cancel,
            useEstimate, litresInvalid, amountInvalid, period, show, tankBefore, tankAfter,
            alreadyListed, saveUnconfirmed, changeUnconfirmed, deleteFailed, deleteUnconfirmed, checkConnection, retry, section, layout,
            rowLabel(place: "Irving", date: "Dec 5", estimated: true, cost: "$62.00", litres: "40.0 L", cents: 154.6),
            rowLabel(place: "Irving", date: "Dec 5", estimated: false, cost: "$62.00", litres: "40.0 L", cents: 154.6),
        ]
        out.append(contentsOf: FuelPeriod.allCases.flatMap { [$0.title, $0.spanTitle] })
        out.append(contentsOf: FuelSeries.allCases.map(\.title))
        return out
    }
    #endif
}

public enum RunCopy {
    public static var section: String { tr("Run") }
    public static var runTime: String { tr("Run time") }
    public static var footnote: String {
        tr("Applies to your next start. Even with +5 min, a run never lasts more than \(Formatting.minutes(RunSettings.minutesRange.upperBound)).")
    }

    #if DEBUG
    static var sampleStrings: [String] { [section, runTime, footnote] }
    #endif
}

public enum ClimateCopy {
    public static var section: String { tr("Climate reminder") }
    public static var toggle: String { tr("Remind me to heat or cool the car") }
    public static var heatBelow: String { tr("Heat below") }
    public static var acAbove: String { tr("A/C above") }
    public static var mildDays: String { tr("Also on mild days") }
    public static var home: String { tr("Home") }
    public static var homeNotSet: String { tr("Not set") }
    public static var homeSet: String { tr("Set") }
    public static var radius: String { tr("Radius") }
    public static var useCarSpot: String { tr("Use the car’s current spot") }
    public static var done: String { tr("Done") }
    public static var homeFootnote: String { tr("The reminder is sent when you are inside this circle.") }
    public static var setHomeFootnote: String { tr("Tap the map to set your home.") }
    public static var footnote: String { tr("Tells you when it is cold or hot enough that starting the car early helps.") }
    public static var homeNeeded: String { tr("Set Home to get this reminder.") }
    public static var pinLabel: String { tr("Home") }
    public static var dragHint: String { tr("Touch the map to move home.") }

    #if DEBUG
    static var sampleStrings: [String] {
        [section, toggle, heatBelow, acAbove, mildDays, home, homeNotSet, homeSet, radius, useCarSpot, done, homeFootnote, setHomeFootnote, footnote, homeNeeded, pinLabel, dragHint]
    }
    #endif
}

public enum FuelPriceCopy {
    public static var section: String { tr("Fuel price") }
    public static var manual: String { tr("Price outside Nova Scotia") }
    public static var manualFootnote: String {
        let range = ManualFuelPrice.range
        return tr("In cents per litre, from \(Int(range.lowerBound)) to \(Int(range.upperBound)). Used for trips outside Nova Scotia, where the regulator doesn’t publish a price. Without one, those trips show no cost.")
    }
    public static var notSet: String { tr("None") }
    /// The date keeps together when the line breaks.
    public static func effective(_ date: Date) -> String {
        let day = date.formatted(date: .abbreviated, time: .omitted).replacing(" ", with: "\u{A0}")
        return tr("Regular unleaded, effective \(day)")
    }
    public static var noPrices: String { tr("Prices will load when your relay is reachable.") }
    public static var relayHasNoPrices: String { tr("Your relay has no prices yet.") }

    #if DEBUG
    static var sampleStrings: [String] {
        [section, manual, manualFootnote, notSet, effective(Date(timeIntervalSinceReferenceDate: 0)), noPrices, relayHasNoPrices]
    }
    #endif
}

public enum ReminderCopy {
    public static var section: String { tr("Reminders") }
    public static var walkAway: String { tr("If I walk away unlocked") }
    public static func walkAwayChoice(_ action: WalkAwayAction) -> String {
        switch action {
        case .off: off
        case .remind: tr("Remind me")
        case .lock: tr("Lock it")
        }
    }
    public static var autoLockFootnote: String { tr("With Lock it, the car locks once you’re about 100 m away, if the engine is off and the doors and trunk aren’t known to be open. It does that too when the car can’t tell if it’s locked. If notifications are on, you’re told when it locks, when something is open, or when the car doesn’t answer.") }
    public static var walkAwayFootnote: String { tr("Needs location access set to Always, so the app can tell when you leave the car.") }
    public static var stillUnlocked: String { tr("Still unlocked after parking") }
    public static var off: String { tr("Off") }
    public static var alwaysLocationNeeded: String { tr("Set location to Always in Settings") }

    #if DEBUG
    static var sampleStrings: [String] {
        WalkAwayAction.allCases.map(walkAwayChoice) + [section, walkAway, autoLockFootnote, walkAwayFootnote, stillUnlocked, off, alwaysLocationNeeded, Formatting.minutes(5)]
    }
    #endif
}

public enum WeatherDetailCopy {
    public static var outside: String { tr("Outside temperature") }
    public static var cabinTemperature: String { tr("Cabin temperature") }
    public static var unknown: String { tr("Unknown") }
    public static func cabinUpdated(_ date: Date, now: Date) -> String { tr("Cabin reading from \(Formatting.relative(date, to: now))") }

    #if DEBUG
    static var sampleStrings: [String] {
        let date = Date(timeIntervalSinceReferenceDate: 0)
        return [outside, cabinTemperature, unknown, cabinUpdated(date, now: date.addingTimeInterval(240))]
    }
    #endif
}

/// The More menu entries that open the new screens.
public enum MoreMenuCopy {
    public static var trips: String { tr("Trips") }
    public static var fuel: String { tr("Fuel") }
}

/// The rows of the weather popover.
public struct WeatherDetail: Equatable, Sendable {
    public struct Row: Equatable, Sendable, Identifiable {
        public var id: String { title }
        public var title: String
        public var value: String
        /// The cabin rows are unknown until the car has a reading.
        public var isUnknown: Bool
    }

    public var rows: [Row]
    public var footnote: String?

    public static func make(weather: WeatherSnapshot?, cabin: CabinReading?, now: Date) -> WeatherDetail {
        let unknown = WeatherDetailCopy.unknown
        let outside = weather.map { Formatting.temperature($0.temperature) }
        return WeatherDetail(
            rows: [
                Row(title: WeatherDetailCopy.outside, value: outside ?? unknown, isUnknown: outside == nil),
                Row(
                    title: WeatherDetailCopy.cabinTemperature,
                    value: cabin.map { Formatting.temperature(Measurement(value: $0.temperatureC, unit: .celsius)) } ?? unknown,
                    isUnknown: cabin == nil
                ),
            ],
            footnote: cabin.map { WeatherDetailCopy.cabinUpdated($0.observedAt, now: now) }
        )
    }
}

/// The Fuel screen's Zones map and the fill-up history.
public enum ZonesCopy {
    public static var costs: String { tr("Costs") }
    public static var zones: String { tr("Zones") }
    public static var list: String { tr("List") }
    public static var map: String { tr("Map") }
    public static var station: String { tr("Station") }
    public static var date: String { tr("Date") }
    public static var litresLabel: String { tr("Litres") }
    public static var perLitre: String { tr("Price per litre") }
    public static var openInMaps: String { tr("Open in Maps") }
    public static var selectZone: String { tr("Tap a zone to see its price.") }
    public static var mapLabel: String { tr("Price zone map") }
    public static var fillUpsMapLabel: String { tr("Fill-up map") }
    public static var fillUpDetails: String { tr("Fill-up") }
    public static var priceNotLoaded: String { tr("No price for this zone yet.") }
    public static var lowestPrice: String { tr("Lowest price") }
    public static func zoneLine(_ zone: Int) -> String { tr("Zone \(zone)") }
    /// Spoken for a zone label on the map, for example "Zone 2, 142.9 cents per litre".
    public static func zoneButton(_ zone: Int, cents: Double?) -> String {
        guard let cents else { return tr("Zone \(zone), no price yet") }
        return tr("Zone \(zone), \(Formatting.centsPerLitreSpoken(cents))")
    }
    public static func fillUpMapStation(_ station: String) -> String { tr("Fill-up map, \(station)") }

    #if DEBUG
    static var sampleStrings: [String] {
        [costs, zones, list, map, station, date, litresLabel, perLitre, openInMaps, selectZone, mapLabel,
         fillUpsMapLabel, fillUpDetails, priceNotLoaded, lowestPrice, zoneLine(1), zoneButton(1, cents: 150), zoneButton(1, cents: nil), fillUpMapStation("Irving")]
    }
    #endif
}
