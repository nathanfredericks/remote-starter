import RemoteStarterKit
import MapKit
import SwiftUI

/// The zone polygons, built once. They live here, not in a view body, so MapKit isn't handed new overlays on every update.
@MainActor
@Observable
final class ZonesModel {
    struct Overlay: Identifiable {
        let id: Int
        let zone: Int
        let polygon: MKPolygon
        let isOverlay: Bool
    }

    struct Label: Identifiable {
        let zone: Int
        let coordinate: CLLocationCoordinate2D
        var id: Int { zone }
    }

    let map: PriceZoneMap
    private(set) var overlays: [Overlay] = []
    private(set) var labels: [Label] = []

    /// The region to frame a zone: its main pieces, so a far island doesn't zoom the map out. Padded, and shifted so the zone
    /// clears a card below it.
    func region(for zone: Int, clearsCardBelow: Bool) -> MKCoordinateRegion? {
        let pieces = overlays.filter { $0.zone == zone && !$0.isOverlay }.map(\.polygon.boundingMapRect)
        guard let largest = pieces.map({ $0.width * $0.height }).max() else { return nil }
        let main = pieces.filter { $0.width * $0.height >= largest * 0.05 }
        guard let first = main.first else { return nil }
        var region = MKCoordinateRegion(main.dropFirst().reduce(first) { $0.union($1) })
        region.span.latitudeDelta *= clearsCardBelow ? 1.9 : 1.3
        region.span.longitudeDelta *= 1.5
        if clearsCardBelow { region.center.latitude -= region.span.latitudeDelta * 0.08 }
        return region
    }

    init(map: PriceZoneMap = .bundled, display: PriceZoneMap = .bundledDisplay) {
        self.map = map
        // Overlays last, so a zone drawn over another one wins.
        overlays = display.shapes.sorted { !$0.isOverlay && $1.isOverlay }.map { shape in
            let holes = shape.holes.map { ring in
                MKPolygon(coordinates: ring.map(\.clCoordinate), count: ring.count)
            }
            let polygon = MKPolygon(coordinates: shape.outer.map(\.clCoordinate), count: shape.outer.count, interiorPolygons: holes.isEmpty ? nil : holes)
            return Overlay(id: shape.id, zone: shape.zone, polygon: polygon, isOverlay: shape.isOverlay)
        }
        labels = (1...6).compactMap { zone in
            map.labelCoordinate(for: zone).map { Label(zone: zone, coordinate: $0.clCoordinate) }
        }
    }
}

