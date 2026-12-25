import RemoteStarterKit
import SwiftUI

struct TankTab: View {
    let onFillUpDeleted: () -> Void
    @Environment(\.vehicleStore) private var store
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .title) private var diameter: CGFloat = 152
    @State private var isRetrying = false

    private var history: [FuelHistoryEntry] { store.fuel.history }

    private var failed: Bool {
        store.fuel.inventoryLoadFailed || store.fuel.historyLoadFailed || store.fuel.tripsLoadFailed
            || store.fuel.refuelsLoadFailed || store.fuel.idleSessionsLoadFailed
    }

    var body: some View {
        List {
            if let tank = store.fuel.inventory {
                Section {
                    NavigationLink { historyList } label: {
                        if let litres = tank.litres, let fraction = tank.fraction {
                            gauge(litres, fraction: fraction, isLow: tank.isLow(gauge: store.snapshot?.fuel))
                                .overlay(alignment: .trailing) {
                                    Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(.tertiary)
                                        .accessibilityHidden(true)
                                }
                                .alignmentGuide(.listRowSeparatorLeading) { _ in 0 }
                        } else {
                            GreyLabel(title: String(localized: "Fuel level unavailable"), symbolName: "fuelpump")
                        }
                    }
                    // The system's chevron takes room beside the gauge, which then isn't in the middle of the card.
                    .navigationLinkIndicatorVisibility(tank.fraction == nil ? .automatic : .hidden)
                    .accessibilityHint("Opens tank history")
                    LabeledContent("Average paid", value: Formatting.unitPrice(tank.averageCentsPerLitre))
                    LabeledContent("Current gas price", value: Formatting.unitPrice(tank.currentCentsPerLitre))
                    if let range = store.snapshot?.rangeKm {
                        LabeledContent("Estimated range") { Text(Formatting.kilometres(range)).rollingDigits(range) }
                    }
                } header: {
                    Text("In your tank")
                } footer: {
                    switch tank.confidence {
                    case .initial: Text("Starting level and price are based on the first gauge reading and local gas price.")
                    case .uncertain, .unknown: Text("The tank balance could not be verified. Check recent fill-ups for missing purchases.")
                    case .estimated: Text("Average paid uses the estimated mix of fuel remaining after each fill-up.")
                    }
                }
                if failed { FuelRetry() }
            } else if isRetrying || !store.fuel.hasLoaded {
                ProgressView().frame(maxWidth: .infinity)
            } else {
                ContentUnavailableView {
                    Label("Tank data unavailable", systemImage: "fuelpump")
                } description: {
                    Text(store.connection.loadFailureAdvice)
                } actions: {
                    Button(FuelCopy.retry) { Task { await retry() } }.buttonStyle(.borderedProminent)
                }
            }
            if let run = store.fuel.activeIdleSession {
                NavigationLink { IdleRunDetail(session: run) } label: {
                    FuelEventRow(title: "Remote start in progress", date: run.start, litres: run.fuelUsedL,
                                 cost: run.costCAD, duration: run.duration, isMeasuring: run.fuelUsedL == nil)
                }
                .animation(.sheet(reduceMotion: reduceMotion), value: run.fuelUsedL == nil)
            }
            if store.fuel.hasLoaded {
                Section("This month") {
                    monthly("Fuel purchased", .fillUps)
                    monthly("Driving", .drivingCost)
                    monthly("Remote starts", .idling)
                    monthly("Total fuel used", .totalUsed).fontWeight(.semibold)
                }
            }
            if !history.isEmpty {
                Section("Recent activity") {
                    ForEach(history.prefix(5)) { entry in
                        TankEvent(entry: entry, showBalance: false, onFillUpDeleted: onFillUpDeleted)
                    }
                    NavigationLink("Tank history") { historyList }
                }
            }
        }
        .refreshable { await store.fuel.load() }
        .animation(.sheetFade, value: [store.fuel.hasLoaded, failed, store.fuel.inventory == nil, isRetrying])
    }

    private func retry() async {
        isRetrying = true
        await store.fuel.load()
        isRetrying = false
    }

    private func gauge(_ litres: Double, fraction: Double, isLow: Bool) -> some View {
        ZStack {
            Circle().stroke(.quaternary, lineWidth: 12)
            Circle().trim(from: 0, to: fraction)
                .stroke((isLow ? Color.orange : Color.green).gradient,
                        style: StrokeStyle(lineWidth: 12, lineCap: .round))
                .rotationEffect(.degrees(-90))
                .animation(.sheet(reduceMotion: reduceMotion), value: fraction)
            VStack(spacing: 2) {
                Image(systemName: "fuelpump.fill").foregroundStyle(.secondary)
                Text(fraction, format: .percent.precision(.fractionLength(0))).font(.largeTitle.bold())
                    .rollingDigits(fraction, .numericText(value: fraction))
                Text("\(litres.formatted(.number.precision(.fractionLength(1)))) L").font(.headline)
                    .rollingDigits(litres, .numericText(value: litres))
            }
            .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        }
        .frame(width: min(diameter, 212), height: min(diameter, 212))
        .padding(.vertical, 18)
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private func monthly(_ title: LocalizedStringKey, _ series: FuelSeries) -> some View {
        if store.fuel.isUnavailable(series) {
            LabeledContent(title) { Text("Unavailable") }
        } else if let bucket = store.fuel.buckets(series: series, period: .month).last {
            LabeledContent {
                VStack(alignment: typeSize.isAccessibilitySize ? .leading : .trailing) {
                    Text(Formatting.currency(bucket.knownTotalCAD)).rollingDigits(bucket.knownTotalCAD)
                    if bucket.pricedCount < bucket.count {
                        Text("\(bucket.pricedCount) of \(bucket.count) priced").font(.footnote)
                    }
                }
            } label: { Text(title) }
            .accessibilityElement(children: .combine)
        }
    }

    private var historyList: some View {
        List {
            if let tank = store.fuel.inventory {
                Section("Current balance") {
                    LabeledContent("Fuel", value: tank.litres.map(Formatting.litres) ?? String(localized: "Unknown"))
                    LabeledContent("Purchase value", value: tank.valueCAD.map { Formatting.currency($0) } ?? String(localized: "Unknown"))
                }
            }
            Section {
                if store.fuel.historyLoadFailed { FuelRetry() }
                ForEach(history) { entry in TankEvent(entry: entry, showBalance: true, onFillUpDeleted: onFillUpDeleted) }
                if history.isEmpty { Text("No tank history available") }
            } footer: {
                Text("Gauge adjustments reconcile fuel levels. They are excluded from purchases and consumption.")
            }
        }
        .navigationTitle("Tank history")
        .refreshable { await store.fuel.load() }
        .animation(.sheetFade, value: store.fuel.historyLoadFailed)
        // A deleted fill-up leaves with its gauge adjustment.
        .animation(.sheet(reduceMotion: reduceMotion), value: history.map(\.id))
    }
}

