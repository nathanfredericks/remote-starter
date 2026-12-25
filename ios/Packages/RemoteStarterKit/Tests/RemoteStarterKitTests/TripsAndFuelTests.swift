import Foundation
import Testing
@testable import RemoteStarterKit

struct SettingsBoundsTests {
    private let defaults = TemporaryDefaults()

    @Test func runTimeIsOneToThirtyAndDefaultsToFifteen() {
        #expect(RunSettings().minutes == 15)
        #expect(RunSettings(minutes: 0).minutes == 1)
        #expect(RunSettings(minutes: -4).minutes == 1)
        #expect(RunSettings(minutes: 31).minutes == 30)
        #expect(RunSettings(minutes: 22).minutes == 22)
        #expect(RunSettings.minutesRange == 1...30)
    }

    @Test func extendingNeverPassesThirtyMinutes() {
        #expect(RunSettings.extendedTotal(totalMinutes: 15, adding: 5) == 20)
        #expect(RunSettings.extendedTotal(totalMinutes: 28, adding: 5) == 30)
        #expect(RunSettings.extendedTotal(totalMinutes: 30, adding: 5) == 30)
        #expect(RunSettings.extensionRoom(totalMinutes: 28) == 2)
        #expect(RunSettings.extensionRoom(totalMinutes: 30) == 0)
        #expect(RunSettings.extensionRoom(totalMinutes: 40) == 0)
        #expect(RunSettings.extendMinutes(totalMinutes: 15) == 5)
        #expect(RunSettings.extendMinutes(totalMinutes: 28) == 2)
        #expect(RunSettings.extendMinutes(totalMinutes: 30) == 0)
    }

    @Test func climateReminderDefaultsAndBounds() {
        let defaults = ClimateReminderSettings()
        #expect(defaults.heatBelowC == -5 && defaults.acAboveC == 25)
        #expect(!defaults.enabled && !defaults.notifyMildDays && defaults.home == nil)
        #expect(defaults.homeRadiusM == 150)
        #expect(ClimateReminderSettings(homeRadiusM: 10).homeRadiusM == 50)
        #expect(ClimateReminderSettings(homeRadiusM: 5000).homeRadiusM == 1000)
        #expect(ClimateReminderSettings(heatBelowC: -80).heatBelowC == -40)
        #expect(ClimateReminderSettings(acAboveC: 90).acAboveC == 45)
    }

    @Test func remindersChoicesAndDefaults() {
        let reminders = ReminderSettings()
        #expect(!reminders.walkAwayUnlocked)
        #expect(reminders.stillUnlockedAfterMinutes == 5)
        #expect(ReminderSettings(stillUnlockedAfterMinutes: nil).stillUnlockedAfterMinutes == nil)
        #expect(ReminderSettings(stillUnlockedAfterMinutes: 10).stillUnlockedAfterMinutes == 10)
        #expect(ReminderSettings(stillUnlockedAfterMinutes: 7).stillUnlockedAfterMinutes == 5, "an unknown choice falls back to the default")
    }

    @Test func manualPriceIsClamped() {
        #expect(ManualFuelPrice(centsPerLitre: 10).centsPerLitre == 50)
        #expect(ManualFuelPrice(centsPerLitre: 900).centsPerLitre == 500)
        #expect(ManualFuelPrice(centsPerLitre: 158.9).centsPerLitre == 158.9)
    }

    @Test(arguments: [(162.5, 162.5), (1.55, 158.9), (15, 158.9), (900, 158.9), (nil, nil)] as [(Double?, Double?)])
    func anEmptyFieldClearsThePriceAndAWrongNumberKeepsIt(typed: Double?, kept: Double?) {
        let old = ManualFuelPrice(centsPerLitre: 158.9)
        #expect(ManualFuelPrice.afterTyping(typed, old: old)?.centsPerLitre == kept)
    }

    @Test func theManualPriceIsUnsetByDefault() {
        #expect(AppSettings.default.manualFuelPrice == nil)
    }

