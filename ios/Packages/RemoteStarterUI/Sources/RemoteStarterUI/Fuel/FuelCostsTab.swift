import Charts
import RemoteStarterKit
import MapKit
import SwiftUI

enum FillUpsMode: String, CaseIterable, Identifiable {
    case list, map
    var id: String { rawValue }
    var title: String { self == .list ? ZonesCopy.list : ZonesCopy.map }
}

struct FuelCostsTab: View {
    @Environment(\.vehicleStore.fuel) private var fuel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Binding var mode: FillUpsMode
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var period: FuelPeriod = .week
    @State private var series: FuelSeries

    init(mode: Binding<FillUpsMode>, series: FuelSeries) {
        _mode = mode
        _series = State(initialValue: series)
    }

    @State private var selectedDate: Date?
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @ScaledMetric(relativeTo: .body) private var chartHeight: CGFloat = 200

    private var isCompactHeight: Bool { verticalSizeClass == .compact }

    private var failed: Bool { fuel.loadFailed(series) }
    private var unavailable: Bool { fuel.isUnavailable(series) }

    var body: some View {
        // Adding these up goes through the whole fuel history, so it happens once here and the parts below get the result.
        let buckets = fuel.buckets(series: series, period: period)
        let selected = selectedDate.flatMap { FuelRollup.bucket(containing: $0, in: buckets) }
        let displayed = selected.map { [$0] } ?? buckets
        List {
            Section {
                if failed { FuelRetry() }
                if isCompactHeight && !typeSize.isAccessibilitySize && fuel.hasLoaded && !unavailable {
                    HStack(alignment: .top, spacing: 16) {
                        VStack(alignment: .leading, spacing: 10) {
                            periodPicker
                            seriesPicker
                            totalBlock(displayed, selected: selected, of: buckets)
                        }
                        .frame(maxWidth: .infinity)
                        chart(buckets, selected: selected).frame(maxWidth: .infinity)
                    }
                    .listRowSeparator(.hidden)
                } else {
                    periodPicker.listRowSeparator(.hidden)
                    seriesPicker.listRowSeparator(.hidden)
                    if !fuel.hasLoaded {
                        ProgressView().frame(maxWidth: .infinity)
                    } else if !unavailable {
                        totalBlock(displayed, selected: selected, of: buckets).listRowSeparator(.hidden)
                        chart(buckets, selected: selected).listRowSeparator(.hidden)
                    }
                }
            }
            if fuel.hasLoaded && !unavailable {
                if series == .fillUps {
                    let purchases = fuel.refuels.filter { item in displayed.contains { $0.contains(item.date) } }
                    fillUps(purchases, selected: selected)
                } else {
                    // Each series has sections of its own, which fade. As the same sections, a header would slide over the
                    // rows when Idling puts its totals above it.
                    ForEach([series]) { ConsumptionHistory(series: $0, buckets: displayed) }
                }
            }
        }
        .refreshable { await fuel.load() }
        .animation(.sheetFade, value: [fuel.hasLoaded, failed, unavailable])
        .onChange(of: period) { selectedDate = nil }
        .onChange(of: series) { selectedDate = nil }
        .animation(.sheet(reduceMotion: reduceMotion), value: selected?.id)
        .sensoryFeedback(.selection, trigger: selected?.id) { _, new in new != nil }
    }

    /// A binding whose changes animate, so another series' bars grow and shrink into place. Where they don't, the chart fades.
    private func animated<Value>(_ binding: Binding<Value>) -> Binding<Value> {
        Binding(get: { binding.wrappedValue }, set: { new in
            withAnimation(.sheet(reduceMotion: reduceMotion)) { binding.wrappedValue = new }
        })
    }

