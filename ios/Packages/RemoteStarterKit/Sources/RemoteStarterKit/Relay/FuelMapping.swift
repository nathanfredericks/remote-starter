import Foundation

/// The tank's balance, what changed it, and the fuel that remote starts used.
extension RelayMapping {
    static func fuelInventory(_ dto: RelaySchemas.InventoryResponse) -> FuelInventory {
        FuelInventory(
            litres: dto.litresMl.map { Double($0) / 1000 },
            valueCAD: dto.valueMillicents.map { cad(millicents: $0) },
            averageCentsPerLitre: dto.averagePriceTenthsCentPerL.map { centsPerLitre(tenths: $0) },
            currentCentsPerLitre: dto.currentPriceTenthsCentPerL.map { centsPerLitre(tenths: $0) },
            confidence: InventoryConfidence(rawValue: dto.confidence) ?? .unknown,
            active: dto.active.map(idleSession),
            tankLitres: dto.tankLitres
        )
    }

    static func idleSession(_ dto: RelaySchemas.IdleSession) -> IdleSession {
        IdleSession(
            id: UInt64(clamping: dto.sessionId),
            start: Date(timeIntervalSince1970: Double(dto.startUnix)),
            duration: Double(dto.durationMs) / 1000,
            fuelUsedL: dto.fuelUsedMl.map { Double($0) / 1000 },
            coveragePct: dto.coveragePct,
            outcome: IdleOutcome(rawValue: dto.outcome) ?? .unknown,
            costCAD: dto.costMillicents.map { cad(millicents: $0) },
            averageCentsPerLitre: dto.averagePriceTenthsCentPerL.map { centsPerLitre(tenths: $0) },
            timestampEstimated: dto.timestampEstimated
        )
    }

    static func fuelHistoryEntry(_ dto: RelaySchemas.BalanceEntry) -> FuelHistoryEntry {
        FuelHistoryEntry(
            kind: FuelEntryKind(rawValue: dto.kind) ?? .unknown,
            relayID: UInt64(clamping: dto.id),
            date: Date(timeIntervalSince1970: Double(dto.unix)),
            deltaLitres: dto.deltaMl.map { Double($0) / 1000 },
            deltaCAD: dto.deltaMillicents.map { cad(millicents: $0) },
            balanceLitres: dto.balanceMl.map { Double($0) / 1000 },
            balanceCAD: dto.balanceMillicents.map { cad(millicents: $0) },
            averageCentsPerLitre: dto.averagePriceTenthsCentPerL.map { centsPerLitre(tenths: $0) }
        )
    }
}
