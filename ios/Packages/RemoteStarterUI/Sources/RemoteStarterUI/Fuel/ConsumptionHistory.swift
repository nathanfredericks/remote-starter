import RemoteStarterKit
import SwiftUI

struct ConsumptionHistory: View {
    @Environment(\.vehicleStore.fuel) private var fuel
    let series: FuelSeries
    let buckets: [FuelBucket]

    private enum Item: Identifiable {
        case run(IdleSession)
        case drive(Trip)

        var id: String {
            switch self {
            case .run(let run): "run-\(run.id)"
            case .drive(let trip): "trip-\(trip.id)"
            }
        }

        var start: Date {
            switch self {
            case .run(let run): run.start
            case .drive(let trip): trip.start
            }
        }
    }

    private var items: [Item] {
        var result: [Item] = []
        if series != .drivingCost { result += fuel.idleSessions.map(Item.run) }
        if series != .idling { result += fuel.trips.map(Item.drive) }
        return result.filter { item in buckets.contains { $0.contains(item.start) } }
            .sorted { $0.start > $1.start }
    }

    var body: some View {
        let events = items
        let undated = fuel.idleSessions.filter { !$0.hasKnownStart }
        if series == .idling && !undated.isEmpty {
            Section {
                ForEach(undated) { run in
                    NavigationLink { IdleRunDetail(session: run) } label: {
                        LabeledContent("Remote start") { DurationText(seconds: run.duration) }
                    }
                }
            } header: { Text("Unknown date") } footer: {
                Text("These runs have no reliable start time and are excluded from period totals.")
            }
        }
        if series == .idling && !events.isEmpty {
            let totals = IdleTotals(events.compactMap { item -> IdleSession? in
                if case .run(let run) = item { return run }
                return nil
            })
            Section {
                LabeledContent("Total time") { DurationText(seconds: totals.duration) }
                LabeledContent(TripsCopy.fuelUsed, value: Formatting.fuelUse(totals.litres))
                LabeledContent("Remote starts", value: totals.count.formatted())
                LabeledContent("Average per start", value: Formatting.currency(totals.average))
            } footer: {
                if totals.measured < totals.count { Text("\(totals.measured) of \(totals.count) measured") }
                if totals.priced < totals.count { Text("The average includes only starts with a known cost.") }
            }
        }
        Section {
            if events.isEmpty { Text("No activity in this period").foregroundStyle(.secondary) }
            ForEach(events) { item in
                switch item {
                case .run(let run):
                    NavigationLink { IdleRunDetail(session: run) } label: {
                        FuelEventRow(title: "Remote start", date: run.start, litres: run.fuelUsedL,
                                     cost: run.costCAD, duration: run.duration)
                    }
                case .drive(let trip):
                    NavigationLink { TripDetailView(trip: trip) } label: {
                        FuelEventRow(title: "Drive", date: trip.start, litres: trip.fuelMethod == .unknown ? nil : trip.fuelUsedL,
                                     cost: trip.costCAD)
                    }
                }
            }
        } header: {
            if series == .idling { Text("Remote starts") } else { Text("Activity") }
        }
    }
}