    @Test func aTripWithoutAPriceHasNoCost() {
        let trip = Trip(start: Date(), end: Date().addingTimeInterval(600), distanceKm: 5, fuelUsedL: 0.4, fuelMethod: .maf, priceZone: .outOfProvince, centsPerLitre: nil, maxSpeedKmh: 60)
        #expect(trip.costCAD == nil)
        let refuel = Refuel(date: Date(), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .outOfProvince, centsPerLitre: nil)
        #expect(refuel.displayedCostCAD == nil && refuel.displayedCentsPerLitre == nil)
        #expect(Formatting.currency(trip.costCAD) == "No price")
    }

    @Test func climateRangesMatchTheRelayAndHeatStaysBelowAC() {
        #expect(ClimateReminderSettings.heatRange == -40...20 && ClimateReminderSettings.acRange == 10...45)
        let crossed = ClimateReminderSettings(heatBelowC: 15, acAboveC: 12)
        #expect(crossed.heatBelowC < crossed.acAboveC)
        let clamped = ClimateReminderSettings(heatBelowC: -90, acAboveC: 90)
        #expect(clamped.heatBelowC == -40 && clamped.acAboveC == 45)
    }

    @Test func everyWalkAwayChoiceSurvivesSaving() throws {
        for action in WalkAwayAction.allCases {
            let saved = ReminderSettings(walkAway: action, stillUnlockedAfterMinutes: nil)
            #expect(try JSONDecoder().decode(ReminderSettings.self, from: JSONEncoder().encode(saved)) == saved)
        }
    }

    /// What the app saved in December 2026. It must load the same in every later version.
    @Test func savedSettingsKeepLoading() throws {
        let saved = """
            {"run":{"minutes":25},"climate":{"enabled":true,"heatBelowC":-8,"acAboveC":27,"notifyMildDays":true,\
            "home":{"lat":44.6476,"lon":-63.5806,"accuracyM":10},"homeRadiusM":200},\
            "manualFuelPrice":{"centsPerLitre":162.5},"reminders":{"walkAway":"lock"}}
            """
        #expect(try JSONDecoder().decode(AppSettings.self, from: Data(saved.utf8)) == AppSettings(
            run: RunSettings(minutes: 25),
            climate: ClimateReminderSettings(
                enabled: true, heatBelowC: -8, acAboveC: 27, notifyMildDays: true,
                home: GPSPoint(lat: 44.6476, lon: -63.5806), homeRadiusM: 200
            ),
            manualFuelPrice: ManualFuelPrice(centsPerLitre: 162.5),
            reminders: ReminderSettings(walkAway: .lock, stillUnlockedAfterMinutes: nil)
        ))
    }

    @Test func settingsPersistAndReset() {
        let persistence = UserDefaultsSettingsPersistence(suiteName: defaults.suiteName, secrets: InMemorySecretStore())
        #expect(persistence.loadAppSettings() == nil)
        var settings = AppSettings()
        settings.run = RunSettings(minutes: 20)
        settings.climate.enabled = true
        settings.climate.home = GPSPoint(lat: 44.6658, lon: -63.5669, accuracyM: 5)
        settings.manualFuelPrice = ManualFuelPrice(centsPerLitre: 160.5)
        settings.reminders.walkAway = .lock
        persistence.saveAppSettings(settings)
        #expect(persistence.loadAppSettings() == settings)
        persistence.reset()
        #expect(persistence.loadAppSettings() == nil)
        UserDefaults(suiteName: defaults.suiteName)?.set(Data("{".utf8), forKey: "appSettings")
        #expect(persistence.loadAppSettings() == nil, "unreadable settings are the same as none")
    }
}

struct FuelModelTests {
    @Test func zonesAndNames() {
        #expect(PriceZone.provincial.map(\.displayName) == ["Zone 1", "Zone 2", "Zone 3", "Zone 4", "Zone 5", "Zone 6"])
        #expect(PriceZone.outOfProvince.displayName == "Outside Nova Scotia")
        #expect(PriceZone(number: 3) == .zone(3))
        #expect(PriceZone(number: 0) == .outOfProvince)
        #expect(PriceZone(number: 9) == .outOfProvince)
    }