    private var periodPicker: some View {
        Picker(FuelCopy.period, selection: animated($period)) {
            ForEach(FuelPeriod.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.segmented)
    }

    private var seriesPicker: some View {
        Picker(FuelCopy.show, selection: animated($series)) {
            ForEach(FuelSeries.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.menu)
    }

    /// The time in words, its total, and how much of it has a price. Every selection gets the same lines, so the chart below
    /// stays where it is under the finger. The words change at once there, because a fade draws two of them over each other.
    private func totalBlock(_ displayed: [FuelBucket], selected: FuelBucket?, of buckets: [FuelBucket]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            ZStack(alignment: .topLeading) {
                // Room for the longest title, which takes two lines at large text sizes.
                ForEach([period.spanTitle] + buckets.map { title(of: $0) }, id: \.self) { Text($0).hidden() }
                Text(selected.map { title(of: $0) } ?? period.spanTitle)
                    .transaction { $0.animation = nil }
                    .fadesInPlace(on: period)
            }
            .font(.subheadline)
            .foregroundStyle(.secondary)
            Text(Formatting.currency(FuelRollup.knownTotal(displayed)))
                .font(.title.bold())
                .monospacedDigit()
                .rollingDigits(FuelRollup.knownTotal(displayed))
            if buckets.contains(where: { $0.pricedCount < $0.count }) {
                let count = displayed.reduce(0) { $0 + $1.count }
                let priced = displayed.reduce(0) { $0 + $1.pricedCount }
                Text("\(priced) of \(count) priced")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .opacity(priced < count ? 1 : 0)
                    .accessibilityHidden(priced == count)
                    .transaction { $0.animation = nil }
                    .fadesInPlace(on: period)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    /// A bar's period in words. A week says that it is one, because its first day alone reads as a single day.
    private func title(of bucket: FuelBucket) -> String {
        let start = bucket.start.formatted(periodFormat)
        return period == .week ? FuelCopy.week(of: start) : start
    }

    /// The chart's value for VoiceOver, for example "Week of Nov 8, $24.10".
    private func spokenSelection(_ selected: FuelBucket?) -> String {
        guard let selected else { return "No selection" }
        return "\(title(of: selected)), \(Formatting.currency(selected.knownTotalCAD))"
    }

    private var periodFormat: Date.FormatStyle {
        switch period {
        case .day: .dateTime.weekday(.wide).month().day()
        case .week: .dateTime.month().day()
        case .month: .dateTime.month(.wide).year()
        }
    }

    private var axisFormat: Date.FormatStyle {
        switch period {
        case .day: .dateTime.day()
        case .week: .dateTime.month(.abbreviated).day()
        case .month: .dateTime.month(.abbreviated)
        }
    }

    private func chart(_ buckets: [FuelBucket], selected: FuelBucket?) -> some View {
        Chart {
            ForEach(buckets) { bucket in
                BarMark(x: .value(period.title, bucket.start, unit: period.component), y: .value(series.title, bucket.totalDouble))
                    .foregroundStyle(.blue)
                    .opacity(selected == nil || selected?.id == bucket.id ? 1 : 0.4)
                    .cornerRadius(4)
            }
            if let selected {
                RuleMark(x: .value(period.title, selected.start, unit: period.component))
                    .foregroundStyle(.secondary)
                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 3]))
            }
        }
        .chartXSelection(value: $selectedDate)
        .chartYAxis {
            AxisMarks(position: .leading, values: .automatic(desiredCount: 3)) { value in
                AxisGridLine()
                AxisValueLabel {
                    if let amount = value.as(Double.self) { Text(Formatting.currencyCompact(amount)).font(.caption).fixedSize() }
                }
            }
        }
        // Without any cost there would be no scale: no lines and no amounts.
        .chartYScale(domain: .automatic(dataType: Double.self) { if ($0.max() ?? 0) == 0 { $0.append(1) } })
        .barLabels(FuelRollup.labelled(buckets), at: \.middle) { Text($0.start, format: axisFormat).font(.caption) }
        .frame(height: isCompactHeight ? min(chartHeight, 170) : chartHeight)
        // Three dates have room up to this size. The words above the chart say the period and the amounts at full size.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(series.title), \(period.spanTitle)")
        .accessibilityValue(spokenSelection(selected))
        .accessibilityAction(named: Text("Clear selection")) { selectedDate = nil }
        .accessibilityAdjustableAction { direction in
            guard !buckets.isEmpty else { return }
            let index = buckets.firstIndex { $0.id == selected?.id } ?? buckets.count
            let next = index + (direction == .increment ? 1 : -1)
            selectedDate = next >= buckets.count ? nil : buckets[max(0, next)].start
        }
        // Each period is a chart of its own, because its bars aren't the other periods' bars.
        .fadesInPlace(on: reduceMotion ? [period.rawValue, series.rawValue] : [period.rawValue])
    }

    @ViewBuilder
    private func fillUps(_ purchases: [Refuel], selected: FuelBucket?) -> some View {
        Section {
            Picker(FuelCopy.layout, selection: $mode) {
                ForEach(FillUpsMode.allCases) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented)
            .listRowSeparator(.hidden)
            if purchases.isEmpty && !fuel.refuels.isEmpty {
                Text("No fill-ups in this period")
            } else if purchases.isEmpty {
                ContentUnavailableView(FuelCopy.noFillUps, systemImage: "fuelpump", description: Text(FuelCopy.noFillUpsDetail))
            } else if mode == .list {
                ForEach(purchases.sorted { $0.date > $1.date }) { refuel in
                    NavigationLink(value: refuel.id) { FillUpRow(refuel: refuel) }
                }
            } else if purchases.allSatisfy({ $0.location == nil }) {
                ContentUnavailableView("No locations available", systemImage: "map")
            } else {
                FillUpsMap(refuels: purchases)
                    .id(selected?.id)
                    .frame(height: 300)
                    .listRowInsets(EdgeInsets())
            }
        } header: {
            Text(FuelCopy.fillUps)
        }
    }
}

/// One fill-up: the station and date on the leading side, with the total, litres and price on the trailing side.
/// At accessibility sizes the two sides stack, so names and amounts never break mid-word.
struct FillUpRow: View {
    let refuel: Refuel
    @Environment(\.dynamicTypeSize) private var typeSize

