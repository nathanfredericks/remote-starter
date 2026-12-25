import Foundation

/// One polygon of a price zone: an outer ring and any holes. Coordinates are WGS84.
public struct ZoneShape: Sendable, Hashable, Identifiable {
    public var id: Int
    public var zone: Int
    public var name: String
    /// The Port Hawkesbury area, which takes precedence over the county polygon under it.
    public var isOverlay: Bool
    public var outer: [Coordinate]
    public var holes: [[Coordinate]]

    var minLat: Double, maxLat: Double, minLon: Double, maxLon: Double

    init(id: Int, zone: Int, name: String, isOverlay: Bool, rings: [[Coordinate]]) {
        self.id = id
        self.zone = zone
        self.name = name
        self.isOverlay = isOverlay
        outer = rings.first ?? []
        holes = Array(rings.dropFirst())
        minLat = outer.map(\.latitude).min() ?? 0
        maxLat = outer.map(\.latitude).max() ?? 0
        minLon = outer.map(\.longitude).min() ?? 0
        maxLon = outer.map(\.longitude).max() ?? 0
    }

    /// Inside the outer ring and outside every hole.
    public func contains(_ point: Coordinate) -> Bool {
        guard point.latitude >= minLat, point.latitude <= maxLat, point.longitude >= minLon, point.longitude <= maxLon else { return false }
        guard Self.ring(outer, contains: point) else { return false }
        return !holes.contains { Self.ring($0, contains: point) }
    }

    /// The even-odd rule on longitude (x) and latitude (y).
    static func ring(_ ring: [Coordinate], contains point: Coordinate) -> Bool {
        guard ring.count >= 3 else { return false }
        var inside = false
        var previous = ring[ring.count - 1]
        for current in ring {
            let crosses = (current.latitude > point.latitude) != (previous.latitude > point.latitude)
            if crosses {
                let t = (point.latitude - current.latitude) / (previous.latitude - current.latitude)
                let x = current.longitude + t * (previous.longitude - current.longitude)
                if point.longitude < x { inside.toggle() }
            }
            previous = current
        }
        return inside
    }

    /// The area of the outer ring in square degrees, for picking the biggest piece of a zone.
    var area: Double {
        var sum = 0.0
        var previous = outer.last ?? Coordinate(latitude: 0, longitude: 0)
        for current in outer {
            sum += previous.longitude * current.latitude - current.longitude * previous.latitude
            previous = current
        }
        return abs(sum) / 2
    }

    var centroid: Coordinate {
        guard !outer.isEmpty else { return Coordinate(latitude: 0, longitude: 0) }
        return Coordinate(
            latitude: outer.map(\.latitude).reduce(0, +) / Double(outer.count),
            longitude: outer.map(\.longitude).reduce(0, +) / Double(outer.count)
        )
    }
}

/// Nova Scotia's six fuel price zones as polygons, loaded once from `ns-price-zones.geojson`.
public struct PriceZoneMap: Sendable {
    public let shapes: [ZoneShape]

    public init(shapes: [ZoneShape]) {
        self.shapes = shapes
    }

    private struct Collection: Decodable {
        struct Feature: Decodable {
            struct Properties: Decodable {
                var zone: Int
                var name: String?
                var overlay: Bool?
            }

            struct Geometry: Decodable {
                var type: String
                /// A Polygon is [ring][point][lon, lat]. A MultiPolygon is [polygon][ring][point][lon, lat].
                var polygons: [[[[Double]]]]

                private enum Keys: String, CodingKey { case type, coordinates }

                init(from decoder: any Decoder) throws {
                    let container = try decoder.container(keyedBy: Keys.self)
                    type = try container.decode(String.self, forKey: .type)
                    if type == "MultiPolygon" {
                        polygons = try container.decode([[[[Double]]]].self, forKey: .coordinates)
                    } else {
                        polygons = [try container.decode([[[Double]]].self, forKey: .coordinates)]
                    }
                }
            }

            var properties: Properties
            var geometry: Geometry
        }

        var features: [Feature]
    }

    /// Reads GeoJSON data. Coordinates in the file are [longitude, latitude].
    public static func decode(_ data: Data) throws -> PriceZoneMap {
        let collection = try JSONDecoder().decode(Collection.self, from: data)
        var shapes: [ZoneShape] = []
        for feature in collection.features {
            for polygon in feature.geometry.polygons {
                let rings = polygon.map { ring in
                    ring.compactMap { pair in pair.count >= 2 ? Coordinate(latitude: pair[1], longitude: pair[0]) : nil }
                }
                shapes.append(ZoneShape(
                    id: shapes.count, zone: feature.properties.zone, name: feature.properties.name ?? "",
                    isOverlay: feature.properties.overlay ?? false, rings: rings
                ))
            }
        }
        return PriceZoneMap(shapes: shapes)
    }

    private static func load(_ resource: String) -> PriceZoneMap {
        guard let url = Bundle.module.url(forResource: resource, withExtension: "geojson"),
              let data = try? Data(contentsOf: url), let map = try? decode(data) else { return PriceZoneMap(shapes: []) }
        return map
    }

    /// The detailed map that ships in RemoteStarterKit's resources, used for every zone lookup. Empty if the file is missing, so the screen shows no shapes instead of crashing.
    public static let bundled: PriceZoneMap = load("ns-price-zones")

    /// The same zones dissolved into one outline each and simplified, for drawing only. Made by `scripts/make-zone-display.sh`.
    public static let bundledDisplay: PriceZoneMap = load("ns-price-zones-display")

    /// The zone at `point`. The overlay wins over the county polygon under it, and a point in no polygon is outside the province.
    public func zone(at point: Coordinate) -> PriceZone {
        if let overlay = shapes.first(where: { $0.isOverlay && $0.contains(point) }) { return PriceZone(number: overlay.zone) }
        if let shape = shapes.first(where: { !$0.isOverlay && $0.contains(point) }) { return PriceZone(number: shape.zone) }
        return .outOfProvince
    }

    /// Every polygon of a zone, for drawing.
    public func shapes(in zone: Int) -> [ZoneShape] { shapes.filter { $0.zone == zone } }

    /// Where to put a zone's label: the centre of its largest polygon.
    public func labelCoordinate(for zone: Int) -> Coordinate? {
        shapes(in: zone).max { $0.area < $1.area }?.centroid
    }
}

/// How a zone's price compares with the others, for the map: how dark its fill is, and which zones are the cheapest.
public enum ZoneShading {
    public static let opacityRange: ClosedRange<Double> = 0.18...0.62

    /// A pricier zone is darker. Only the spread between zones matters, so it is stretched across the range.
    public static func opacity(price: Double, prices: [Double]) -> Double {
        guard let low = prices.min(), let high = prices.max(), high > low else { return (opacityRange.lowerBound + opacityRange.upperBound) / 2 }
        let t = (price - low) / (high - low)
        return opacityRange.lowerBound + t * (opacityRange.upperBound - opacityRange.lowerBound)
    }

    /// The cheapest zones get the Lowest price label, once the zones differ.
    public static func isLowest(price: Double, prices: [Double]) -> Bool {
        guard let low = prices.min(), let high = prices.max() else { return false }
        return low < high && price == low
    }
}