    @Test func costIsLitresTimesPrice() {
        #expect(FuelCost.cad(litres: 40, centsPerLitre: 155.0) == Decimal(string: "62.00"))
        #expect(FuelCost.cad(litres: 10, centsPerLitre: 154.6) == Decimal(string: "15.46"))
        let now = Date()
        let trip = Trip(
            start: now, end: now.addingTimeInterval(600), distanceKm: 10, fuelUsedL: 1, fuelMethod: .maf,
            priceZone: .zone(2), centsPerLitre: 154.6, maxSpeedKmh: 60
        )
        #expect(trip.costCAD == Decimal(string: "1.55"))
        #expect(trip.litresPer100Km == 10)
        #expect(trip.duration == 600)
    }

    @Test(arguments: [(0, "0"), (0.04, "0"), (0.05, 0.1.formatted()), (12.4, 12.4.formatted()), (214.3, 214.3.formatted())] as [(Double, String)])
    func onlyZeroHasNoDecimalOnATrip(km: Double, number: String) {
        #expect(Formatting.distanceKm(km) == "\(number) km")
    }

    @Test(arguments: [(0, "0"), (0.3, 0.3.formatted()), (1.4, "1"), (1677.4, 1677.formatted())] as [(Double, String)])
    func aTotalHasADecimalOnlyUnderAKilometre(km: Double, number: String) {
        #expect(Formatting.distanceKm(km, isTotal: true) == "\(number) km")
    }

    /// A trip reads the same in every list and on its own screen, and never as a plain number when some of it is missing.
    @Test func aDistanceSaysWhatItsMeasurementCannotPromise() {
        let start = Date(timeIntervalSinceReferenceDate: 785_000_000)
        let km = Formatting.distanceKm(12.4)
        let expected: [(DistanceQuality, String)] = [
            (.odometer, km), (.legacy, km), (.estimated, "\(km) estimated"), (.incomplete, "\(km) recorded"), (.unavailable, "Unavailable"),
        ]
        var trip = Trip(
            start: start, end: start.addingTimeInterval(600), distanceKm: 12.4, fuelUsedL: 1, fuelMethod: .maf,
            priceZone: .zone(2), centsPerLitre: 154.6, maxSpeedKmh: 60
        )
        #expect(trip.distanceText == km)
        for (quality, text) in expected {
            trip.distanceQuality = quality
            #expect(trip.distanceText == text)
            #expect(DistanceSample(id: 1, start: start, metres: 12_400, quality: quality).distanceText == text)
        }
    }

    @Test func aRefuelShowsTheReceiptOnceEntered() {
        var refuel = Refuel(
            date: Date(), pctBefore: 20, pctAfter: 95, estimatedLitres: 35, priceZone: .zone(2), centsPerLitre: 154.6
        )
        #expect(refuel.isEstimated)
        #expect(refuel.estimatedCostCAD == Decimal(string: "54.11"))
        #expect(refuel.displayedCostCAD == refuel.estimatedCostCAD)
        #expect(refuel.displayedLitres == 35)
        refuel.actualLitres = 36.2
        refuel.actualTotalCAD = Decimal(string: "56.80")
        #expect(!refuel.isEstimated)
        #expect(refuel.displayedCostCAD == Decimal(string: "56.80"))
        #expect(refuel.displayedLitres == 36.2)
    }

    @Test func theCostAxisShowsCentsOnlyWhenItNeedsThem() {
        #expect([0, 0.5, 1, 40].map(Formatting.currencyCompact) == ["$0", "$0.50", "$1", "$40"])
    }

