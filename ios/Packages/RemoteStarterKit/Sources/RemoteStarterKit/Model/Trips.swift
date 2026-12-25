import Foundation

/// A GPS point with its accuracy, as the car reports it.
public struct GPSPoint: Sendable, Hashable, Codable {
    public var lat: Double
    public var lon: Double
    public var accuracyM: Double

    public init(lat: Double, lon: Double, accuracyM: Double = 10) {
        self.lat = lat
        self.lon = lon
        self.accuracyM = accuracyM
    }

    public init(_ coordinate: Coordinate, accuracyM: Double = 10) {
        self.init(lat: coordinate.latitude, lon: coordinate.longitude, accuracyM: accuracyM)
    }

    public var coordinate: Coordinate { Coordinate(latitude: lat, longitude: lon) }
}

/// A Nova Scotia fuel price zone, or anywhere else.
public enum PriceZone: Sendable, Hashable, Codable, CaseIterable {
    case zone(Int)
    case outOfProvince

    /// Zones 1 through 6, in order.
    public static let provincial: [PriceZone] = (1...6).map { .zone($0) }
    public static var allCases: [PriceZone] { provincial + [.outOfProvince] }

    /// 1 through 6, or 0 for outside the province. 0 is only this app's stored number (this type's
    /// `Codable`): the relay sends `null` for a trip outside the province, which the relay mapping reads as `.outOfProvince`.
    public var number: Int {
        switch self {
        case .zone(let n): n
        case .outOfProvince: 0
        }
    }

    public init(number: Int) {
        self = (1...6).contains(number) ? .zone(number) : .outOfProvince
    }

    public init(from decoder: any Decoder) throws {
        self.init(number: try decoder.singleValueContainer().decode(Int.self))
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(number)
    }

    public var displayName: String {
        switch self {
        case .zone(let zone): tr("Zone \(zone)")
        case .outOfProvince: tr("Outside Nova Scotia")
        }
    }
}

/// The lowest regular unleaded price in a zone, in cents per litre.
public struct FuelPrice: Sendable, Hashable, Codable, Identifiable {
    public var zone: PriceZone
    public var centsPerLitre: Double
    public var effectiveDate: Date

    public var id: Int { zone.number }

    public init(zone: PriceZone, centsPerLitre: Double, effectiveDate: Date) {
        self.zone = zone
        self.centsPerLitre = centsPerLitre
        self.effectiveDate = effectiveDate
    }
}

/// The price used outside Nova Scotia, which the regulator doesn't publish. `AppSettings.manualFuelPrice` is nil until the user sets one.
public struct ManualFuelPrice: Sendable, Hashable, Codable {
    public static let range: ClosedRange<Double> = 50...500

    public var centsPerLitre: Double

    public init(centsPerLitre: Double) {
        self.centsPerLitre = Self.clamp(centsPerLitre)
    }

    public static func clamp(_ value: Double) -> Double {
        min(max(value, range.lowerBound), range.upperBound)
    }

    /// The price to keep once typing is finished: none for an empty field, and the old one for a number outside the range,
    /// such as a price in dollars.
    public static func afterTyping(_ typed: Double?, old: ManualFuelPrice?) -> ManualFuelPrice? {
        guard let typed else { return nil }
        return range.contains(typed) ? ManualFuelPrice(centsPerLitre: typed) : old
    }
}

/// How the fuel used on a trip was worked out.
public enum FuelMethod: String, Sendable, Hashable, Codable, CaseIterable {
    /// Measured by the mass air flow sensor.
    case maf
    /// The change in the tank level.
    case levelDelta
    /// Distance times a typical consumption.
    case estimate
    case unknown
}

public struct Trip: Sendable, Hashable, Codable, Identifiable {
    public var id: UUID
    /// What the trip's fuel cost when it went into the tank. nil when that is unknown.
    public var inventoryCostCAD: Decimal?
    public var averageCentsPerLitre: Double?
    /// The relay's `trip_id`. nil for a trip the relay hasn't numbered.
    public var relayID: UInt32?
    public var start: Date
    public var end: Date
    public var startPoint: GPSPoint?
    public var endPoint: GPSPoint?
    public var startPlace: String?
    public var endPlace: String?
    public var distanceKm: Double
    /// nil for a trip saved on this phone before the app kept it.
    public var distanceQuality: DistanceQuality?
    public var fuelUsedL: Double
    public var fuelMethod: FuelMethod
    public var priceZone: PriceZone
    /// nil when the relay has no price for the trip (it sends null).
    public var centsPerLitre: Double?
    /// nil when the price, and so the cost, is unknown.
    public var costCAD: Decimal?
    public var maxSpeedKmh: Double

