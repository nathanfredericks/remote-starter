import Foundation
import RemoteStarterKit
import Testing

@MainActor
struct IdleTotalsTests {
    private func session(_ id: Int, litres: String, cost: String) throws -> IdleSession {
        let json = """
        {"id":\(id),"start":0,"duration":332,"fuelUsedL":\(litres),
         "coveragePct":100,"outcome":"takeover","costCAD":\(cost)}
        """
        return try JSONDecoder().decode(IdleSession.self, from: Data(json.utf8))
    }

    @Test func partialPricingUsesOnlyPricedStarts() throws {
        let totals = IdleTotals([
            try session(1, litres: "0.16", cost: "0.24"),
            try session(2, litres: "0.13", cost: "null"),
            try session(3, litres: "null", cost: "null"),
            try session(4, litres: "0.20", cost: "0.30")
        ])
        #expect(totals.count == 4)
        #expect(totals.duration == 1328)
        #expect(totals.priced == 2)
        #expect(totals.measured == 3)
        #expect(totals.average == Decimal(27) / 100)
        let volume = try #require(totals.litres)
        #expect(abs(volume - 0.49) < 0.000001)
    }

    @Test func noPricePreservesVolume() throws {
        let totals = IdleTotals([try session(1, litres: "0.16", cost: "null")])
        #expect(totals.litres == 0.16)
        #expect(totals.average == nil)
    }

    @Test func missingReadingsDoNotBecomeZero() throws {
        let totals = IdleTotals([try session(1, litres: "null", cost: "null")])
        #expect(totals.litres == nil)
        #expect(totals.average == nil)
        #expect(totals.duration == 332)
    }

    @Test func emptyPeriodHasNoAverage() {
        let totals = IdleTotals([])
        #expect(totals.count == 0)
        #expect(totals.average == nil)
    }
}
