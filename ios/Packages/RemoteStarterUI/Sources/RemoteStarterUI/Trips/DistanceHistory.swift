import RemoteStarterKit
import SwiftUI

struct DistanceStaleLabel: View {
    let date: Date
    var body: some View {
        WarningFootnote(text: String(localized: "Couldn’t refresh. Updated \(date.formatted(date: .abbreviated, time: .shortened))."))
    }
}

/// Keep the summary independent of the short, priced Trips list.
struct DistanceSection: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.timeZone) private var timeZone
    @State private var now = Date.now

    var body: some View {
        Section {
            if store.distance.unsupported {
                GreyLabel(title: String(localized: "Update the relay to see distance history."), symbolName: "arrow.up.circle")
            } else if let history = store.distance.history {
                if history.isEmpty {
                    GreyLabel(title: String(localized: "Distance will appear after your first trip."), symbolName: "road.lanes")
                        .labelStyle(RoadLabelStyle())
                } else {
                    let asOf = store.distance.loadFailed ? store.distance.updatedAt ?? now : now
                    let month = DistancePeriod(history, date: now, yearly: false, now: asOf, timeZone: timeZone)
                    let year = DistancePeriod(history, date: now, yearly: true, now: asOf, timeZone: timeZone)
                    NavigationLink {
                        LiveDistance()
                    } label: {
                        DistanceSummary(monthTotal: month.total, yearTotal: year.total, days: month.buckets)
                    }
                    if let note = year.total.qualityText {
                        Text(note).font(.footnote).foregroundStyle(.secondary)
                    }
                }
            } else if !store.distance.loadFailed {
                ProgressView("Loading distance").frame(maxWidth: .infinity)
            }
            if store.distance.loadFailed {
                if let date = store.distance.updatedAt {
                    DistanceStaleLabel(date: date).font(.footnote)
                } else {
                    WarningFootnote(text: store.connection.loadFailureAdvice).font(.footnote)
                }
                Button("Retry distance history") { Task { await store.distance.load() } }
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.significantTimeChangeNotification)) { _ in now = .now }
        .onChange(of: store.distance.updatedAt) { now = .now }
    }
}

private struct LiveDistance: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.timeZone) private var timeZone
    @State private var now = Date.now

    var body: some View {
        Group {
            if let history = store.distance.history, !store.distance.unsupported {
                DistanceScreen(history: history, now: now, staleSince: store.distance.loadFailed ? store.distance.updatedAt : nil)
                    .id(timeZone.identifier)
                    .refreshable { await store.distance.load() }
            } else {
                ContentUnavailableView("Distance unavailable", systemImage: "road.lanes")
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.significantTimeChangeNotification)) { _ in now = .now }
        .onChange(of: store.distance.updatedAt) { now = .now }
    }
}

struct DistanceDay: View {
    let bucket: DistanceBucket
    @Environment(\.vehicleStore) private var store
    @State private var trips: [Trip] = []
    @State private var loading = true
    @State private var loadFailed = false
    @State private var retry = 0
    @Environment(\.timeZone) private var timeZone

    private struct Request: Equatable {
        let samples: [DistanceSample]
        let updated: Date?
        let retry: Int
    }

    var body: some View {
        List {
            ForEach(bucket.samples.sorted { $0.start > $1.start }) { sample in
                if let trip = trips.first(where: { $0.relayID == sample.id }) {
                    NavigationLink {
                        TripDetailView(trip: trip)
                    } label: {
                        TripRow(trip: trip)
                    }
                } else {
                    LabeledContent(sample.start.formatted(date: .omitted, time: .shortened), value: sample.distanceText)
                }
            }
            if loading {
                ProgressView("Loading trip details").frame(maxWidth: .infinity)
            } else if trips.count < bucket.samples.count {
                // The relay can also answer without some of the trips. The connection is fine then.
                if loadFailed { WarningFootnote(text: store.connection.loadFailureAdvice).font(.footnote) }
                Button("Retry trip details") { retry += 1 }
            }
        }
        .task(id: Request(samples: bucket.samples, updated: store.distance.updatedAt, retry: retry)) {
            loading = true
            loadFailed = false
            defer { loading = false }
            let ids = Set(bucket.samples.map(\.id))
            func matches(_ trip: Trip) -> Bool { trip.relayID.map(ids.contains) == true }
            trips = store.fuel.trips.filter { matches($0) }
            var calendar = DistancePeriod.calendar
            calendar.timeZone = timeZone
            guard trips.count < ids.count,
                  let interval = calendar.dateInterval(of: .day, for: bucket.start) else { return }
            do {
                let matching = try await store.distance.trips(in: interval).filter { matches($0) }
                let received = Set(matching.compactMap(\.relayID))
                trips = matching + trips.filter { !received.contains($0.relayID ?? 0) }
            } catch {
                // A newer request cancels this one and reports its own result.
                if !Task.isCancelled { loadFailed = true }
            }
        }
    }
}

#if DEBUG
#Preview("Distance") {
    let store = PreviewStore.make()
    NavigationStack { LiveDistance() }
        .environment(\.vehicleStore, store)
        .task { await store.distance.load() }
}
#endif