    public init(
        id: UUID = UUID(), relayID: UInt32? = nil, start: Date, end: Date, startPoint: GPSPoint? = nil, endPoint: GPSPoint? = nil,
        startPlace: String? = nil, endPlace: String? = nil, distanceKm: Double, fuelUsedL: Double,
        fuelMethod: FuelMethod, priceZone: PriceZone, centsPerLitre: Double?, costCAD: Decimal? = nil,
        maxSpeedKmh: Double
    ) {
        self.id = id
        self.relayID = relayID
        self.start = start
        self.end = end
        self.startPoint = startPoint
        self.endPoint = endPoint
        self.startPlace = startPlace
        self.endPlace = endPlace
        self.distanceKm = distanceKm
        self.fuelUsedL = fuelUsedL
        self.fuelMethod = fuelMethod
        self.priceZone = priceZone
        self.centsPerLitre = centsPerLitre
        self.costCAD = costCAD ?? centsPerLitre.map { FuelCost.cad(litres: fuelUsedL, centsPerLitre: $0) }
        self.maxSpeedKmh = maxSpeedKmh
    }

    public var duration: TimeInterval { max(0, end.timeIntervalSince(start)) }
    public var distanceText: String { Formatting.distance(km: distanceKm, quality: distanceQuality) }

    /// nil when the trip is too short to divide by.
    public var litresPer100Km: Double? {
        distanceKm >= 0.1 ? fuelUsedL / distanceKm * 100 : nil
    }
}

public struct Refuel: Sendable, Hashable, Codable, Identifiable {
    public var id: UUID
    public var inventoryCostCAD: Decimal?
    public var averageCentsPerLitre: Double?
    /// The relay's `refuel_id`. nil for a fill-up the relay hasn't numbered.
    public var relayID: UInt64?
    public var date: Date
    public var location: GPSPoint?
    public var place: String?
    public var pctBefore: Double
    public var pctAfter: Double
    public var estimatedLitres: Double
    public var priceZone: PriceZone
    /// nil when the relay has no price for the fill-up.
    public var centsPerLitre: Double?
    /// nil when the price is unknown.
    public var estimatedCostCAD: Decimal?
    public var actualLitres: Double?
    public var actualTotalCAD: Decimal?
    /// The gas station found near the fill-up. nil until it has been looked up.
    public var stationName: String?
    /// The `MKMapItem.Identifier` of the station, so Maps can open it. nil when only an address was found, or when Maps
    /// gave the station no identifier.
    public var stationID: String?

    public init(
        id: UUID = UUID(), relayID: UInt64? = nil, date: Date, location: GPSPoint? = nil, place: String? = nil, pctBefore: Double, pctAfter: Double,
        estimatedLitres: Double, priceZone: PriceZone, centsPerLitre: Double?, estimatedCostCAD: Decimal? = nil,
        actualLitres: Double? = nil, actualTotalCAD: Decimal? = nil, stationName: String? = nil, stationID: String? = nil
    ) {
        self.stationName = stationName
        self.stationID = stationID
        self.id = id
        self.relayID = relayID
        self.date = date
        self.location = location
        self.place = place
        self.pctBefore = pctBefore
        self.pctAfter = pctAfter
        self.estimatedLitres = estimatedLitres
        self.priceZone = priceZone
        self.centsPerLitre = centsPerLitre
        self.estimatedCostCAD = estimatedCostCAD ?? centsPerLitre.map { FuelCost.cad(litres: estimatedLitres, centsPerLitre: $0) }
        self.actualLitres = actualLitres
        self.actualTotalCAD = actualTotalCAD
    }

