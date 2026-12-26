import CryptoKit
import Foundation

/// The relay's JSON types, as generated from `crates/relay-server/openapi.json`.
typealias RelaySchemas = Components.Schemas

/// Pure functions from the generated relay types to the domain model, and back for request bodies. All unit
/// conversion lives here. Functions that turn an age or a remaining time into a date take `now`, the receipt time.
///
/// Money is never a `Double`: prices are tenths of a cent per litre and costs are millicents (1/1000 of a cent), so
/// they convert to `Decimal` exactly.
enum RelayMapping {
    // MARK: Snapshot

    /// `ValidityFlags` bits in the snapshot's `flags`.
    enum Flag {
        static let fuelValid = 1 << 0
        static let doorsValid = 1 << 1
        static let historyGap = 1 << 2
        static let lowBatteryWarning = 1 << 3
        static let startLockout = 1 << 4
    }

    /// `UNKNOWN_FUEL_PCT_X2`.
    static let unknownFuel = 0xFF
    /// A `fuel_age_min` of `u16::MAX` means the age is unknown; the reading is then as old as the snapshot.
    static let unknownFuelAge = 0xFFFF

    /// `snapshotAge` is how long the relay had held the snapshot when it was fetched. The ages and the time left in it
    /// were true when the car made it, so they count from then.
    static func snapshot(_ dto: RelaySchemas.TelemetrySnapshotDto, now: Date, snapshotAge: TimeInterval = 0) -> Snapshot {
        let flags = dto.flags
        let madeAt = now.addingTimeInterval(-max(0, snapshotAge))
        let state = vehicleState(dto.vehicleState, now: madeAt)
        var fuel: FuelReading?
        if flags & Flag.fuelValid != 0, dto.fuelPctX2 != unknownFuel {
            let observedAt = dto.fuelAgeMin == unknownFuelAge ? madeAt : madeAt.addingTimeInterval(-Double(dto.fuelAgeMin) * 60)
            fuel = FuelReading(percent: Double(dto.fuelPctX2) / 2, observedAt: observedAt)
        }
        var cabin: CabinReading?
        if let tenths = dto.cabinCX10 {
            cabin = CabinReading(temperatureC: Double(tenths) / 10, observedAt: madeAt)
        }
        return Snapshot(
            batteryVolts: Double(dto.vbatMv) / 1000,
            fuel: fuel,
            doors: flags & Flag.doorsValid != 0 ? DoorSet(rawValue: UInt8(truncatingIfNeeded: dto.doorsAjarMask)) : nil,
            lockState: LockState(rawValue: dto.lockState) ?? .unknown,
            lockIsLive: dto.lockLive,
            lockIsFromPress: dto.lockFromPress ?? false,
            vehicleState: state,
            location: location(dto.location, now: madeAt),
            historyGap: flags & Flag.historyGap != 0,
            lowBatteryWarning: flags & Flag.lowBatteryWarning != 0,
            startLockout: flags & Flag.startLockout != 0,
            needsRepair: dto.needsRepair,
            rangeKm: dto.rangeKm,
            rangeEstimated: dto.rangeEstimated,
            odometerKm: dto.odometerKm,
            // The firmware's coolant value is only meaningful while the engine is being cranked or runs.
            coolantC: state.isEngineActive ? dto.coolantC : nil,
            cabin: cabin
        )
    }

    static func vehicleState(_ dto: RelaySchemas.VehicleStateDto, now: Date) -> VehicleState {
        switch dto {
        case .parked: .parked
        case .cranking: .cranking
        case .remoteRunning(let value): .remoteRunning(endsAt: now.addingTimeInterval(Double(value.remainingS)))
        case .drivingHidden: .drivingHidden
        case .faultCooldown(let value): .faultCooldown(endsAt: now.addingTimeInterval(Double(value.remainingS)))
        case .lowBatteryLockout: .lowBatteryLockout
        case .hibernating: .hibernating
        }
    }