    private var layout: AnyLayout {
        typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
    }

    private var spokenLabel: String {
        FuelCopy.rowLabel(
            place: refuel.displayedPlace ?? TripsCopy.unknownPlace,
            date: refuel.date.formatted(.dateTime.month().day().hour().minute()),
            estimated: refuel.actualTotalCAD == nil,
            cost: Formatting.currency(refuel.displayedCostCAD),
            litres: refuel.displayedVolumeText,
            cents: refuel.displayedCentsPerLitre
        )
    }

    var body: some View {
        layout {
            VStack(alignment: .leading, spacing: 2) {
                Text(refuel.displayedPlace ?? TripsCopy.unknownPlace)
                    .font(.body.weight(.medium))
                Text(refuel.date, format: .dateTime.month().day().hour().minute())
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                if refuel.actualTotalCAD == nil {
                    Text(FuelCopy.estimated)
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 2)
                        .background(.quaternary, in: .capsule)
                }
            }
            if !typeSize.isAccessibilitySize { Spacer(minLength: 8) }
            VStack(alignment: typeSize.isAccessibilitySize ? .leading : .trailing, spacing: 2) {
                Text(Formatting.currency(refuel.displayedCostCAD))
                    .font(.body.weight(.medium))
                    .monospacedDigit()
                Text(refuel.displayedVolumeText)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                if let perLitre = refuel.rowPerLitreText {
                    Text(perLitre)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spokenLabel)
    }
}

/// A pin for each fill-up that has a location.
private struct FillUpsMap: View {
    let refuels: [Refuel]

    var body: some View {
        Map(initialPosition: .automatic) {
            ForEach(refuels.filter { $0.location != nil }) { refuel in
                if let point = refuel.location {
                    Marker(refuel.displayedPlace ?? ZonesCopy.fillUpDetails, systemImage: "fuelpump.fill", coordinate: point.coordinate.clCoordinate)
                        .tint(.blue)
                }
            }
        }
        .accessibilityLabel(ZonesCopy.fillUpsMapLabel)
    }
}