    /// True until the user enters what the receipt says.
    public var isEstimated: Bool { actualTotalCAD == nil && actualLitres == nil }
    /// The receipt's total when set, otherwise the estimate. nil when neither is known.
    public var displayedCostCAD: Decimal? {
        if let actualTotalCAD { return actualTotalCAD }
        if let actualLitres, let centsPerLitre {
            return resolvedTotalCAD ?? Decimal(actualLitres) * Decimal(centsPerLitre) / 100
        }
        return estimatedCostCAD
    }
    // Relay-derived values remain separate from receipt inputs, including during later edits.
    var resolvedTotalCAD: Decimal?
    var resolvedLitres: Double?
    public var displayedLitres: Double {
        if let actualLitres { return actualLitres }
        if let resolvedLitres { return resolvedLitres }
        if let actualTotalCAD, let centsPerLitre, centsPerLitre > 0 {
            return (NSDecimalNumber(decimal: actualTotalCAD).doubleValue * 100_000 / centsPerLitre).rounded() / 1000
        }
        return estimatedLitres
    }
    public var displayedVolumeText: String {
        displayedLitres > 0 ? Formatting.litres(displayedLitres) : tr("Unavailable")
    }
    /// The station's name, or the town the car reported.
    public var displayedPlace: String? { stationName ?? place }
    /// What was paid per litre: the receipt's total over its litres when both are known, otherwise the zone price. nil when unknown.
    public var displayedCentsPerLitre: Double? {
        guard let total = actualTotalCAD, actualLitres != nil || centsPerLitre == nil else { return centsPerLitre }
        let litres = displayedLitres
        guard litres > 0 else { return nil }
        return NSDecimalNumber(decimal: total).doubleValue / litres * 100
    }
    /// The price per litre line under the litres in the fill-up list. nil when neither the cost nor the price is known,
    /// because the row's total already says "No price".
    public var rowPerLitreText: String? {
        displayedCentsPerLitre == nil && displayedCostCAD == nil ? nil : Formatting.centsPerLitre(displayedCentsPerLitre)
    }
}

/// A gas station near a fill-up.
public struct GasStation: Sendable, Hashable, Codable {
    public var name: String
    /// `MKMapItem.Identifier.rawValue`. nil when the name is only an address from reverse geocoding, or when Maps gave the
    /// station no identifier.
    public var identifier: String?

    public init(name: String, identifier: String? = nil) {
        self.name = name
        self.identifier = identifier
    }
}

public enum FuelCost {
    /// Litres times the price, rounded to the cent.
    public static func cad(litres: Double, centsPerLitre: Double) -> Decimal {
        let raw = Decimal(litres) * Decimal(centsPerLitre) / 100
        var value = raw
        var rounded = Decimal()
        NSDecimalRound(&rounded, &value, 2, .plain)
        return rounded
    }
}

/// A validated edit of a refuel from its receipt.
public struct RefuelEditDraft: Sendable, Hashable {
    public var litresText: String
    public var totalText: String

    public init(litresText: String = "", totalText: String = "") {
        self.litresText = litresText
        self.totalText = totalText
    }

    public init(refuel: Refuel) {
        let litres = refuel.actualLitres
        let total = refuel.actualTotalCAD
        self.init(
            litresText: litres.map { String(format: "%.2f", $0) } ?? "",
            totalText: total.map { String(format: "%.2f", NSDecimalNumber(decimal: $0).doubleValue) } ?? ""
        )
    }

    private static func parse(_ text: String) -> Double? {
        let cleaned = text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ".")
        return Double(cleaned)
    }

    public var litres: Double? { Self.parse(litresText) }
    public var total: Decimal? { Self.parse(totalText).map { Decimal(string: String(format: "%.2f", $0)) ?? Decimal($0) } }

    public static let maxLitres = 300.0
    public static let maxTotal = 1000.0

    public var litresIsValid: Bool { litres.map { $0 > 0 && $0 <= Self.maxLitres } ?? false }
    public var totalIsValid: Bool { Self.parse(totalText).map { $0 > 0 && $0 <= Self.maxTotal } ?? false }
    /// A field left empty is nil, which clears that value. Each field that has text must be valid, and at least one must have text.
    public var isValid: Bool {
        let litresEmpty = litresText.trimmingCharacters(in: .whitespaces).isEmpty
        let totalEmpty = totalText.trimmingCharacters(in: .whitespaces).isEmpty
        if litresEmpty && totalEmpty { return false }
        return (litresEmpty || litresIsValid) && (totalEmpty || totalIsValid)
    }
}

/// What came of adding, correcting or deleting a fill-up.
public enum RefuelChange: Sendable, Hashable {
    case done
    /// The relay didn't make the change, for this reason.
    case failed(RelayError)
    /// The relay gave no clear answer, so the change may have been made. Making the same change again is safe.
    case unconfirmed
}
