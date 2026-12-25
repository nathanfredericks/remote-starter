import RemoteStarterKit
import MapKit
import SwiftUI

/// Trips grouped by day. A trip opens its detail.
struct TripsView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.dismiss) private var dismiss
    @Environment(\.debugLaunch) private var debugLaunch
    @State private var path: [UUID] = []
    @State private var isRetrying = false

    /// The last load failed and there's nothing cached to show.
    private var loadFailed: Bool {
        store.fuel.isUnavailable(.drivingCost)
    }

    /// The distance failed, and the trips below have nothing yet either: they show one spinner, message and button for both.
    private var hidesDistance: Bool {
        (isLoading || loadFailed) && store.distance.loadFailed && store.distance.history == nil
    }

    private var isLoading: Bool { isRetrying || (!store.fuel.hasLoaded && store.fuel.trips.isEmpty) }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if !hidesDistance { DistanceSection() }
                if isLoading {
                    ProgressView().frame(maxWidth: .infinity)
                } else if loadFailed {
                    ContentUnavailableView {
                        Label(TripsCopy.loadFailed, systemImage: "exclamationmark.triangle")
                    } description: {
                        Text(store.connection.loadFailureAdvice)
                    } actions: {
                        Button(TripsCopy.retry) { Task { await retry() } }.buttonStyle(.borderedProminent)
                    }
                } else if store.fuel.trips.isEmpty {
                    ContentUnavailableView(TripsCopy.emptyTitle, systemImage: "road.lanes", description: Text(TripsCopy.emptyDetail))
                } else {
                    ForEach(store.fuel.tripDays()) { day in
                        Section(TripGrouping.dayTitle(day.day, now: .now)) {
                            ForEach(day.trips.reversed()) { trip in
                                NavigationLink(value: trip.id) { TripRow(trip: trip) }
                            }
                        }
                    }
                }
            }
            .refreshable { await store.distance.load(); await store.fuel.load() }
            .animation(.sheetFade, value: [isLoading, loadFailed, hidesDistance, store.fuel.trips.isEmpty])
            // For DistanceSection. Its rows belong to this list, so the list animates them.
            .animation(.sheetFade, value: [store.distance.history == nil, store.distance.loadFailed, store.distance.unsupported])
            .navigationTitle(TripsCopy.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { SheetCloseButton { dismiss() } }
            .navigationDestination(for: UUID.self) { id in
                if let trip = store.fuel.trips.first(where: { $0.id == id }) {
                    TripDetailView(trip: trip)
                }
            }
        }
        .scrollsUnderBar(at: .top)
        .task { await store.distance.load() }
        .task {
            await store.fuel.load()
            if debugLaunch.sheet == .tripDetail, path.isEmpty, let latest = store.fuel.trips.max(by: { $0.start < $1.start }) {
                path = [latest.id]
            }
        }
    }

    private func retry() async {
        isRetrying = true
        async let distance: Void = store.distance.load()
        await store.fuel.load()
        await distance
        isRetrying = false
    }
}

/// One trip in the list. The time sits above a Maps-style from-to block: a green dot for the start, a red pin for the end,
/// joined by a thin line. Distance and cost stay on the trailing side. At accessibility sizes the two sides stack.
/// The colours are on the symbols only.
struct TripRow: View {
    let trip: Trip
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .body) private var symbolSize = 12

    private var layout: AnyLayout {
        typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) : AnyLayout(HStackLayout(alignment: .top, spacing: 12))
    }

    private var spokenLabel: String {
        TripsCopy.rowLabel(
            from: trip.startPlace ?? TripsCopy.unknownPlace,
            to: trip.endPlace ?? TripsCopy.unknownPlace,
            time: trip.start.formatted(date: .omitted, time: .shortened),
            distance: trip.distanceText,
            cost: Formatting.currency(trip.costCAD)
        )
    }

    var body: some View {
        layout {
            VStack(alignment: .leading, spacing: 4) {
                Text(trip.start, format: .dateTime.hour().minute())
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                HStack(alignment: .top, spacing: 10) {
                    VStack(spacing: 3) {
                        Image(systemName: "mappin.circle.fill")
                            .foregroundStyle(.green)
                        Rectangle()
                            .fill(.tertiary)
                            .frame(width: 1.5)
                            .frame(maxHeight: .infinity)
                        Image(systemName: "mappin.circle.fill")
                            .foregroundStyle(.red)
                    }
                    .font(.system(size: symbolSize))
                    .frame(width: symbolSize + 4)
                    .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 8) {
                        Text(trip.startPlace ?? TripsCopy.unknownPlace)
                            .font(.body.weight(.medium))
                        Text(trip.endPlace ?? TripsCopy.unknownPlace)
                            .font(.body)
                    }
                }
            }
            if !typeSize.isAccessibilitySize { Spacer(minLength: 8) }
            VStack(alignment: typeSize.isAccessibilitySize ? .leading : .trailing, spacing: 2) {
                Text(Formatting.currency(trip.costCAD))
                    .font(.body.weight(.medium))
                    .monospacedDigit()
                Text(trip.distanceText)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spokenLabel)
    }
}

