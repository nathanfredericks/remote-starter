import Foundation
import Testing
@testable import RemoteStarterKit

/// Relay JSON decoded with the generated types and mapped to the domain model.
struct RelayMappingTests {
    private let now = Date(timeIntervalSince1970: 1_796_573_000)
    private typealias Schemas = RelaySchemas

    private func snapshot(_ json: String) throws -> Snapshot {
        RelayMapping.snapshot(try RelayJSON.decode(Schemas.TelemetrySnapshotDto.self, json), now: now)
    }

    // MARK: Snapshot

    @Test func aParkedSnapshotMapsEveryField() throws {
        let mapped = try snapshot(RelayJSON.snapshot())
        let expected = Snapshot(
            batteryVolts: 12.6,
            fuel: FuelReading(percent: 80, observedAt: now.addingTimeInterval(-180)),
            doors: [.driverFront, .trunk],
            lockState: .locked,
            lockIsLive: true,
            vehicleState: .parked,
            location: .parkedFix(Fix(coordinate: Coordinate(latitude: 44.6476, longitude: -63.5806), accuracyMeters: 12, observedAt: now.addingTimeInterval(-180))),
            historyGap: false, lowBatteryWarning: false, startLockout: false, needsRepair: false,
            rangeKm: 420, rangeEstimated: false, odometerKm: 123_456,
            // Coolant is dropped while parked.
            coolantC: nil,
            cabin: CabinReading(temperatureC: 21.5, observedAt: now)
        )
        #expect(mapped == expected)
    }