struct FuelZonesTab: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.debugLaunch) private var debugLaunch
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var model = ZonesModel()
    @State private var selected: Int?
    @State private var position = MapCameraPosition.region(.novaScotia)

    /// In a wide, low window the card is beside the map, which then keeps its height.
    private var isLow: Bool { verticalSizeClass == .compact }

    /// What the map shows: the selected zone, or the whole province.
    private var framed: MKCoordinateRegion {
        if let selected, let region = model.region(for: selected, clearsCardBelow: !isLow) { return region }
        var province = MKCoordinateRegion.novaScotia
        // A low map doesn't zoom out for the sea above and below.
        if isLow { province.span.latitudeDelta = 4.4 }
        return province
    }

    private var prices: [Double] { store.fuel.prices.map(\.centsPerLitre) }
    private func price(_ zone: Int) -> FuelPrice? { store.fuel.prices.first { $0.zone.number == zone } }

    private func select(_ zone: Int?) {
        // The fill and outline ease between states. The camera glides to the zone unless Reduce Motion is on.
        withAnimation(.sheet(reduceMotion: reduceMotion)) { selected = zone }
        if zone != nil, !reduceMotion {
            withAnimation(.smooth(duration: 0.8)) { position = .region(framed) }
        }
        if let zone { announce(ZonesCopy.zoneButton(zone, cents: price(zone)?.centsPerLitre)) }
    }

    var body: some View {
        MapReader { proxy in
            Map(position: $position, interactionModes: [.pan, .zoom]) {
                ForEach(model.overlays) { overlay in
                    let opacity = price(overlay.zone).map { ZoneShading.opacity(price: $0.centsPerLitre, prices: prices) } ?? 0.3
                    MapPolygon(overlay.polygon)
                        .foregroundStyle(.blue.opacity(opacity))
                        .stroke(.blue.opacity(selected == overlay.zone ? 1 : 0.6), lineWidth: selected == overlay.zone ? 2.5 : 1)
                }
                ForEach(model.labels) { label in
                    Annotation("", coordinate: label.coordinate, anchor: .center) {
                        zoneLabel(label.zone)
                    }
                }
            }
            .mapControls { MapScaleView() }
            .onTapGesture { point in
                guard let coordinate = proxy.convert(point, from: .local) else { return }
                let zone = model.map.zone(at: Coordinate(latitude: coordinate.latitude, longitude: coordinate.longitude))
                if case .zone(let number) = zone { select(number) } else { select(nil) }
            }
        }
        .accessibilityLabel(ZonesCopy.mapLabel)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if !isLow { detail.padding(16) }
        }
        .safeAreaInset(edge: .leading, alignment: .bottom, spacing: 0) {
            if isLow { detail.frame(width: 260).padding(16) }
        }
        // After a turn the map is framed again, once it has its new size.
        .onGeometryChange(for: Bool.self) { $0.size.width > $0.size.height } action: { _ in position = .region(framed) }
        .sensoryFeedback(.selection, trigger: selected) { _, new in new != nil }
        .task {
            if debugLaunch.sheet == .fuelZones, selected == nil { selected = 2 }
        }
    }

    /// A zone's name and price on the map. It is a button, so VoiceOver and a tap both select the zone.
    private func zoneLabel(_ zone: Int) -> some View {
        let cents = price(zone)?.centsPerLitre
        let isLowest = cents.map { ZoneShading.isLowest(price: $0, prices: prices) } ?? false
        return Button { select(zone) } label: {
            VStack(spacing: 0) {
                Text(ZonesCopy.zoneLine(zone)).font(.caption.weight(.semibold))
                if let cents, !typeSize.isAccessibilitySize {
                    Text(Formatting.centsPerLitre(cents)).font(.caption)
                }
                if isLowest, !typeSize.isAccessibilitySize {
                    Text(ZonesCopy.lowestPrice).font(.caption)
                }
            }
            .foregroundStyle(.primary)
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
            .background(.regularMaterial, in: .rect(cornerRadius: 8))
            .overlay {
                if selected == zone {
                    RoundedRectangle(cornerRadius: 8).strokeBorder(.blue, lineWidth: 2)
                }
            }
        }
        .buttonStyle(.plain)
        // Labels sit on the map, so they stop growing at large text. The card below carries the full price.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityLabel(ZonesCopy.zoneButton(zone, cents: cents))
        .accessibilityValue(isLowest ? ZonesCopy.lowestPrice : "")
        .accessibilityAddTraits(selected == zone ? .isSelected : [])
    }

    /// The selected zone, as a card. It has the room of a card with a zone even while none is selected, because the map
    /// keeps clear of that room: if it changed with the selection, the map would be laid out again and jump.
    private var detail: some View {
        ZStack(alignment: .bottom) {
            card {
                Text(ZonesCopy.zoneLine(1)).font(.headline)
                if store.fuel.prices.isEmpty, store.fuel.hasLoaded {
                    retry
                } else {
                    priceLines(store.fuel.prices.first ?? FuelPrice(zone: .zone(1), centsPerLitre: 100, effectiveDate: .now))
                }
            }
            .hidden()
            card {
                if let selected { Text(ZonesCopy.zoneLine(selected)).font(.headline).transition(.inPlace) }
                if store.fuel.prices.isEmpty {
                    if store.fuel.hasLoaded {
                        retry
                    } else {
                        ProgressView().frame(maxWidth: .infinity)
                    }
                } else if let selected {
                    if let price = price(selected) {
                        priceLines(price).transition(.inPlace)
                    } else {
                        Text(ZonesCopy.priceNotLoaded).transition(.inPlace)
                    }
                } else {
                    Text(ZonesCopy.selectZone).transition(.inPlace)
                }
            }
            .animation(.sheet(reduceMotion: reduceMotion), value: selected)
            .animation(.sheet(reduceMotion: reduceMotion), value: [store.fuel.hasLoaded, store.fuel.prices.isEmpty])
        }
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
    }

    private func card(@ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 4, content: content)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
            .background(.regularMaterial)
            // Clips the words too, which are in place before the card has grown around them.
            .clipShape(.rect(cornerRadius: 22))
    }

    private var retry: some View {
        FuelRetry(message: store.emptyFuelPrices)
            .buttonStyle(.bordered)
    }

    @ViewBuilder
    private func priceLines(_ price: FuelPrice) -> some View {
        Text(Formatting.centsPerLitre(price.centsPerLitre))
            .font(.title2.bold())
            .monospacedDigit()
            .accessibilityLabel(Formatting.centsPerLitreSpoken(price.centsPerLitre))
        Text(FuelPriceCopy.effective(price.effectiveDate)).font(.subheadline)
    }
}