private struct TankEvent: View {
    @Environment(\.vehicleStore.fuel) private var fuel
    let entry: FuelHistoryEntry
    let showBalance: Bool
    let onFillUpDeleted: () -> Void

    var body: some View {
        if entry.kind == .refuel, let purchase = fuel.refuels.first(where: { $0.relayID == entry.relayID }) {
            NavigationLink { FillUpDetailView(refuelID: purchase.id, onDeleted: onFillUpDeleted) } label: { row }
        } else if entry.kind == .idle, let run = fuel.idleSessions.first(where: { $0.id == entry.relayID }) {
            NavigationLink { IdleRunDetail(session: run) } label: { row }
        } else if entry.kind == .trip, let trip = fuel.trips.first(where: { $0.relayID.map(UInt64.init) == entry.relayID }) {
            NavigationLink { TripDetailView(trip: trip) } label: { row }
        } else {
            row
        }
    }

    private var title: LocalizedStringKey {
        switch entry.kind {
        case .trip: "Drive"
        case .idle: "Remote start"
        case .refuel: "Fill-up"
        case .opening: "Opening balance"
        case .adjustment: "Gauge adjustment"
        case .unknown: "Unknown"
        }
    }

    private var row: some View {
        VStack(alignment: .leading, spacing: 5) {
            FuelEventRow(title: title, date: entry.date, litres: entry.deltaLitres,
                         cost: entry.deltaCAD, adjustment: entry.kind == .adjustment)
            if showBalance {
                if let litres = entry.balanceLitres { Text("Balance: \(Formatting.litres(litres))").font(.footnote) }
                if let value = entry.balanceCAD { Text("Balance: \(Formatting.currency(value))").font(.footnote) }
                if entry.kind == .refuel {
                    Text("Average paid: \(Formatting.unitPrice(entry.averageCentsPerLitre))").font(.footnote)
                }
            }
        }
        .accessibilityElement(children: .combine)
    }
}
