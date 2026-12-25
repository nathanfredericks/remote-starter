import RemoteStarterKit
import MapKit
import SwiftUI

/// The two map styles Home offers. The choice is stored with `@AppStorage`.
enum HomeMapStyle: String, CaseIterable, Identifiable {
    case standard, satellite

    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .standard: "Standard"
        case .satellite: "Satellite"
        }
    }

    var symbolName: String {
        switch self {
        case .standard: "map.fill"
        case .satellite: "globe.americas.fill"
        }
    }

    var mapStyle: MapStyle {
        switch self {
        case .standard: .standard
        case .satellite: .hybrid
        }
    }
}

/// The full-bleed map. Content layer only, so it gets no glass.
struct HomeMap: View {
    let location: LocationReport
    let departure: Departure?
    let style: HomeMapStyle
    /// The user's location, shown only once they allowed it.
    var showsUser = false
    @Binding var position: MapCameraPosition

    private var spot: MapSpot? { MapSpot.make(location, departure) }

    var body: some View {
        Map(position: $position, interactionModes: [.pan, .zoom]) {
            if showsUser { UserAnnotation() }
            if let spot {
                if let accuracy = spot.accuracyMeters {
                    MapCircle(center: spot.coordinate.clCoordinate, radius: accuracy)
                        .foregroundStyle(spot.markerColor.opacity(0.15))
                        // A dashed outline marks a stale fix without relying on colour.
                        .stroke(spot.markerColor, style: StrokeStyle(lineWidth: spot.isGrey ? 2 : 1, dash: spot.isGrey ? [6, 4] : []))
                }
                Annotation(spot.title, coordinate: spot.coordinate.clCoordinate, anchor: .center) {
                    CarMarker(isGrey: spot.isGrey, observedAt: spot.observedAt)
                }
            }
        }
        .mapStyle(style.mapStyle)
        .mapControlVisibility(.hidden)
        .overlay {
            if spot == nil, case .movingHidden = location {
                Image(systemName: "location.slash")
                    .font(.largeTitle)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    // A background also covers the part of the map under the column.
                    .background(.background.opacity(0.6))
            }
        }
    }

    /// Centres on the car. `shiftsUp` moves it into the upper half, above the bottom stack.
    static func camera(_ spot: MapSpot?, shiftsUp: Bool) -> MapCameraPosition {
        // Without a car the view is neutral. Staying put would keep a hidden car's last place in the middle.
        guard let spot else { return .automatic }
        let distance = max(600, (spot.accuracyMeters ?? 0) * 10)
        var center = spot.coordinate.clCoordinate
        if shiftsUp { center.latitude -= distance * 0.11 / 111_000 }
        return .camera(MapCamera(centerCoordinate: center, distance: distance))
    }
}

private extension MapSpot {
    var markerColor: Color { isGrey ? .gray : .accentColor }
}

/// The car on the map. Grey when the fix is stale or the car has left.
private struct CarMarker: View {
    let isGrey: Bool
    var observedAt: Date? = nil

    private var color: Color { isGrey ? .gray : .accentColor }

    var body: some View {
        // The map isn't drawn again as time passes, so the spoken age of the fix brings its own clock.
        TimelineView(.periodic(from: observedAt ?? .now, by: 60)) { timeline in
            symbol
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(LocationCopy.marker)
                .accessibilityValue(value(at: timeline.date))
        }
    }

    /// For example "Last fix 5 minutes ago".
    private func value(at now: Date) -> String {
        observedAt.map { LocationCopy.lastFix($0, now: now) } ?? (isGrey ? LocationCopy.lastKnownLocation : "")
    }

    private var symbol: some View {
        ZStack {
            Image(systemName: "car.fill")
                .font(.body)
                .foregroundStyle(.white)
                .frame(width: 44, height: 44)
                .background(color, in: .circle)
                .overlay { Circle().strokeBorder(.white, lineWidth: 3) }
                .shadow(color: .black.opacity(0.25), radius: 5, y: 2)
                .overlay(alignment: .topTrailing) {
                    if isGrey {
                        // A clock badge, so a stale fix reads differently from a fresh one without colour.
                        Image(systemName: "clock.fill")
                            .font(.caption2)
                            .foregroundStyle(.primary)
                            .padding(3)
                            .background(.background, in: .circle)
                            .offset(x: 6, y: -6)
                    }
                }
        }
    }
}

#if DEBUG
#Preview("Parked") {
    @Previewable @State var position = MapCameraPosition.automatic
    HomeMap(location: .parkedFix(PreviewFixtures.parkedFix()), departure: nil, style: .standard, position: $position)
}

#Preview("Stale, satellite") {
    @Previewable @State var position = MapCameraPosition.automatic
    HomeMap(location: .staleGarageFix(PreviewFixtures.parkedFix(ageMinutes: 1560, accuracy: 120)), departure: nil, style: .satellite, position: $position)
}
#endif