    @Test func refuelDraftValidation() {
        #expect(RefuelEditDraft(litresText: "36.2", totalText: "56.80").isValid)
        #expect(RefuelEditDraft(litresText: "36,2", totalText: "56,80").isValid, "a decimal comma works")
        #expect(RefuelEditDraft(litresText: "36.2", totalText: "56.80").total == Decimal(string: "56.80"))
        var saved = Refuel(date: Date(), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .outOfProvince, centsPerLitre: nil)
        saved.actualTotalCAD = Decimal(string: "52.4")
        #expect(RefuelEditDraft(refuel: saved).totalText == "52.40", "money has two decimals")
        #expect(RefuelEditDraft(litresText: "", totalText: "56.80").isValid, "one field alone is enough")
        #expect(RefuelEditDraft(litresText: "36.2", totalText: "").isValid)
        #expect(!RefuelEditDraft(litresText: "", totalText: "").isValid, "clearing both is the use-estimate button")
        #expect(!RefuelEditDraft(litresText: "0", totalText: "56.80").isValid)
        #expect(!RefuelEditDraft(litresText: "300.01", totalText: "56.80").isValid)
        #expect(!RefuelEditDraft(litresText: "36.2", totalText: "1000.01").isValid)
        #expect(RefuelEditDraft(litresText: "300", totalText: "1000").isValid, "the largest fill-up")
        #expect(!RefuelEditDraft(litresText: "abc", totalText: "5").isValid)
    }

    /// Zero is rejected, so the message can't name it as the lowest amount allowed.
    @Test func theReceiptErrorsSayMoreThanZero() {
        #expect(!RefuelEditDraft(litresText: "0", totalText: "").isValid && !RefuelEditDraft(litresText: "", totalText: "0").isValid)
        #expect(FuelCopy.litresInvalid == "Enter litres above 0, up to \(Formatting.litres(300)).")
        #expect(FuelCopy.amountInvalid == "Enter a total above $0, up to \(Formatting.currency(Decimal(1000))).")
    }

    @Test func fuelMethodExplainsEstimates() {
        #expect(FuelMethod.maf.explanation == nil)
        #expect(FuelMethod.estimate.explanation != nil)
        #expect(FuelMethod.levelDelta.explanation != nil)
        #expect(FuelMethod.estimate.title == "Typical use")
    }
}