    static func location(_ dto: RelaySchemas.LocationDto, now: Date) -> LocationReport {
        func fix(latE7: Int32, lonE7: Int32, accuracyM: Int, ageMin: Int) -> Fix {
            Fix(
                coordinate: Coordinate(latE7: latE7, lonE7: lonE7),
                accuracyMeters: Double(accuracyM),
                observedAt: now.addingTimeInterval(-Double(ageMin) * 60)
            )
        }
        switch dto {
        case .movingHidden: return .movingHidden
        case .unknown: return .unknown
        case .parkedFix(let value):
            return .parkedFix(fix(latE7: value.latE7, lonE7: value.lonE7, accuracyM: value.accM, ageMin: value.ageMin))
        case .staleGarageFix(let value):
            return .staleGarageFix(fix(latE7: value.latE7, lonE7: value.lonE7, accuracyM: value.accM, ageMin: value.ageMin))
        }
    }

    // MARK: Status and commands

    /// The relay does not report the firmware version yet, so it is always nil.
    static func status(_ dto: RelaySchemas.DeviceShadowDto, now: Date) -> DeviceStatus {
        DeviceStatus(
            online: dto.online,
            lastSeen: dto.lastSeenMsAgo.map { now.addingTimeInterval(-Double($0) / 1000) },
            // The snapshot DTO has no age of its own. The shadow's time since the last datagram is the nearest thing,
            // and the held snapshot is at least that old, so it never overstates the time left.
            latestSnapshot: dto.latestSnapshot.map { snapshot($0, now: now, snapshotAge: Double(dto.lastSeenMsAgo ?? 0) / 1000) },
            firmwareVersion: nil
        )
    }

    static func commandResult(_ dto: RelaySchemas.CommandResponse, now: Date) -> CommandResult {
        CommandResult(outcome: outcome(dto.outcome), snapshot: snapshot(dto.snapshot, now: now))
    }

    /// A reason or fault name this app doesn't know becomes `.unknown`.
    static func outcome(_ dto: RelaySchemas.CommandOutcomeDto) -> CommandOutcome {
        switch dto {
        case .confirmed: .confirmed
        case .refused(let value): .refused(RefusalReason(rawValue: value.reason) ?? .unknown)
        case .faultAborted(let value): .faultAborted(FaultCode(rawValue: value.fault) ?? .unknown)
        }
    }

    // MARK: Push

    static func pushTokenKind(_ kind: PushTokenKind) -> RelaySchemas.PushTokenKind {
        switch kind {
        case .alert: .alert
        case .liveActivity: .liveActivity
        case .widgets: .widgets
        case .controls: .controls
        }
    }

    // MARK: Alerts

    static func alert(_ dto: RelaySchemas.AlertEventDto) -> AlertEvent {
        switch dto {
        case .fault(let value): .fault(FaultCode(rawValue: value.fault) ?? .unknown)
        case .lowBatteryWarning(let value): .lowBatteryWarning(volts: Double(value.vbatMv) / 1000)
        case .remoteStartExpired: .remoteStartExpired
        case .otaCompleted(let value): .otaCompleted(version: FirmwareVersion(wireValue: UInt32(truncatingIfNeeded: value.firmwareVersion)))
        case .warmupReady(let value): .warmupReady(coolantC: value.coolantC)
        case .parked: .parked
        case .refuelDetected: .refuelDetected
        }
    }

    /// `raised_unix`: when the car raised the alert. nil when the relay can't place it in time.
    static func date(unix: Int?) -> Date? {
        unix.map { Date(timeIntervalSince1970: Double($0)) }
    }

    // MARK: Trips and fill-ups

