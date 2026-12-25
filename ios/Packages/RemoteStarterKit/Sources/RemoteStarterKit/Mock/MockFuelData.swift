#if DEBUG
import Foundation

/// Believable Nova Scotia driving for the mock. Two years of trips repeat every six weeks: around central Halifax,
/// to Truro and Bridgewater, and once to New Brunswick. The last five weeks have a fill-up about every 10 days, the last 12 days a remote start
/// each. The same `now` always makes the same data. The fill-ups have to cover the driving, or the tank runs dry.
public enum MockFuelData {
    /// What fuel costs in Halifax, in cents per litre.
    static let homePrice = 154.0
    /// Regular unleaded in cents per litre.
    public static let zonePrices: [Int: Double] = [1: homePrice, 2: 154.6, 3: 155.0, 4: 155.1, 5: 155.1, 6: 155.9]

    struct Place {
        var name: String
        var lat: Double
        var lon: Double
        var zone: PriceZone
        var point: GPSPoint { GPSPoint(lat: lat, lon: lon, accuracyM: 8) }
    }

    static let citadelHill = Place(name: "Citadel Hill", lat: 44.6476, lon: -63.5806, zone: .zone(1))
    static let dartmouth = Place(name: "Dartmouth", lat: 44.6658, lon: -63.5669, zone: .zone(1))
    static let bedford = Place(name: "Bedford", lat: 44.7325, lon: -63.6556, zone: .zone(1))
    static let airport = Place(name: "Halifax Airport", lat: 44.8808, lon: -63.5086, zone: .zone(1))
    static let bridgewater = Place(name: "Bridgewater", lat: 44.3780, lon: -64.5190, zone: .zone(2))
    static let truro = Place(name: "Truro", lat: 45.3647, lon: -63.2802, zone: .zone(5))
    static let moncton = Place(name: "Moncton", lat: 46.0878, lon: -64.7782, zone: .outOfProvince)

    /// The price list, effective the most recent Friday at or before `now`.
    public static func prices(now: Date, calendar: Calendar = .current) -> [FuelPrice] {
        let today = calendar.startOfDay(for: now)
        let weekday = calendar.component(.weekday, from: today)
        let daysSinceFriday = (weekday - 6 + 7) % 7
        let effective = calendar.date(byAdding: .day, value: -daysSinceFriday, to: today) ?? today
        return PriceZone.provincial.map { zone in
            FuelPrice(zone: zone, centsPerLitre: zonePrices[zone.number] ?? 155.0, effectiveDate: effective)
        }
    }

    /// A small deterministic generator, so the data never changes between launches.
    struct Lcg {
        var state: UInt64
        mutating func next() -> Double {
            state = state &* 6364136223846793005 &+ 1442695040888963407
            return Double(state >> 11) / Double(1 << 53)
        }
    }

    private struct Leg {
        var from: Place
        var to: Place
        var distanceKm: Double
        var highway: Bool
    }

    private static let legs: [Leg] = [
        Leg(from: citadelHill, to: dartmouth, distanceKm: 5.6, highway: false),
        Leg(from: dartmouth, to: citadelHill, distanceKm: 5.7, highway: false),
        Leg(from: citadelHill, to: bedford, distanceKm: 14.2, highway: false),
        Leg(from: bedford, to: citadelHill, distanceKm: 14.4, highway: false),
        Leg(from: citadelHill, to: airport, distanceKm: 34.5, highway: true),
        Leg(from: airport, to: citadelHill, distanceKm: 34.8, highway: true),
        Leg(from: citadelHill, to: bridgewater, distanceKm: 101.0, highway: true),
        Leg(from: bridgewater, to: citadelHill, distanceKm: 101.6, highway: true),
        Leg(from: citadelHill, to: truro, distanceKm: 98.0, highway: true),
        Leg(from: truro, to: citadelHill, distanceKm: 98.6, highway: true),
    ]