struct FuelRollupTests {
    private var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "America/Halifax")!
        calendar.firstWeekday = 1
        return calendar
    }

    private func date(_ y: Int, _ m: Int, _ d: Int, _ h: Int = 12) -> Date {
        calendar.date(from: DateComponents(year: y, month: m, day: d, hour: h))!
    }

    private func trip(_ start: Date, cost: String, litres: Double = 5) -> Trip {
        Trip(
            start: start, end: start.addingTimeInterval(900), distanceKm: 10, fuelUsedL: litres, fuelMethod: .maf,
            priceZone: .zone(2), centsPerLitre: 150, costCAD: Decimal(string: cost)!, maxSpeedKmh: 60
        )
    }

    @Test func dayBucketsAreCalendarDaysAndKeepEmptyOnes() {
        let now = date(2026, 12, 6)
        let trips = [trip(date(2026, 12, 6, 8), cost: "2.00"), trip(date(2026, 12, 6, 17), cost: "3.50"), trip(date(2026, 12, 4, 9), cost: "1.00")]
        let buckets = FuelRollup.buckets(trips: trips, refuels: [], series: .drivingCost, period: .day, now: now, calendar: calendar)
        #expect(buckets.count == 14)
        #expect(buckets.last?.totalCAD == Decimal(string: "5.50"))
        #expect(buckets.last?.count == 2)
        #expect(buckets[buckets.count - 2].totalCAD == 0)
        #expect(buckets[buckets.count - 3].totalCAD == Decimal(string: "1.00"))
        #expect(FuelRollup.total(buckets) == Decimal(string: "6.50"))
        #expect(buckets.first!.start == calendar.startOfDay(for: date(2026, 11, 23)))
    }

    @Test func aTripAtMidnightBelongsToTheNewDay() {
        let midnight = calendar.startOfDay(for: date(2026, 12, 6))
        let before = midnight.addingTimeInterval(-1)
        let buckets = FuelRollup.buckets(
            trips: [trip(midnight, cost: "4.00"), trip(before, cost: "1.00")], refuels: [], series: .drivingCost, period: .day,
            now: date(2026, 12, 6), calendar: calendar
        )
        #expect(buckets.last?.totalCAD == Decimal(string: "4.00"))
        #expect(buckets[buckets.count - 2].totalCAD == Decimal(string: "1.00"))
    }

    @Test func weeksStartOnTheCalendarsFirstWeekday() {
        // 2026-12-06 is a Sunday. With Sunday first the week holds Dec 6 to 12, with Monday first it holds Nov 30 to Dec 6.
        let now = date(2026, 12, 6)
        let trips = [trip(date(2026, 12, 6, 9), cost: "2.00"), trip(date(2026, 12, 3, 9), cost: "5.00")]
        let sundayFirst = FuelRollup.buckets(trips: trips, refuels: [], series: .drivingCost, period: .week, now: now, calendar: calendar)
        #expect(sundayFirst.last?.totalCAD == Decimal(string: "2.00"))
        #expect(sundayFirst.count == 8)
        var monday = calendar
        monday.firstWeekday = 2
        monday.minimumDaysInFirstWeek = 4
        let mondayFirst = FuelRollup.buckets(trips: trips, refuels: [], series: .drivingCost, period: .week, now: now, calendar: monday)
        #expect(mondayFirst.last?.totalCAD == Decimal(string: "7.00"))
        #expect(monday.component(.weekday, from: mondayFirst.last!.start) == 2)
        #expect(calendar.component(.weekday, from: sundayFirst.last!.start) == 1)
    }

    @Test func monthBucketsHandleYearsAndShortMonths() {
        let now = date(2026, 2, 28)
        let trips = [trip(date(2026, 2, 1, 0), cost: "1.00"), trip(date(2026, 1, 31, 23), cost: "2.00"), trip(date(2025, 12, 15), cost: "4.00")]
        let buckets = FuelRollup.buckets(trips: trips, refuels: [], series: .drivingCost, period: .month, now: now, calendar: calendar)
        #expect(buckets.count == 6)
        #expect(buckets.last?.totalCAD == Decimal(string: "1.00"))
        #expect(buckets[buckets.count - 2].totalCAD == Decimal(string: "2.00"))
        #expect(buckets[buckets.count - 3].totalCAD == Decimal(string: "4.00"))
        #expect(calendar.component(.day, from: buckets.last!.start) == 1)
    }

    @Test func fillUpsUseTheDisplayedCost() {
        let now = date(2026, 12, 6)
        var estimated = Refuel(date: date(2026, 12, 5), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .zone(1), centsPerLitre: 154)
        let withReceipt = {
            var refuel = Refuel(date: date(2026, 12, 5, 18), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .zone(1), centsPerLitre: 154)
            refuel.actualLitres = 31
            refuel.actualTotalCAD = Decimal(string: "50.00")
            return refuel
        }()
        estimated.estimatedCostCAD = Decimal(string: "46.20")!
        let buckets = FuelRollup.buckets(trips: [], refuels: [estimated, withReceipt], series: .fillUps, period: .day, now: now, calendar: calendar)
        #expect(buckets[buckets.count - 2].totalCAD == Decimal(string: "96.20"))
        #expect(buckets[buckets.count - 2].litres == 61)
        #expect(FuelRollup.bucket(containing: date(2026, 12, 5, 3), in: buckets)?.count == 2)
        #expect(FuelRollup.bucket(containing: date(2020, 1, 1), in: buckets) == nil)
    }

    @Test func aPeriodWithOnlyUnknownCostsHasNoTotal() {
        let now = date(2026, 12, 6)
        var unpriced = trip(date(2026, 12, 6, 8), cost: "0")
        unpriced.costCAD = nil
        let onlyUnknown = FuelRollup.buckets(trips: [unpriced], refuels: [], series: .drivingCost, period: .week, now: now, calendar: calendar)
        #expect(FuelRollup.knownTotal(onlyUnknown) == nil)
        #expect(onlyUnknown.last?.knownTotalCAD == nil)
        #expect(Formatting.currency(FuelRollup.knownTotal(onlyUnknown)) == Formatting.noPrice)

        let mixed = FuelRollup.buckets(
            trips: [unpriced, trip(date(2026, 12, 6, 9), cost: "2.50")], refuels: [], series: .drivingCost, period: .week, now: now, calendar: calendar
        )
        #expect(FuelRollup.knownTotal(mixed) == Decimal(string: "2.50"))
        #expect(mixed.last?.knownTotalCAD == Decimal(string: "2.50"))

        let empty = FuelRollup.buckets(trips: [], refuels: [], series: .drivingCost, period: .week, now: now, calendar: calendar)
        #expect(FuelRollup.knownTotal(empty) == 0)
        #expect(empty.last?.knownTotalCAD == 0)
    }

    @Test func theTotalSaysWhatItCovers() {
        #expect(FuelPeriod.allCases.map(\.spanTitle) == ["Last 14 days", "Last 8 weeks", "Last 6 months"])
        #expect(FuelCopy.week(of: "Nov 8") == "Week of Nov 8")
    }

    @Test func chartLabelsAreEvenlySpacedAndEndWithTheNewestBar() {
        // With Sunday first, the 8 weeks start on Oct 18 and the newest on Dec 6.
        let now = date(2026, 12, 11)
        let buckets = FuelRollup.buckets(trips: [], refuels: [], series: .drivingCost, period: .week, now: now, calendar: calendar)
        #expect(FuelRollup.labelled(buckets) == [buckets[1], buckets[4], buckets[7]])
        #expect(buckets[7].middle == date(2026, 12, 9, 12))
        #expect(FuelRollup.labelled([]) == [])
    }

    @Test func anUnpricedFillUpSaysNoPriceOnce() {
        let unpriced = Refuel(date: date(2026, 12, 5), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .zone(1), centsPerLitre: nil)
        #expect(unpriced.displayedCostCAD == nil)
        #expect(unpriced.rowPerLitreText == nil)
        var priced = Refuel(date: date(2026, 12, 5), pctBefore: 20, pctAfter: 90, estimatedLitres: 30, priceZone: .zone(1), centsPerLitre: 154.6)
        priced.estimatedCostCAD = Decimal(string: "46.38")
        #expect(priced.rowPerLitreText == Formatting.centsPerLitre(154.6))
    }

    @Test func tripsGroupByDayNewestFirst() {
        let trips = [trip(date(2026, 12, 4, 9), cost: "1"), trip(date(2026, 12, 6, 8), cost: "2"), trip(date(2026, 12, 6, 17), cost: "3")]
        let days = TripGrouping.days(trips, calendar: calendar)
        #expect(days.count == 2)
        #expect(days[0].trips.map(\.costCAD) == [Decimal(3), Decimal(2)])
        #expect(TripGrouping.dayTitle(days[0].day, now: date(2026, 12, 6), calendar: calendar) == "Today")
        #expect(TripGrouping.dayTitle(days[1].day, now: date(2026, 12, 5), calendar: calendar) == "Yesterday")
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct TripsAndFuelStoreTests {
    @Test func theStoreLoadsAndRollsUp() async {
        let store = FuelStore.test()
        await store.load()
        #expect(store.hasLoaded)
        #expect(!store.trips.isEmpty && !store.refuels.isEmpty && store.prices.count == 6)
        let days = store.tripDays()
        #expect(days.count > 5)
        let weeks = store.buckets(series: .drivingCost, period: .week)
        #expect(weeks.count == 8)
        #expect(FuelRollup.total(weeks) > 0)
    }

    @Test func emptyPriceLineFollowsWhetherTheRelayAnswered() async {
        let h = Harness()
        #expect(h.store.emptyFuelPrices == "Prices will load when your relay is reachable.")
        await h.store.fuel.load()
        #expect(h.store.emptyFuelPrices == "Your relay has no prices yet.")

        let service = MockVehicleService(initial: PreviewFixtures.baseSnapshot(), timeScale: 2000, fuelLoad: .failed)
        let store = VehicleStore.test(service: service)
        await store.fuel.load()
        #expect(store.fuel.pricesLoadFailed)
        #expect(store.emptyFuelPrices == "Prices will load when your relay is reachable.")

        await h.boot()
        await h.service.setConnection(.unauthorized)
        #expect(await eventually { h.store.connection == .unauthorized })
        #expect(h.store.emptyFuelPrices == ConnectionState.unauthorized.loadFailureAdvice)
    }

    @Test func whatFailedToLoadComesBackWithTheRelay() async {
        let h = Harness()
        await h.boot()
        defer { h.store.stop() }
        await h.service.setConnection(.unreachable)
        #expect(await eventually { h.store.connection == .unreachable })
        await h.store.fuel.load()
        #expect(h.store.fuel.hasLoaded && h.store.fuel.tripsLoadFailed && h.store.fuel.refuelsLoadFailed && h.store.fuel.pricesLoadFailed)
        await h.service.setConnection(.connected)
        #expect(await eventually { !h.store.fuel.trips.isEmpty && !h.store.fuel.refuels.isEmpty && !h.store.fuel.prices.isEmpty })
        #expect(!h.store.fuel.tripsLoadFailed && !h.store.fuel.refuelsLoadFailed && !h.store.fuel.pricesLoadFailed)
    }

    @Test func savingAReceiptUpdatesTheFillUp() async throws {
        let store = FuelStore.test()
        await store.load()
        let first = try #require(store.refuels.first)
        #expect(await store.updateRefuel(id: first.id, draft: RefuelEditDraft(litresText: "0", totalText: "10")) == .failed(.rejected))
        #expect(await store.updateRefuel(id: first.id, draft: RefuelEditDraft(litresText: "30.5", totalText: "47.25")) == .done)
        let stored = try #require(store.refuels.first { $0.id == first.id })
        #expect(stored.displayedCostCAD == Decimal(string: "47.25") && !stored.isEstimated)
        #expect(await store.clearRefuelReceipt(id: first.id) == .done)
        #expect(store.refuels.first { $0.id == first.id }?.isEstimated == true)
    }

    @Test func settingsAreKeptAndSentToTheRelay() async throws {
        let persistence = InMemorySettingsPersistence()
        let service = MockVehicleService(initial: PreviewFixtures.baseSnapshot(), timeScale: 2000)
        let store = VehicleStore.test(service: service, settings: persistence)
        var settings = AppSettings()
        settings.run = RunSettings(minutes: 9)
        store.saveSettings(settings)
        #expect(store.appSettings.run.minutes == 9)
        #expect(persistence.loadAppSettings()?.run.minutes == 9)
        await store.drainSideEffects()
        #expect(try await service.settings().run.minutes == 9)
        let reloaded = VehicleStore.test(service: service, settings: persistence)
        #expect(reloaded.appSettings.run.minutes == 9)
    }

    @Test func weatherPopoverHasTwoRows() {
        let now = Date(timeIntervalSinceReferenceDate: 1_000_000)
        let cabin = CabinReading(temperatureC: -9.5, observedAt: now.addingTimeInterval(-240))
        let detail = WeatherDetail.make(weather: MockWeatherProvider.snowy, cabin: cabin, now: now)
        #expect(detail.rows.map(\.title) == ["Outside temperature", "Cabin temperature"])
        #expect(detail.rows[0].value == Formatting.temperature(Measurement(value: -18, unit: .celsius)))
        #expect(detail.footnote != nil)
        let unknown = WeatherDetail.make(weather: nil, cabin: nil, now: now)
        #expect(unknown.rows.allSatisfy { $0.isUnknown && $0.value == "Unknown" })
        #expect(unknown.footnote == nil)
    }
}

struct ModelCodableTests {
    @Test func tripAndSettingsEncodeAndDecode() throws {
        let trip = Trip(
            start: Date(timeIntervalSinceReferenceDate: 100), end: Date(timeIntervalSinceReferenceDate: 700),
            startPoint: GPSPoint(lat: 44.6476, lon: -63.5806, accuracyM: 5), startPlace: "Halifax", distanceKm: 12, fuelUsedL: 0.9,
            fuelMethod: .levelDelta, priceZone: .outOfProvince, centsPerLitre: 158.9, maxSpeedKmh: 80
        )
        #expect(try JSONDecoder().decode(Trip.self, from: JSONEncoder().encode(trip)) == trip)
        let settings = AppSettings(climate: ClimateReminderSettings(enabled: true, home: GPSPoint(lat: 1, lon: 2)))
        #expect(try JSONDecoder().decode(AppSettings.self, from: JSONEncoder().encode(settings)) == settings)
    }
}