/// A trip's start and end on a map above its facts.
struct TripDetailView: View {
    let trip: Trip
    @ScaledMetric(relativeTo: .body) private var symbolSize = 14
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var camera: MapCameraPosition = .automatic
    @State private var markersShown = false

    private var hasAnyPoint: Bool {
        trip.startPoint != nil || trip.endPoint != nil
    }

    private var routeLabel: String {
        TripsCopy.routeLabel(
            from: trip.startPlace ?? TripsCopy.unknownPlace,
            to: trip.endPlace ?? TripsCopy.unknownPlace,
            distance: trip.distanceText
        )
    }

    var body: some View {
        List {
            if hasAnyPoint {
                Section {
                    pointsMap
                        .frame(height: 260)
                        .clipShape(.rect(cornerRadius: 22))
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(routeLabel)
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                }
            }
            Section {
                endpointRow(title: TripsCopy.startLabel, place: trip.startPlace, time: trip.start, symbol: "mappin.circle.fill", color: .green)
                endpointRow(title: TripsCopy.endLabel, place: trip.endPlace, time: trip.end, symbol: "mappin.circle.fill", color: .red)
            }
            Section {
                LabeledContent(TripsCopy.distance, value: trip.distanceText)
                if let quality = trip.distanceQuality {
                    Label(quality.measurementExplanation, systemImage: "info.circle")
                        .font(.footnote).foregroundStyle(.secondary)
                }
                LabeledContent(TripsCopy.duration) { DurationText(seconds: trip.duration) }
                if trip.maxSpeedKmh > 0 {
                    LabeledContent(TripsCopy.maxSpeed, value: Formatting.speed(kmh: trip.maxSpeedKmh))
                }
                LabeledContent(TripsCopy.fuelUsed, value: trip.fuelMethod == .unknown ? String(localized: "Unavailable") : Formatting.litres(trip.fuelUsedL))
                if trip.fuelMethod != .unknown, let economy = trip.litresPer100Km {
                    LabeledContent(TripsCopy.fuelEconomy, value: Formatting.litresPer100Km(economy))
                }
                LabeledContent(TripsCopy.priceZone, value: trip.priceZone.displayName)
                if let average = trip.averageCentsPerLitre {
                    LabeledContent("Average paid", value: Formatting.centsPerLitre(average))
                    LabeledContent("Local price", value: Formatting.centsPerLitre(trip.centsPerLitre))
                } else {
                    LabeledContent(TripsCopy.price, value: Formatting.centsPerLitre(trip.centsPerLitre))
                }
                LabeledContent(TripsCopy.cost, value: Formatting.currency(trip.costCAD))
                LabeledContent(TripsCopy.fuelMethod, value: trip.fuelMethod.title)
            } footer: {
                if let explanation = trip.fuelMethod.explanation {
                    Text(explanation)
                }
            }
            .monospacedDigit()
        }
        .navigationTitle(trip.start.formatted(.dateTime.weekday(.wide).month().day()))
        .navigationBarTitleDisplayMode(.inline)
    }

    /// A row under the map that mirrors one marker. The colour is on the symbol only.
    private func endpointRow(title: String, place: String?, time: Date, symbol: String, color: Color) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: symbol)
                .font(.system(size: symbolSize))
                .foregroundStyle(color)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                Text(place ?? TripsCopy.unknownPlace)
                    .font(.body)
                Text(time, format: .dateTime.hour().minute())
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
    }

    /// The camera starts zoomed out around the points, then eases in to frame both. Reduce Motion skips the move.
    private var widePosition: MapCameraPosition {
        let points = [trip.startPoint, trip.endPoint].compactMap { $0 }
        guard !points.isEmpty else { return .automatic }
        let lats = points.map(\.lat), lons = points.map(\.lon)
        let center = CLLocationCoordinate2D(latitude: (lats.min()! + lats.max()!) / 2, longitude: (lons.min()! + lons.max()!) / 2)
        let span = MKCoordinateSpan(latitudeDelta: max(0.2, (lats.max()! - lats.min()!) * 4), longitudeDelta: max(0.2, (lons.max()! - lons.min()!) * 4))
        return .region(MKCoordinateRegion(center: center, span: span))
    }

    private var pointsMap: some View {
        Map(position: $camera, interactionModes: [.pan, .zoom]) {
            if markersShown {
                if let start = trip.startPoint {
                    Marker(TripsCopy.startLabel, systemImage: "mappin", coordinate: start.coordinate.clCoordinate)
                        .tint(.green)
                }
                if let end = trip.endPoint {
                    Marker(TripsCopy.endLabel, systemImage: "mappin", coordinate: end.coordinate.clCoordinate)
                        .tint(.red)
                }
            }
        }
        .onAppear {
            if reduceMotion {
                camera = .automatic
                markersShown = true
            } else {
                camera = widePosition
                withAnimation(.easeInOut(duration: 1.0).delay(0.2)) { camera = .automatic }
                withAnimation(.easeOut(duration: 0.5).delay(0.5)) { markersShown = true }
            }
        }
    }
}

#if DEBUG
#Preview("Trips") { TripsView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked)) }
#endif
