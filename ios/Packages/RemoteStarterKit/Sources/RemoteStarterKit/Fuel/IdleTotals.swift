import Foundation

public struct IdleTotals: Sendable {
    public let count: Int
    public let duration: TimeInterval
    public let litres: Double?
    public let measured: Int
    public let priced: Int
    public let average: Decimal?

    public init(_ sessions: [IdleSession]) {
        count = sessions.count
        duration = sessions.reduce(0) { $0 + $1.duration }
        let readings = sessions.compactMap(\.fuelUsedL)
        measured = readings.count
        litres = readings.isEmpty ? nil : readings.reduce(0, +)
        let costs = sessions.compactMap(\.costCAD)
        priced = costs.count
        average = costs.isEmpty ? nil : costs.reduce(0, +) / Decimal(costs.count)
    }
}