    public static func trips(now: Date, manualPrice: Double? = 158.9, calendar: Calendar = .current) -> [Trip] {
        var rng = Lcg(state: 20_261_206)
        var trips: [Trip] = []
        let today = calendar.startOfDay(for: now)
        let prices = Dictionary(uniqueKeysWithValues: Self.prices(now: now, calendar: calendar).map { ($0.zone.number, $0.centsPerLitre) })

        func make(_ leg: Leg, on day: Date, hour: Double) -> Trip? {
            guard let start = calendar.date(byAdding: .second, value: Int(hour * 3600), to: day), start < now else { return nil }
            let speed = leg.highway ? 82.0 + rng.next() * 8 : 38.0 + rng.next() * 8
            let minutes = leg.distanceKm / speed * 60
            let end = start.addingTimeInterval(minutes * 60)
            let per100 = (leg.highway ? 6.1 : 7.4) + rng.next() * 0.8
            let litres = leg.distanceKm * per100 / 100
            let zone = leg.from.zone
            let cents: Double? = zone == .outOfProvince ? manualPrice : prices[zone.number] ?? 155.0
            let method: FuelMethod = rng.next() < 0.78 ? .maf : (rng.next() < 0.7 ? .levelDelta : .estimate)
            return Trip(
                start: start, end: end, startPoint: leg.from.point, endPoint: leg.to.point,
                startPlace: leg.from.name, endPlace: leg.to.name, distanceKm: leg.distanceKm,
                fuelUsedL: (litres * 100).rounded() / 100, fuelMethod: method, priceZone: zone, centsPerLitre: cents,
                maxSpeedKmh: leg.highway ? 108 + (rng.next() * 6).rounded() : 62 + (rng.next() * 8).rounded()
            )
        }

        // Back to before the start of last year, so the distance history can compare this year with it.
        for dayOffset in 0..<(18 * 42) {
            // Two months off the road, so the distance history has a month without trips.
            if (400..<462).contains(dayOffset) { continue }
            guard let day = calendar.date(byAdding: .day, value: -dayOffset, to: today) else { continue }
            let weekday = calendar.component(.weekday, from: day)
            let isWeekend = weekday == 1 || weekday == 7
            var dayLegs: [(Leg, Double)] = []
            switch dayOffset % 42 {
            case 17:
                dayLegs = [(Leg(from: citadelHill, to: moncton, distanceKm: 260, highway: true), 8.0), (Leg(from: moncton, to: citadelHill, distanceKm: 260, highway: true), 15.5)]
            case 3, 24, 38:
                dayLegs = [(legs[6], 7.5), (legs[7], 17.5)]
            case 10, 31:
                dayLegs = [(legs[8], 9.0), (legs[9], 16.0)]
            default:
                if isWeekend {
                    if dayOffset % 2 == 0 { dayLegs = [(legs[2], 10.5), (legs[3], 11.25)] }
                } else {
                    dayLegs = [(legs[0], 7.9), (legs[1], 16.75)]
                    if dayOffset % 9 == 0 { dayLegs += [(legs[4], 18.0), (legs[5], 19.5)] }
                }
            }
            for (leg, hour) in dayLegs {
                if let trip = make(leg, on: day, hour: hour + rng.next() * 0.4) { trips.append(trip) }
            }
        }
        return trips.sorted { $0.start > $1.start }
    }

    public static func refuels(now: Date, calendar: Calendar = .current) -> [Refuel] {
        let prices = Dictionary(uniqueKeysWithValues: Self.prices(now: now, calendar: calendar).map { ($0.zone.number, $0.centsPerLitre) })
        let stops: [(daysAgo: Int, hour: Int, place: Place, name: String, before: Double, after: Double)] = [
            (2, 17, bedford, "Bedford", 18, 70),
            (12, 8, citadelHill, "Citadel Hill", 21, 98),
            (22, 18, airport, "Halifax Airport", 16, 98),
            (33, 12, bedford, "Bedford", 19, 97),
        ]
        let today = calendar.startOfDay(for: now)
        return stops.compactMap { stop in
            guard let day = calendar.date(byAdding: .day, value: -stop.daysAgo, to: today),
                  let date = calendar.date(byAdding: .hour, value: stop.hour, to: day) else { return nil }
            let litres = ((stop.after - stop.before) / 100 * MockTank.tankLitres * 10).rounded() / 10
            let cents = prices[stop.place.zone.number] ?? 155.0
            var refuel = Refuel(
                date: min(date, now), location: stop.place.point, place: stop.name, pctBefore: stop.before, pctAfter: stop.after,
                estimatedLitres: litres, priceZone: stop.place.zone, centsPerLitre: cents
            )
            // One older fill-up has its receipt entered.
            if stop.daysAgo == 22 {
                refuel.actualLitres = litres + 0.4
                refuel.actualTotalCAD = FuelCost.cad(litres: litres + 0.4, centsPerLitre: cents + 0.5)
            }
            return refuel
        }
        .sorted { $0.date > $1.date }
    }

    /// A fill-up entered by its total alone, where no price is known to work out the litres from.
    static func refuelWithoutLitres(now: Date) -> Refuel {
        Refuel(date: now, pctBefore: 0, pctAfter: 0, estimatedLitres: 0, priceZone: .outOfProvince, centsPerLitre: nil, actualTotalCAD: 40)
    }

    /// A remote start on each of the last 12 days. One ran out its time, one was never measured and one has no price.
    static func idleSessions(now: Date) -> [IdleSession] {
        (1...12).map { day in
            let litres: Double? = switch day {
            case 2: 0.43
            case 3: nil
            default: 0.16
            }
            let price: Double? = day == 4 ? nil : homePrice
            var cost: Decimal?
            if let litres, let price { cost = FuelCost.cad(litres: litres, centsPerLitre: price) }
            return IdleSession(
                id: UInt64(day), start: now.addingTimeInterval(-86_400 * Double(day)), duration: day == 2 ? 900 : 332,
                fuelUsedL: litres, coveragePct: litres == nil ? 10 : 98, outcome: day == 2 ? .expired : .takeover,
                costCAD: cost, averageCentsPerLitre: price
            )
        }
    }
}
#endif
