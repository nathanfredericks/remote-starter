#if DEBUG
import Foundation

/// The mock relay's sums for the tank: how much is in it, and at what average price, after every event. Fuel leaves at the
/// average price paid, a fill-up mixes in its own price, and a gauge reading that disagrees with the sums is an adjustment.
struct MockTank {
    static let tankLitres = 51.1

    /// Oldest first. It always has at least the opening balance.
    private(set) var history: [FuelHistoryEntry] = []
    private(set) var litres: Double
    /// nil after a fill-up whose litres or cost are unknown.
    private(set) var centsPerLitre: Double?

    var value: Decimal? { centsPerLitre.map { FuelCost.cad(litres: litres, centsPerLitre: $0) } }

    var confidence: InventoryConfidence {
        if centsPerLitre == nil { return .uncertain }
        return history.count == 1 ? .initial : .estimated
    }

    private enum Event {
        case trip(Trip), run(IdleSession), refuel(Refuel), gauge(FuelReading)

        var date: Date {
            switch self {
            case .trip(let trip): trip.start
            case .run(let run): run.start
            case .refuel(let refuel): refuel.date
            case .gauge(let reading): reading.observedAt
            }
        }
    }

    /// `opening` is the first gauge reading. Events before it are left out.
    init(opening: FuelReading, centsPerLitre: Double, trips: [Trip], runs: [IdleSession], refuels: [Refuel], gauge: FuelReading?) {
        litres = Self.litres(percent: opening.percent)
        self.centsPerLitre = centsPerLitre
        record(.opening, id: 0, date: opening.observedAt, litres: litres, cost: value)

        var events = trips.map(Event.trip)
        events += runs.map(Event.run)
        events += refuels.map(Event.refuel)
        if let gauge { events.append(.gauge(gauge)) }
        for event in events.filter({ $0.date > opening.observedAt }).sorted(by: { $0.date < $1.date }) {
            switch event {
            case .trip(let trip):
                use(.trip, id: UInt64(trip.relayID ?? 0), date: trip.start, litres: trip.fuelUsedL, cost: trip.costCAD)
            case .run(let run):
                use(.idle, id: run.id, date: run.start, litres: run.fuelUsedL, cost: run.costCAD)
            case .refuel(let refuel):
                fill(refuel)
            case .gauge(let reading):
                adjust(toPercent: reading.percent, id: 0, date: reading.observedAt)
            }
        }
    }

    private static func litres(percent: Double) -> Double { percent / 100 * tankLitres }

    /// A trip or run without a reading takes nothing out. The next gauge reading puts that right.
    private mutating func use(_ kind: FuelEntryKind, id: UInt64, date: Date, litres used: Double?, cost: Decimal?) {
        litres = max(0, litres - (used ?? 0))
        record(kind, id: id, date: date, litres: used.map { -$0 }, cost: cost.map { -$0 })
    }

    private mutating func fill(_ refuel: Refuel) {
        let id = refuel.relayID ?? 0
        let added = refuel.displayedLitres
        let cost = refuel.displayedCostCAD
        // One entered by hand has no gauge readings.
        if refuel.pctAfter > refuel.pctBefore { adjust(toPercent: refuel.pctBefore, id: id, date: refuel.date) }
        if added > 0, let cost, let average = centsPerLitre {
            let paidCents = NSDecimalNumber(decimal: cost).doubleValue * 100
            centsPerLitre = (litres * average + paidCents) / (litres + added)
        } else {
            centsPerLitre = nil
        }
        litres = min(Self.tankLitres, litres + added)
        record(.refuel, id: id, date: refuel.date, litres: added > 0 ? added : nil, cost: cost)
    }

    private mutating func adjust(toPercent percent: Double, id: UInt64, date: Date) {
        let change = Self.litres(percent: percent) - litres
        guard abs(change) >= 0.1 else { return }
        litres += change
        let cost = centsPerLitre.map { FuelCost.cad(litres: change, centsPerLitre: $0) }
        record(.adjustment, id: id, date: date, litres: change, cost: cost)
    }

    private mutating func record(_ kind: FuelEntryKind, id: UInt64, date: Date, litres change: Double?, cost: Decimal?) {
        history.append(FuelHistoryEntry(
            kind: kind, relayID: id, date: date, deltaLitres: change, deltaCAD: cost,
            balanceLitres: litres, balanceCAD: value, averageCentsPerLitre: centsPerLitre
        ))
    }
}
#endif
