import Foundation
import Testing
@testable import RemoteStarterKit

@Suite(.timeLimit(.minutes(1)))
struct MockTankTests {
    private static let now = Date(timeIntervalSinceReferenceDate: 785_000_000)

    private func service(_ fuelLoad: FuelLoadBehavior = .normal, now: Date = Self.now) -> MockVehicleService {
        MockVehicleService(initial: PreviewFixtures.baseSnapshot(now: now), timeScale: 2000, now: { now }, fuelLoad: fuelLoad)
    }

    /// The mock's drives depend on the weekday.
    @Test(arguments: 0..<7)
    func everyBalanceFollowsFromTheOneBefore(day: Int) async throws {
        let history = try await service(now: Self.now.addingTimeInterval(Double(day) * 86_400)).fuelHistory()
        #expect(Set(history.map(\.kind)) == [.opening, .trip, .idle, .refuel, .adjustment])
        #expect(Set(history.map(\.id)).count == history.count)
        #expect(history.last?.kind == .opening)
        for (row, older) in zip(history, history.dropFirst()) {
            let balance = try #require(row.balanceLitres)
            let before = try #require(older.balanceLitres)
            #expect(row.date >= older.date)
            #expect(abs(balance - before - (row.deltaLitres ?? 0)) < 0.001, "\(row.id)")
            #expect(balance > 1 && balance < MockTank.tankLitres, "\(row.id)")
            #expect(row.balanceCAD != nil)
        }
        #expect(history.contains { $0.kind == .idle && $0.deltaLitres == nil && $0.deltaCAD == nil }, "a run without a reading")
        #expect(history.contains { $0.kind == .idle && $0.deltaLitres != nil && $0.deltaCAD == nil }, "a run without a price")
    }

    @Test func theTankIsWhereItsHistoryEnds() async throws {
        let service = service()
        let tank = try await service.fuelInventory()
        let history = try await service.fuelHistory()
        let newest = try #require(history.first)
        #expect(tank.confidence == .estimated)
        #expect(tank.litres == newest.balanceLitres)
        #expect(tank.valueCAD == newest.balanceCAD)
        #expect(tank.averageCentsPerLitre == newest.averageCentsPerLitre)
    }

    @Test func aFillUpEnteredByHandAddsToTheTank() async throws {
        let service = service()
        let before = try await service.fuelInventory().litres
        _ = try await service.addRefuel(date: Self.now, actualLitres: 10, actualTotal: 16, requestID: UUID())
        let after = try await service.fuelInventory().litres
        #expect(abs((after ?? 0) - (before ?? 0) - 10) < 0.001)
    }

    @Test func aNewCarHasOnlyItsOpeningBalance() async throws {
        let service = service(.opening)
        let history = try await service.fuelHistory()
        #expect(history.map(\.kind) == [.opening])
        #expect(try await service.fuelInventory().confidence == .initial)
        #expect(try await service.distanceHistory().isEmpty)
        #expect(try await service.refuels().isEmpty)
        #expect(try await service.idleSessions().isEmpty)
    }

    @Test func aFillUpWithoutLitresLeavesTheValueUnknownUntilTheyAreEntered() async throws {
        let service = service(.uncertain)
        let tank = try await service.fuelInventory()
        #expect(tank.confidence == .uncertain)
        #expect(tank.litres != nil && tank.valueCAD == nil && tank.averageCentsPerLitre == nil)
        let refuels = try await service.refuels()
        let latest = try #require(refuels.last)
        #expect(latest.displayedLitres == 0 && latest.displayedCostCAD == 40)
        _ = try await service.updateRefuel(latest, actualLitres: 12, actualTotal: 20)
        let corrected = try await service.fuelInventory()
        #expect(corrected.confidence == .estimated)
        #expect(corrected.valueCAD != nil)
    }
}
