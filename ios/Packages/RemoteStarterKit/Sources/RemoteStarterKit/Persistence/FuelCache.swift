import Foundation

struct FuelCache: Codable, Sendable {
    var inventory: FuelInventory?
    var history: [FuelHistoryEntry]
    var sessions: [IdleSession]
    var trips: [Trip]
    var refuels: [Refuel]

    static let name = "fuel"

    /// Without the active run, which is old news by the next launch.
    func save(_ url: URL) {
        var copy = self
        copy.inventory?.active = nil
        CacheFile.save(copy, to: url)
    }
}