    @Test func everyVehicleStateMaps() throws {
        let cases: [(String, VehicleState)] = [
            (#"{"type":"Parked"}"#, .parked),
            // The wire still carries an attempt number. The app has one crank attempt and ignores it.
            (#"{"type":"Cranking","attempt":1}"#, .cranking),
            (#"{"type":"RemoteRunning","remaining_s":840}"#, .remoteRunning(endsAt: now.addingTimeInterval(840))),
            (#"{"type":"DrivingHidden"}"#, .drivingHidden),
            (#"{"type":"FaultCooldown","remaining_s":30}"#, .faultCooldown(endsAt: now.addingTimeInterval(30))),
            (#"{"type":"LowBatteryLockout"}"#, .lowBatteryLockout),
            (#"{"type":"Hibernating"}"#, .hibernating),
        ]
        for (json, state) in cases {
            let mapped = try snapshot(RelayJSON.snapshot(vehicleState: json))
            #expect(mapped.vehicleState == state, "\(json)")
            // Coolant is kept only while the engine is cranking or running.
            #expect(mapped.coolantC == (state.isEngineActive ? 88 : nil), "\(json)")
        }
    }

    @Test func everyLocationTypeMaps() throws {
        let fix = Fix(coordinate: Coordinate(latitude: 44.6476, longitude: -63.5806), accuracyMeters: 12, observedAt: now.addingTimeInterval(-180))
        let cases: [(String, LocationReport)] = [
            (#"{"type":"MovingHidden"}"#, .movingHidden),
            (RelayJSON.parkedFix, .parkedFix(fix)),
            (#"{"type":"StaleGarageFix","lat_e7":446476000,"lon_e7":-635806000,"acc_m":12,"age_min":3}"#, .staleGarageFix(fix)),
            (#"{"type":"Unknown"}"#, .unknown),
        ]
        for (json, location) in cases {
            #expect(try snapshot(RelayJSON.snapshot(location: json)).location == location, "\(json)")
        }
    }

    @Test func flagBitsMapOneByOne() throws {
        // History gap, low battery and lockout set; fuel and doors not valid.
        let flagged = try snapshot(RelayJSON.snapshot(flags: 0b1_1100))
        #expect(flagged.fuel == nil)
        #expect(flagged.doors == nil)
        #expect(flagged.historyGap && flagged.lowBatteryWarning && flagged.startLockout)

        let clear = try snapshot(RelayJSON.snapshot(flags: 0))
        #expect(!clear.historyGap && !clear.lowBatteryWarning && !clear.startLockout)

        let doorsOnly = try snapshot(RelayJSON.snapshot(doorsMask: 0, flags: 0b10))
        #expect(doorsOnly.doors == DoorSet())
        #expect(doorsOnly.fuel == nil)
    }

    @Test func fuelIsNilWhenUnknownAndDatedNowWhenItsAgeIsUnknown() throws {
        #expect(try snapshot(RelayJSON.snapshot(fuelPctX2: 0xFF, flags: 1)).fuel == nil)
        #expect(try snapshot(RelayJSON.snapshot(fuelPctX2: 101, fuelAgeMin: 65_535)).fuel == FuelReading(percent: 50.5, observedAt: now))
        #expect(try snapshot(RelayJSON.snapshot(fuelPctX2: 0, fuelAgeMin: 0)).fuel == FuelReading(percent: 0, observedAt: now))
    }

    @Test func otherSnapshotFields() throws {
        let mapped = try snapshot(RelayJSON.snapshot(
            vbatMv: 11_750, lockState: "Ajar", lockLive: false, cabinCX10: "null", needsRepair: true,
            rangeKm: "null", rangeEstimated: true, odometerKm: "null"
        ))
        #expect(mapped.batteryVolts == 11.75)
        #expect(mapped.lockState == .unknown)
        #expect(!mapped.lockIsLive)
        #expect(mapped.cabin == nil)
        #expect(mapped.needsRepair && mapped.rangeEstimated)
        #expect(mapped.rangeKm == nil && mapped.odometerKm == nil)
        #expect(try snapshot(RelayJSON.snapshot(lockState: "Unlocked")).lockState == .unlocked)
        #expect(try snapshot(RelayJSON.snapshot(lockState: "Unknown")).lockState == .unknown)
        // An older relay leaves the flag out.
        #expect(try !snapshot(RelayJSON.snapshot()).lockIsFromPress)
        let pressed = try snapshot(RelayJSON.snapshot(lockLive: false, lockFromPress: true))
        #expect(pressed.lockIsFromPress && pressed.lockState == .locked && pressed.reportedLockState == .unknown)
    }

    // MARK: Status and commands

    @Test func statusMapsLastSeenAndSnapshot() throws {
        let status = RelayMapping.status(try RelayJSON.decode(Schemas.DeviceShadowDto.self, RelayJSON.status()), now: now)
        let seen = now.addingTimeInterval(-1.5)
        #expect(status.online)
        #expect(status.lastSeen == seen)
        let held = try RelayJSON.decode(Schemas.TelemetrySnapshotDto.self, RelayJSON.snapshot())
        #expect(status.latestSnapshot == RelayMapping.snapshot(held, now: seen))
        #expect(status.firmwareVersion == nil)

        let empty = RelayMapping.status(
            try RelayJSON.decode(Schemas.DeviceShadowDto.self, RelayJSON.status(online: false, lastSeenMsAgo: "null", snapshot: "null")), now: now
        )
        #expect(empty == DeviceStatus(online: false, lastSeen: nil, latestSnapshot: nil, firmwareVersion: nil))
    }

    /// Out of reach for 8 hours. The ages in the snapshot were true when the car made it.
    @Test func whatASilentCarReportedIsAsOldAsItsSilence() throws {
        let json = RelayJSON.status(online: false, lastSeenMsAgo: "28800000", snapshot: RelayJSON.snapshot(fuelAgeMin: 65_535))
        let held = RelayMapping.status(try RelayJSON.decode(Schemas.DeviceShadowDto.self, json), now: now).latestSnapshot
        let made = now.addingTimeInterval(-8 * 3600)
        #expect(held?.location.fix?.observedAt == made.addingTimeInterval(-180))
        #expect(held?.cabin?.observedAt == made)
        #expect(held?.fuel?.observedAt == made)
    }

    @Test func commandOutcomesMapWithUnknownFallbacks() throws {
        let cases: [(String, CommandOutcome)] = [
            (#"{"status":"confirmed"}"#, .confirmed),
            (#"{"status":"refused","reason":"NotParked"}"#, .refused(.notParked)),
            (#"{"status":"refused","reason":"FuelUnknown"}"#, .refused(.fuelUnknown)),
            (#"{"status":"refused","reason":"Busy"}"#, .refused(.busy)),
            (#"{"status":"refused","reason":"SomethingNew"}"#, .refused(.unknown)),
            (#"{"status":"fault_aborted","fault":"CanBusFault"}"#, .faultAborted(.canBusFault)),
            (#"{"status":"fault_aborted","fault":"SomethingNew"}"#, .faultAborted(.unknown)),
        ]
        for (json, outcome) in cases {
            let result = RelayMapping.commandResult(try RelayJSON.decode(Schemas.CommandResponse.self, RelayJSON.commandResponse(json)), now: now)
            #expect(result.outcome == outcome, "\(json)")
            #expect(result.snapshot == (try snapshot(RelayJSON.snapshot())))
        }
    }

    // MARK: Alerts

    @Test func everyAlertKindMaps() throws {
        let cases: [(String, AlertEvent)] = [
            (#"{"kind":"fault","fault":"MidRunStall"}"#, .fault(.midRunStall)),
            (#"{"kind":"fault","fault":"CanBusFault"}"#, .fault(.canBusFault)),
            (#"{"kind":"fault","fault":"FluxCapacitor"}"#, .fault(.unknown)),
            (#"{"kind":"low_battery_warning","vbat_mv":11900}"#, .lowBatteryWarning(volts: 11.9)),
            (#"{"kind":"remote_start_expired"}"#, .remoteStartExpired),
            (#"{"kind":"ota_completed","firmware_version":65793}"#, .otaCompleted(version: FirmwareVersion(1, 1, 1))),
            (#"{"kind":"warmup_ready","coolant_c":60}"#, .warmupReady(coolantC: 60)),
            (#"{"kind":"parked","source":"KeyOff","last_fix":null,"fuel_pct_x2":150,"odometer_km":1012}"#, .parked),
            (#"{"kind":"refuel_detected","pct_before_x2":40,"pct_after_x2":160,"location":null}"#, .refuelDetected),
        ]
        for (json, alert) in cases {
            #expect(RelayMapping.alert(try RelayJSON.decode(Schemas.AlertEventDto.self, json)) == alert, "\(json)")
        }
        #expect(RelayMapping.date(unix: 1_796_572_900) == Date(timeIntervalSince1970: 1_796_572_900))
        #expect(RelayMapping.date(unix: nil) == nil)
    }

    // MARK: Trips and fill-ups

    @Test func theAPITripMaps() throws {
        let trip = RelayMapping.trip(try RelayJSON.decode(Schemas.TripEntry.self, RelayJSON.trip))
        #expect(trip.id == RelayMapping.stableID(kind: "trip", deviceID: RelayJSON.deviceID, number: 5))
        #expect(trip.relayID == 5)
        #expect(trip.start == Date(timeIntervalSince1970: 1_796_428_800))
        #expect(trip.end == Date(timeIntervalSince1970: 1_796_429_700))
        #expect(trip.startPoint == GPSPoint(lat: 44.6476, lon: -63.5806, accuracyM: 5))
        #expect(trip.endPoint == nil)
        #expect(trip.distanceKm == 11.8)
        #expect(trip.fuelUsedL == 1.0)
        #expect(trip.fuelMethod == .maf)
        #expect(trip.priceZone == .zone(2))
        #expect(trip.centsPerLitre == 154.6)
        #expect(trip.costCAD == Decimal(string: "1.546"))
        #expect(trip.maxSpeedKmh == 100)
    }

    @Test func aTripKeepsHowItsDistanceWasMeasured() throws {
        func quality(_ field: String) throws -> DistanceQuality? {
            let json = RelayJSON.trip.replacingOccurrences(of: #""distance_m":11800,"#, with: #""distance_m":11800,\#(field)"#)
            return RelayMapping.trip(try RelayJSON.decode(Schemas.TripEntry.self, json)).distanceQuality
        }
        #expect(try quality(#""distance_quality":"incomplete","#) == .incomplete)
        #expect(try quality(#""distance_quality":"Telepathy","#) == nil)
        #expect(try quality("") == nil)
    }

    @Test func aTripOutsideTheProvinceWithoutAPriceHasNoCost() throws {
        var json = RelayJSON.trip
        json = json.replacingOccurrences(of: #""zone":2"#, with: #""zone":null"#)
        json = json.replacingOccurrences(of: #""price_source":"zone","price_tenths_cent_per_l":1546"#, with: #""price_source":null,"price_tenths_cent_per_l":null"#)
        json = json.replacingOccurrences(of: #""price_effective_date":"2026-12-04","cost_millicents":154600"#, with: #""price_effective_date":null,"cost_millicents":null"#)
        json = json.replacingOccurrences(of: #""inventory_cost_millicents":154600"#, with: #""inventory_cost_millicents":null"#)
        let trip = RelayMapping.trip(try RelayJSON.decode(Schemas.TripEntry.self, json))
        #expect(trip.priceZone == .outOfProvince)
        #expect(trip.centsPerLitre == nil)
        #expect(trip.costCAD == nil)

        let manual = RelayMapping.trip(try RelayJSON.decode(Schemas.TripEntry.self, RelayJSON.trip.replacingOccurrences(of: #""zone":2"#, with: #""zone":null"#)))
        #expect(manual.priceZone == .outOfProvince)
        #expect(manual.costCAD == Decimal(string: "1.546"))
        #expect(RelayMapping.zone(7) == .outOfProvince)
        #expect(RelayMapping.zone(0) == .outOfProvince)
        #expect(RelayMapping.zone(6) == .zone(6))
    }

    @Test func fuelMethodNamesMapWithAnUnknownFallback() {
        #expect(RelayMapping.fuelMethod("Maf") == .maf)
        #expect(RelayMapping.fuelMethod("LevelDelta") == .levelDelta)
        #expect(RelayMapping.fuelMethod("Estimate") == .estimate)
        #expect(RelayMapping.fuelMethod("Unknown") == .unknown)
        #expect(RelayMapping.fuelMethod("Telepathy") == .unknown)
    }

    @Test func stableIDsAreDeterministicAndDistinct() {
        let id = RelayMapping.stableID(kind: "trip", deviceID: "0102030405060708", number: 5)
        #expect(id == RelayMapping.stableID(kind: "trip", deviceID: "0102030405060708", number: 5))
        #expect(id == RelayMapping.stableID(kind: "trip", deviceID: "0102030405060708".uppercased(), number: 5))
        #expect(id != RelayMapping.stableID(kind: "trip", deviceID: "0102030405060708", number: 6))
        #expect(id != RelayMapping.stableID(kind: "refuel", deviceID: "0102030405060708", number: 5))
        #expect(id != RelayMapping.stableID(kind: "trip", deviceID: "0102030405060709", number: 5))
        // Version 8 (custom) and the RFC 4122 variant.
        #expect(id.uuidString.dropFirst(14).first == "8")
        #expect(["8", "9", "A", "B"].contains(id.uuidString.dropFirst(19).first))
    }

    @Test func theAPIRefuelMaps() throws {
        let refuel = RelayMapping.refuel(try RelayJSON.decode(Schemas.RefuelView.self, RelayJSON.refuel))
        #expect(refuel.id == RelayMapping.stableID(kind: "refuel", deviceID: RelayJSON.deviceID, number: 1))
        #expect(refuel.relayID == 1)
        #expect(refuel.date == Date(timeIntervalSince1970: 1_796_573_100))
        #expect(refuel.location == GPSPoint(lat: 44.6476, lon: -63.5806, accuracyM: 5))
        #expect(refuel.pctBefore == 20)
        #expect(refuel.pctAfter == 80)
        #expect(refuel.estimatedLitres == 30.66)
        #expect(refuel.resolvedLitres == 30.66)
        #expect(refuel.resolvedTotalCAD == Decimal(string: "47.40036"))
        #expect(refuel.priceZone == .zone(2))
        #expect(refuel.centsPerLitre == 154.6)
        #expect(refuel.estimatedCostCAD == Decimal(string: "47.40036"))
        #expect(refuel.actualLitres == nil)
        #expect(refuel.actualTotalCAD == nil)
        #expect(refuel.isEstimated)
    }

    @Test func aCorrectedRefuelCarriesTheReceipt() throws {
        let json = RelayJSON.refuel.replacingOccurrences(
            of: #""actual_litres_ml":null,"actual_total_millicents":null"#,
            with: #""actual_litres_ml":33000,"actual_total_millicents":5100000"#
        ).replacingOccurrences(of: #""cost_millicents":4740036"#, with: #""cost_millicents":null"#)
        let refuel = RelayMapping.refuel(try RelayJSON.decode(Schemas.RefuelView.self, json))
        #expect(refuel.actualLitres == 33)
        #expect(refuel.actualTotalCAD == Decimal(51))
        // The relay's null estimate stays null even though a price is known.
        #expect(refuel.estimatedCostCAD == nil)
    }

    @Test func moneyAndVolumeConvertExactly() {
        #expect(RelayMapping.cad(millicents: 4_810_000) == Decimal(string: "48.1"))
        #expect(RelayMapping.cad(millicents: 1) == Decimal(string: "0.00001"))
        #expect(RelayMapping.millicents(cad: Decimal(string: "48.10")!) == 4_810_000)
        #expect(RelayMapping.millicents(cad: Decimal(string: "47.40036")!) == 4_740_036)
        #expect(RelayMapping.millilitres(litres: 30.66) == 30_660)
        #expect(RelayMapping.millilitres(litres: 33) == 33_000)
        #expect(RelayMapping.centsPerLitre(tenths: 1546) == 154.6)
    }

    // MARK: Prices, settings, maintenance

    @Test func currentPricesUseTheMinimum() throws {
        let prices = RelayMapping.fuelPrices(try RelayJSON.decode(Schemas.FuelPricesDto.self, RelayJSON.prices))
        let date = Date(timeIntervalSince1970: 1_796_342_400)
        #expect(prices == [
            FuelPrice(zone: .zone(1), centsPerLitre: 154.0, effectiveDate: date),
            FuelPrice(zone: .zone(2), centsPerLitre: 154.6, effectiveDate: date),
        ])
    }

    private var local: AppSettings {
        AppSettings(
            run: RunSettings(minutes: 22),
            climate: ClimateReminderSettings(),
            manualFuelPrice: nil,
            reminders: ReminderSettings(walkAway: .remind, stillUnlockedAfterMinutes: 3)
        )
    }

    @Test func settingsMergeKeepsPhoneOnlyFields() throws {
        let dto = try RelayJSON.decode(Schemas.Settings.self, RelayJSON.settings)
        let merged = RelayMapping.settings(dto, merging: local)
        let expected = AppSettings(
            run: RunSettings(minutes: 22),
            climate: ClimateReminderSettings(
                enabled: true, heatBelowC: -8, acAboveC: 27, notifyMildDays: true,
                home: GPSPoint(lat: 44.6476, lon: -63.5806), homeRadiusM: 200
            ),
            manualFuelPrice: ManualFuelPrice(centsPerLitre: 162.5),
            reminders: ReminderSettings(walkAway: .remind, stillUnlockedAfterMinutes: 10)
        )
        #expect(merged == expected)

        // Back to the relay and in again gives the same document and the same settings.
        let body = RelayMapping.settingsBody(merged)
        #expect(body == dto)
        #expect(RelayMapping.settings(body, merging: local) == merged)
    }

    @Test func missingSettingsFieldsTakeTheRelayDefaults() throws {
        let merged = RelayMapping.settings(try RelayJSON.decode(Schemas.Settings.self, "{}"), merging: local)
        #expect(merged.climate == ClimateReminderSettings())
        #expect(merged.reminders == ReminderSettings(walkAway: .remind, stillUnlockedAfterMinutes: nil))
        #expect(merged.manualFuelPrice == nil)
        #expect(merged.run == RunSettings(minutes: 22))

        let off = RelayMapping.settings(
            try RelayJSON.decode(Schemas.Settings.self, #"{"unlocked_reminder_min":null,"manual_price_tenths_cent":null}"#), merging: local
        )
        #expect(off.reminders.stillUnlockedAfterMinutes == nil)
        #expect(RelayMapping.settingsBody(off).unlockedReminderMin == nil)
    }

    @Test func maintenanceMaps() throws {
        let maintenance = RelayMapping.maintenance(try RelayJSON.decode(Schemas.MaintenanceDto.self, RelayJSON.maintenance))
        #expect(maintenance == Maintenance(lastOilChangeKm: 123_456, oilIntervalKm: 8000))
    }
}

/// The app's enums and the relay's published names must list the same values. A failure here means the relay gained
/// or lost a name: add it to the Swift enum (with copy) in the same change.
struct RelayNameDriftTests {
    @Test func refusalReasonsMatchTheRelay() {
        let app = Set(RefusalReason.allCases.map(\.rawValue)).subtracting(["Unknown"])
        #expect(app == Set(RelaySchemas.RefusalReasonName.allCases.map(\.rawValue)))
    }

    @Test func faultCodesMatchTheRelay() {
        let app = Set(FaultCode.allCases.map(\.rawValue)).subtracting(["Unknown"])
        #expect(app == Set(RelaySchemas.FaultCodeName.allCases.map(\.rawValue)))
    }

    @Test func lockStatesMatchTheRelay() {
        #expect(Set(LockState.allCases.map(\.rawValue)) == Set(RelaySchemas.LockStateName.allCases.map(\.rawValue)))
    }
}
