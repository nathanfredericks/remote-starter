import Foundation
import Testing
@testable import RemoteStarterKit

struct PriceZoneMapTests {
    private let map = PriceZoneMap.bundled

    private func zone(lon: Double, lat: Double) -> PriceZone {
        map.zone(at: Coordinate(latitude: lat, longitude: lon))
    }

    @Test func theBundledFileLoadsAllSixZones() {
        #expect(map.shapes.count == 333)
        for number in 1...6 { #expect(!map.shapes(in: number).isEmpty, "zone \(number)") }
        #expect(map.shapes.filter(\.isOverlay).count == 1)
        for number in 1...6 { #expect(map.labelCoordinate(for: number) != nil) }
    }

    @Test func theDisplayFileHasSixZonesAndTheOverlay() {
        let display = PriceZoneMap.bundledDisplay
        #expect(Set(display.shapes.filter { !$0.isOverlay }.map(\.zone)) == [1, 2, 3, 4, 5, 6])
        #expect(display.shapes.filter(\.isOverlay).count == 1)
        // One dissolved outline per zone part, not the 332 census polygons.
        #expect(display.shapes.count < 40)
    }

    @Test(arguments: [
        (-63.65, 44.72), (-64.364, 45.091), (-66.117, 43.837), (-64.212, 45.830), (-63.279, 45.365),
        (-61.2, 46.0), (-60.195, 46.136), (-65.76, 44.62), (-62.40, 45.60), (-63.10, 45.20), (-60.98, 46.15),
    ])
    func theDisplayFileAgreesWithTheDetailedFileOnTowns(lon: Double, lat: Double) {
        let point = Coordinate(latitude: lat, longitude: lon)
        #expect(PriceZoneMap.bundledDisplay.zone(at: point) == map.zone(at: point))
    }

    @Test func noShapeHasALongStraightEdge() {
        // The old Colchester ring doubled back across Cobequid Bay on a 1.2 degree edge.
        for shape in map.shapes {
            var previous = shape.outer.last!
            for point in shape.outer {
                let length = hypot((point.longitude - previous.longitude) * 0.7, point.latitude - previous.latitude)
                #expect(length < 1.0, "\(shape.name) has a \(length) degree edge")
                previous = point
            }
        }
    }

    @Test(arguments: [
        (-63.575, 44.649, 1),   // Halifax
        (-64.364, 45.091, 2),   // Wolfville
        (-66.117, 43.837, 3),   // Yarmouth
        (-64.212, 45.830, 4),   // Amherst
        (-63.279, 45.365, 5),   // Truro
        (-61.355, 45.617, 5),   // Port Hawkesbury
        (-60.195, 46.136, 6),   // Sydney
    ])
    func knownTownsFallInTheirZones(lon: Double, lat: Double, expected: Int) {
        #expect(zone(lon: lon, lat: lat) == .zone(expected))
    }

    @Test func monctonIsOutsideTheProvince() {
        #expect(zone(lon: -64.778, lat: 46.088) == .outOfProvince)
        // The Atlantic, well off the coast.
        #expect(zone(lon: -58.0, lat: 42.0) == .outOfProvince)
    }

    @Test func aPointInsideAHoleIsOutsideThePolygon() {
        let outer = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map { Coordinate(latitude: $1, longitude: $0) }
        let hole = [(4.0, 4.0), (6.0, 4.0), (6.0, 6.0), (4.0, 6.0)].map { Coordinate(latitude: $1, longitude: $0) }
        let shape = ZoneShape(id: 0, zone: 2, name: "Ring", isOverlay: false, rings: [outer, hole])
        #expect(shape.contains(Coordinate(latitude: 2, longitude: 2)))
        #expect(!shape.contains(Coordinate(latitude: 5, longitude: 5)))
        #expect(!shape.contains(Coordinate(latitude: 12, longitude: 5)))
    }

    @Test func theOverlayWinsOverTheCountyUnderIt() throws {
        let county = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map { Coordinate(latitude: $1, longitude: $0) }
        let overlay = [(2.0, 2.0), (4.0, 2.0), (4.0, 4.0), (2.0, 4.0)].map { Coordinate(latitude: $1, longitude: $0) }
        let custom = PriceZoneMap(shapes: [
            ZoneShape(id: 0, zone: 6, name: "County", isOverlay: false, rings: [county]),
            ZoneShape(id: 1, zone: 5, name: "Overlay", isOverlay: true, rings: [overlay]),
        ])
        #expect(custom.zone(at: Coordinate(latitude: 3, longitude: 3)) == .zone(5))
        #expect(custom.zone(at: Coordinate(latitude: 8, longitude: 8)) == .zone(6))
        #expect(custom.zone(at: Coordinate(latitude: 20, longitude: 20)) == .outOfProvince)
    }

    @Test func decodesPolygonAndMultiPolygonGeoJSON() throws {
        let json = """
        {"type":"FeatureCollection","features":[
          {"type":"Feature","properties":{"zone":1,"county":"A","name":"One"},"geometry":{"type":"Polygon","coordinates":[[[0,0],[2,0],[2,2],[0,2],[0,0]]]}},
          {"type":"Feature","properties":{"zone":2,"county":"B","name":"Two","overlay":true},"geometry":{"type":"MultiPolygon","coordinates":[[[[5,5],[7,5],[7,7],[5,7],[5,5]]],[[[8,8],[9,8],[9,9],[8,9],[8,8]]]]}}
        ]}
        """
        let decoded = try PriceZoneMap.decode(Data(json.utf8))
        #expect(decoded.shapes.count == 3)
        #expect(decoded.shapes[2].isOverlay && decoded.shapes[2].zone == 2)
        // Coordinates are [longitude, latitude].
        #expect(decoded.zone(at: Coordinate(latitude: 1, longitude: 1)) == .zone(1))
        #expect(decoded.zone(at: Coordinate(latitude: 6, longitude: 6)) == .zone(2))
        #expect(decoded.zone(at: Coordinate(latitude: 8.5, longitude: 8.5)) == .zone(2))
    }

    @Test func pricierZonesAreDarker() {
        let prices = [154.0, 154.6, 155.0, 155.1, 155.1, 155.9]
        let opacities = prices.map { ZoneShading.opacity(price: $0, prices: prices) }
        #expect(opacities.first == ZoneShading.opacityRange.lowerBound)
        #expect(opacities.last == ZoneShading.opacityRange.upperBound)
        #expect(opacities == opacities.sorted())
        #expect(ZoneShading.opacity(price: 155, prices: [155, 155]) > 0)
    }

    @Test func onlyTheCheapestZonesAreLowestAndOnlyWhenPricesDiffer() {
        let prices = [154.0, 154.0, 155.1, 155.9]
        #expect(prices.map { ZoneShading.isLowest(price: $0, prices: prices) } == [true, true, false, false])
        #expect(!ZoneShading.isLowest(price: 155, prices: [155, 155]))
        #expect(!ZoneShading.isLowest(price: 155, prices: [155]))
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct GasStationTests {
    @Test func theMockFindsTheNearestStation() async {
        let lookup = MockGasStationLookup()
        let citadel = await lookup.nearestStation(to: Coordinate(latitude: 44.6478, longitude: -63.5800))
        #expect(citadel?.name == "Petro-Canada Citadel Hill")
        #expect(citadel?.identifier != nil)
        let moncton = await lookup.nearestStation(to: Coordinate(latitude: 46.0878, longitude: -64.7782))
        #expect(moncton == nil, "Moncton is too far from any station")
    }

    @Test func eachFillUpIsLookedUpOnce() async {
        let lookup = MockGasStationLookup()
        let store = FuelStore.test(stations: lookup)
        await store.load()
        let located = store.refuels.filter { $0.location != nil }
        #expect(located.allSatisfy { $0.stationName != nil })
        let first = lookup.callCount
        #expect(first == store.refuels.filter { $0.location != nil }.count)
        await store.load()
        #expect(lookup.callCount == first, "the second load keeps the names")
        #expect(store.refuels.allSatisfy { $0.stationName != nil })
    }

    @Test func withoutAStationTheAddressIsUsed() async {
        // The mock fill-ups sit exactly on the mock stations (0 m away), so 1 m still finds one. A negative radius finds none.
        let lookup = MockGasStationLookup(maxDistanceM: -1)
        let store = FuelStore.test(stations: lookup)
        await store.load()
        let located = store.refuels.filter { $0.location != nil }
        #expect(!located.isEmpty)
        #expect(located.allSatisfy { $0.stationName == "1 Infinite Loop" && $0.stationID == nil })
    }

    @Test func aFillUpShowsTheReceiptPrice() {
        var refuel = Refuel(date: Date(), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .zone(2), centsPerLitre: 154.6, stationName: "Irving Bedford")
        #expect(refuel.displayedPlace == "Irving Bedford")
        #expect(refuel.displayedCentsPerLitre == 154.6)
        refuel.actualLitres = 30
        refuel.actualTotalCAD = Decimal(string: "46.80")
        #expect(abs((refuel.displayedCentsPerLitre ?? 0) - 156.0) < 0.0001)
    }
}