    /// A UUID that is the same for the same relay record on every launch, so identity and the names found for it survive a
    /// reload. It is the first 16 bytes of SHA-256 over `"remote-starter/<kind>/<device id>/<record id>"` (the device
    /// id lowercased), with the version nibble set to 8 (RFC 9562 custom UUID) and the RFC 4122 variant bits.
    static func stableID(kind: String, deviceID: String, number: Int) -> UUID {
        let digest = SHA256.hash(data: Data("remote-starter/\(kind)/\(deviceID.lowercased())/\(number)".utf8))
        var bytes = Array(digest.prefix(16))
        bytes[6] = (bytes[6] & 0x0F) | 0x80
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
        ))
    }

    static func trip(_ dto: RelaySchemas.TripEntry) -> Trip {
        let cents = dto.priceTenthsCentPerL.map { centsPerLitre(tenths: $0) }
        var trip = Trip(
            id: stableID(kind: "trip", deviceID: dto.deviceId, number: dto.tripId),
            relayID: UInt32(exactly: dto.tripId),
            start: Date(timeIntervalSince1970: Double(dto.startUnix)),
            end: Date(timeIntervalSince1970: Double(dto.endUnix)),
            startPoint: dto.startFix.map(point),
            endPoint: dto.endFix.map(point),
            distanceKm: Double(dto.distanceM) / 1000,
            fuelUsedL: Double(dto.fuelUsedMl) / 1000,
            fuelMethod: fuelMethod(dto.fuelMethod),
            priceZone: zone(dto.zone),
            centsPerLitre: cents,
            maxSpeedKmh: Double(dto.maxSpeedKmh)
        )
        trip.inventoryCostCAD = dto.inventoryCostMillicents.map { cad(millicents: $0) }
        trip.averageCentsPerLitre = dto.averagePriceTenthsCentPerL.map { centsPerLitre(tenths: $0) }
        // The initializer works a cost out from the price when none is passed; what the fuel in the tank cost (or the
        // relay's null) wins.
        trip.costCAD = trip.inventoryCostCAD
        trip.distanceQuality = dto.distanceQuality.flatMap { DistanceQuality(rawValue: $0) }
        return trip
    }

    static func refuel(_ dto: RelaySchemas.RefuelView) -> Refuel {
        var refuel = Refuel(
            id: stableID(kind: "refuel", deviceID: dto.deviceId, number: dto.refuelId),
            relayID: UInt64(exactly: dto.refuelId),
            date: Date(timeIntervalSince1970: Double(dto.detectedUnix)),
            location: dto.location.map(point),
            pctBefore: Double(dto.pctBeforeX2) / 2,
            pctAfter: Double(dto.pctAfterX2) / 2,
            estimatedLitres: Double(dto.estLitresMl) / 1000,
            priceZone: zone(dto.zone),
            centsPerLitre: dto.priceTenthsCentPerL.map { centsPerLitre(tenths: $0) },
            actualLitres: dto.actualLitresMl.map { Double($0) / 1000 },
            actualTotalCAD: dto.actualTotalMillicents.map { cad(millicents: $0) }
        )
        // As for trips: the relay's estimated cost (or its null) wins over the initializer's own sum.
        refuel.estimatedCostCAD = dto.costMillicents.map { cad(millicents: $0) }
        refuel.resolvedLitres = Double(dto.litresMl) / 1000
        refuel.resolvedTotalCAD = dto.totalMillicents.map { cad(millicents: $0) }
        refuel.inventoryCostCAD = dto.inventoryCostMillicents.map { cad(millicents: $0) }
        refuel.averageCentsPerLitre = dto.averagePriceTenthsCentPerL.map { centsPerLitre(tenths: $0) }
        return refuel
    }

    static func point(_ fix: RelaySchemas.Fix) -> GPSPoint {
        GPSPoint(lat: Double(fix.latE7) / 1e7, lon: Double(fix.lonE7) / 1e7, accuracyM: Double(fix.accuracyM))
    }

    /// `"Maf"`, `"LevelDelta"`, `"Estimate"`; anything else (including `"Unknown"`) is `.unknown`.
    static func fuelMethod(_ name: String) -> FuelMethod {
        switch name {
        case "Maf": .maf
        case "LevelDelta": .levelDelta
        case "Estimate": .estimate
        default: .unknown
        }
    }

    /// The relay sends null outside Nova Scotia. A number outside 1 to 6 is treated the same way.
    static func zone(_ number: Int?) -> PriceZone {
        number.map { PriceZone(number: $0) } ?? .outOfProvince
    }

    // MARK: Money and volume

    /// Tenths of a cent per litre to cents per litre: 1546 is 154.6.
    static func centsPerLitre(tenths: Int) -> Double {
        Double(tenths) / 10
    }

    /// Millicents to dollars, exactly: 4_810_000 is 48.10.
    static func cad(millicents: Int64) -> Decimal {
        Decimal(millicents) / Decimal(100_000)
    }

    /// Dollars to whole millicents, rounded to the nearest one. nil when the amount does not fit.
    static func millicents(cad: Decimal) -> Int64? {
        var scaled = cad * Decimal(100_000)
        var rounded = Decimal()
        NSDecimalRound(&rounded, &scaled, 0, .plain)
        // `Decimal`'s description is locale independent and has no fraction once rounded.
        return Int64(rounded.description)
    }

    /// Litres to whole millilitres, rounded to the nearest one.
    static func millilitres(litres: Double) -> Int {
        Int((litres * 1000).rounded())
    }

    // MARK: Fuel prices

    /// The current lowest price of each zone.
    static func fuelPrices(_ dto: RelaySchemas.FuelPricesDto) -> [FuelPrice] {
        dto.current.map { record in
            FuelPrice(
                zone: PriceZone(number: record.zone),
                centsPerLitre: centsPerLitre(tenths: record.minTenthsCent),
                effectiveDate: Date(timeIntervalSince1970: Double(record.effectiveUnix))
            )
        }
    }

    // MARK: Settings

    /// The relay's document merged into `local`. Run time and the walk-away switch live only on the phone and are
    /// kept. A climate field the relay leaves out takes the relay's default, which is also the app's default. A missing
    /// or null `unlocked_reminder_min` is Off (the relay always sends the key; null is Off).
    static func settings(_ dto: RelaySchemas.Settings, merging local: AppSettings) -> AppSettings {
        let defaults = ClimateReminderSettings()
        let climate = dto.climate
        var merged = local
        merged.climate = ClimateReminderSettings(
            enabled: climate?.enabled ?? defaults.enabled,
            heatBelowC: climate?.heatBelowC ?? defaults.heatBelowC,
            acAboveC: climate?.acAboveC ?? defaults.acAboveC,
            notifyMildDays: climate?.notifyMildDays ?? defaults.notifyMildDays,
            home: climate?.home.map { GPSPoint(lat: $0.lat, lon: $0.lon) },
            homeRadiusM: climate?.homeRadiusM ?? defaults.homeRadiusM
        )
        merged.reminders = ReminderSettings(
            walkAway: local.reminders.walkAway,
            stillUnlockedAfterMinutes: dto.unlockedReminderMin
        )
        merged.manualFuelPrice = dto.manualPriceTenthsCent.map { ManualFuelPrice(centsPerLitre: centsPerLitre(tenths: $0)) }
        return merged
    }

    /// The PUT body: climate, the unlocked reminder and the manual price. Run time and the walk-away switch stay on
    /// the phone. An Off reminder is left out of the body, which the relay reads as off.
    static func settingsBody(_ settings: AppSettings) -> RelaySchemas.Settings {
        let climate = settings.climate
        return RelaySchemas.Settings(
            climate: RelaySchemas.ClimateSettings(
                acAboveC: climate.acAboveC,
                enabled: climate.enabled,
                heatBelowC: climate.heatBelowC,
                home: climate.home.map { RelaySchemas.Home(lat: $0.lat, lon: $0.lon) },
                homeRadiusM: climate.homeRadiusM,
                notifyMildDays: climate.notifyMildDays
            ),
            manualPriceTenthsCent: settings.manualFuelPrice.map { Int(($0.centsPerLitre * 10).rounded()) },
            unlockedReminderMin: settings.reminders.stillUnlockedAfterMinutes
        )
    }

    // MARK: Maintenance

    static func maintenance(_ dto: RelaySchemas.MaintenanceDto) -> Maintenance {
        Maintenance(lastOilChangeKm: dto.lastOilChangeKm, oilIntervalKm: dto.oilIntervalKm)
    }
}
