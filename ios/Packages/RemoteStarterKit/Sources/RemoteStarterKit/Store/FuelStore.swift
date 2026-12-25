import Foundation
import Observation

/// Loads and edits trips, fill-ups, gas prices, the tank and remote starts, and keeps them for the next launch.
@Observable
@MainActor
public final class FuelStore {
    public private(set) var trips: [Trip] = []
    public private(set) var refuels: [Refuel] = []
    public private(set) var prices: [FuelPrice] = []
    public private(set) var inventory: FuelInventory?
    public private(set) var history: [FuelHistoryEntry] = []
    public private(set) var idleSessions: [IdleSession] = []
    public var activeIdleSession: IdleSession? { inventory?.active }

    /// True once the trips, refuels and prices were asked for at least once.
    public private(set) var hasLoaded = false
    /// The last load couldn't fetch trips. Trips shows a retry screen instead of an empty list.
    public private(set) var tripsLoadFailed = false
    /// The last load couldn't fetch fill-ups. Fuel shows a retry screen instead of an empty list.
    public private(set) var refuelsLoadFailed = false
    /// The last load couldn't fetch zone prices.
    public private(set) var pricesLoadFailed = false
    public private(set) var inventoryLoadFailed = false
    public private(set) var historyLoadFailed = false
    public private(set) var idleSessionsLoadFailed = false

    @ObservationIgnored private let service: any VehicleService
    @ObservationIgnored private let geocoder: any Geocoder
    @ObservationIgnored private let stationLookup: any GasStationLookup
    @ObservationIgnored private let caches: URL
    @ObservationIgnored private let now: @Sendable () -> Date
    @ObservationIgnored private let clock: any Clock<Duration>

    @ObservationIgnored private var revision = 0
    @ObservationIgnored private var reloadTask: Task<Void, Never>?
    @ObservationIgnored private var loadedURL: URL?
    /// Different for each relay setup, so it also tells a reply about the car the app had before, which is dropped.
    var url: URL? { service.cacheScope.map { CacheFile.url(FuelCache.name, scope: $0, in: caches) } }

    /// When the remote run ends, by the car's last snapshot. nil without one.
    @ObservationIgnored private var runEndsAt: Date?
    @ObservationIgnored private var inventoryPoll: Task<Void, Never>?
    @ObservationIgnored private var inventoryRevision = 0
    @ObservationIgnored private var historyRetry: Task<Void, Never>?
    @ObservationIgnored private var currentIdleID: UInt64?
    @ObservationIgnored private var previousIdleID: UInt64?

    /// Fill-ups already looked up, whether or not a station was found, so each runs once. Not those whose lookup got no answer.
    @ObservationIgnored private var stationsTried: Set<UUID> = []
    /// Trips whose start and end were already looked up, whether or not they have a name, so each runs once. Not those
    /// whose lookup got no answer.
    @ObservationIgnored private var tripPlacesTried: Set<UUID> = []
    @ObservationIgnored private var tripPlacesTask: Task<Void, Never>?

    init(
        service: any VehicleService, geocoder: any Geocoder, stations: any GasStationLookup, caches: URL,
        now: @escaping @Sendable () -> Date, clock: any Clock<Duration>
    ) {
        self.service = service
        self.geocoder = geocoder
        self.stationLookup = stations
        self.caches = caches
        self.now = now
        self.clock = clock
    }

    func stop() {
        historyRetry?.cancel()
        stopInventoryPolling(runEnded: false)
        reloadTask?.cancel()
        tripPlacesTask?.cancel()
    }

    /// The relay setup changed, or the app was reset. `stop()` comes first, so what was still loading is dropped.
    func forgetCar() {
        runEndsAt = nil
        restore(from: url)
        hasLoaded = false
        stationsTried = []
        tripPlacesTried = []
    }

    /// Waits for a reload and the names of places. Tests use this.
    func drain() async {
        await reloadTask?.value
        await tripPlacesTask?.value
    }

    // MARK: The tank during a remote run

    /// The car has a new snapshot. `endsAt` is when its remote run ends, or nil when it has none. The tank is read every
    /// few seconds until then. The run's last reading stays until the car reports that the run is over.
    func runChanged(endsAt: Date?) {
        let hadRun = runEndsAt != nil
        runEndsAt = endsAt
        guard endsAt != nil else {
            if hadRun { stopInventoryPolling() }
            return
        }
        guard hasTimeLeft, inventoryPoll == nil else { return }
        historyRetry?.cancel()
        inventoryRevision += 1
        let clock = clock
        inventoryPoll = Task { [weak self] in
            while !Task.isCancelled, self != nil {
                await self?.refreshInventory()
                do { try await clock.sleep(for: .seconds(5)) } catch { return }
                guard !Task.isCancelled, let self else { return }
                guard self.hasTimeLeft else {
                    self.inventoryPoll = nil
                    return
                }
            }
        }
    }

    private var hasTimeLeft: Bool { runEndsAt.map { $0 > now() } ?? false }

    private func stopInventoryPolling(runEnded: Bool = true) {
        inventoryPoll?.cancel()
        inventoryPoll = nil
        inventoryRevision += 1
        if runEnded {
            let endedID = currentIdleID
            previousIdleID = currentIdleID ?? previousIdleID
            currentIdleID = nil
            refreshCompletedRun(id: endedID)
        }
        inventory?.active = nil
    }

    // Completed records can arrive after the handoff status. Only read relay data.
    private func refreshCompletedRun(id: UInt64?) {
        historyRetry?.cancel()
        let url = url
        let clock = clock
        historyRetry = Task { [weak self] in
            for delay in [1, 9, 20, 60] {
                do { try await clock.sleep(for: .seconds(delay)) } catch { return }
                guard let self, !Task.isCancelled, self.url == url else { return }
                await self.load()
                if let id, self.idleSessions.contains(where: { $0.id == id }),
                   self.history.contains(where: { $0.kind == .idle && $0.relayID == id }) { return }
            }
        }
    }

    func refreshInventory() async {
        inventoryRevision += 1
        let revision = inventoryRevision
        let url = restoreIfNeeded()
        let result = try? await service.fuelInventory()
        guard revision == inventoryRevision, !Task.isCancelled, url == self.url else { return }
        inventoryLoadFailed = result == nil
        guard var latest = result else { return }
        if runEndsAt == nil {
            latest.active = nil
        } else if let active = latest.active, active.id != previousIdleID,
                  !idleSessions.contains(where: { $0.id == active.id }) {
            currentIdleID = active.id
        } else {
            // The relay can know that the run is over before the car's state gets here.
            latest.active = inventory?.active
        }
        inventory = latest
    }

    // MARK: Loading

    /// The relay has something new. Before the first load no screen has asked for any of it.
    func reloadIfNeeded() {
        if hasLoaded { reload() }
    }

    /// The relay answers, so what the last load couldn't fetch can come now.
    func reloadIfFailed() {
        if hasLoaded, anyLoadFailed { reload(onlyIfFailed: true) }
    }

    private var anyLoadFailed: Bool {
        inventoryLoadFailed || historyLoadFailed || idleSessionsLoadFailed
            || tripsLoadFailed || refuelsLoadFailed || pricesLoadFailed
    }

    /// A fill-up was added, corrected or deleted. The list already shows that, so its screen doesn't wait for this. What an
    /// earlier load still brings may be from before the change, so it is dropped. `saved` is nil after a delete.
    private func reload(afterChanging saved: Refuel?) {
        reloadTask?.cancel()
        revision += 1
        reload(preserving: saved)
    }

    /// In the background, once the reload before it is done. With `onlyIfFailed`, that one may have made this one needless.
    private func reload(preserving saved: Refuel? = nil, onlyIfFailed: Bool = false) {
        let previous = reloadTask
        reloadTask = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled else { return }
            if onlyIfFailed, !self.anyLoadFailed { return }
            await self.load(preserving: saved)
        }
    }

    public func load() async { await load(preserving: nil) }

    private func load(preserving saved: Refuel?) async {
        let url = restoreIfNeeded()
        self.revision += 1
        let revision = self.revision
        async let inventoryResult: Void = refreshInventory()
        async let historyResult = try? service.fuelHistory()
        async let sessionResult = try? service.idleSessions()
        let end = now()
        // Back to the oldest month on the Fuel chart, so no bar there is short of drives.
        let start = FuelRollup.intervals(.month, now: end).first?.start ?? end
        let interval = DateInterval(start: start, end: end.addingTimeInterval(60))
        async let tripResult = try? service.trips(in: interval)
        async let refuelResult = try? service.refuels()
        async let priceResult = try? service.fuelPrices()
        let (newTrips, newRefuels, newPrices) = await (tripResult, refuelResult, priceResult)
        let (entries, runs, _) = await (historyResult, sessionResult, inventoryResult)
        guard !Task.isCancelled, revision == self.revision, url == self.url else { return }
        historyLoadFailed = entries == nil
        idleSessionsLoadFailed = runs == nil
        if let entries { history = entries.sorted { $0.date > $1.date } }
        if let runs { idleSessions = runs.sorted { $0.start > $1.start } }
        if let newTrips { trips = newTrips.map(withKnownPlaces).sorted { $0.start > $1.start } }
        if let newRefuels { refuels = newRefuels.map(withKnownStation).sorted { $0.date > $1.date } }
        // A list read may lag the write response. Keep the acknowledged correction.
        if let saved {
            let named = withKnownStation(saved)
            refuels.removeAll { $0.id == saved.id }
            refuels.append(named)
            refuels.sort { $0.date > $1.date }
        }
        if let newPrices { prices = newPrices }
        tripsLoadFailed = newTrips == nil
        refuelsLoadFailed = newRefuels == nil
        pricesLoadFailed = newPrices == nil
        save()
        hasLoaded = true
        resolveTripPlacesInBackground()
        await resolveStations()
    }

    /// Returns the current `url`, which each load compares with the one after its reply.
    private func restoreIfNeeded() -> URL? {
        let url = url
        if loadedURL != url { restore(from: url) }
        return url
    }

    /// Shows what the relay sent for this car last time, or nothing.
    private func restore(from url: URL?) {
        loadedURL = url
        currentIdleID = nil
        previousIdleID = nil
        let cached: FuelCache? = url.flatMap(CacheFile.read)
        inventory = cached?.inventory
        history = cached?.history ?? []
        idleSessions = cached?.sessions ?? []
        trips = cached?.trips ?? []
        refuels = cached?.refuels ?? []
        prices = []
        inventoryLoadFailed = false
        historyLoadFailed = false
        idleSessionsLoadFailed = false
        tripsLoadFailed = false
        refuelsLoadFailed = false
        pricesLoadFailed = false
    }

    /// For the next launch. A setup that was only just replaced saves nothing.
    private func save() {
        guard let url = loadedURL, url == self.url else { return }
        FuelCache(inventory: inventory, history: history, sessions: idleSessions, trips: trips, refuels: refuels).save(url)
    }

    // MARK: Changing fill-ups

    /// Sending the same `requestID` and values again never adds a second fill-up.
    public func addRefuel(date: Date, draft: RefuelEditDraft, requestID: UUID = UUID()) async -> RefuelChange {
        guard draft.isValid else { return .failed(.rejected) }
        let url = restoreIfNeeded()
        do {
            let added = try await service.addRefuel(date: date, actualLitres: draft.litres,
                actualTotal: draft.total, requestID: requestID)
            // The relay has it, but the setup changed meanwhile, and this is no longer the app's car.
            guard url == self.url else { return .done }
            refuels.removeAll { $0.id == added.id }
            refuels.append(added)
            refuels.sort { $0.date > $1.date }
            reload(afterChanging: added)
            return .done
        } catch {
            return await refuelChange(after: error)
        }
    }

    /// Saves what the user read off the receipt.
    @discardableResult
    public func updateRefuel(id: UUID, draft: RefuelEditDraft) async -> RefuelChange {
        guard draft.isValid else { return .failed(.rejected) }
        return await setReceipt(of: id, litres: draft.litres, total: draft.total)
    }

    /// Goes back to the estimate for a fill-up.
    @discardableResult
    public func clearRefuelReceipt(id: UUID) async -> RefuelChange {
        let url = url
        let change = await setReceipt(of: id, litres: nil, total: nil)
        // The relay lists it as an estimate again, so the change got through.
        if change == .unconfirmed, loadedURL == url, refuels.contains(where: { $0.id == id && $0.isEstimated }) { return .done }
        return change
    }

    /// Without both values the fill-up goes back to its estimate.
    private func setReceipt(of id: UUID, litres: Double?, total: Decimal?) async -> RefuelChange {
        let url = url
        guard loadedURL == url, let refuel = refuels.first(where: { $0.id == id }) else { return .failed(.rejected) }
        do {
            let updated = try await service.updateRefuel(refuel, actualLitres: litres, actualTotal: total)
            guard url == self.url, loadedURL == url else { return .done }
            if let index = refuels.firstIndex(where: { $0.id == id }) { refuels[index] = withKnownStation(updated) }
            reload(afterChanging: updated)
            return .done
        } catch {
            return await refuelChange(after: error)
        }
    }

    public func deleteRefuel(id: UUID) async -> RefuelChange {
        let url = url
        guard loadedURL == url, let refuel = refuels.first(where: { $0.id == id }) else { return .failed(.rejected) }
        do {
            try await service.deleteRefuel(refuel)
            guard url == self.url, loadedURL == url else { return .done }
            refuels.removeAll { $0.id == id }
            reload(afterChanging: nil)
            return .done
        } catch {
            let change = await refuelChange(after: error)
            // The relay no longer lists it, so the delete got through.
            if change == .unconfirmed, loadedURL == url, !refuels.contains(where: { $0.id == id }) { return .done }
            return change
        }
    }

    /// The relay may have made a change whose reply was lost, so the list is loaded again before the screen says so.
    private func refuelChange(after error: any Error) async -> RefuelChange {
        let error = error as? RelayError ?? .unreachable
        guard error == .timeoutUnknown else { return .failed(error) }
        await load()
        return .unconfirmed
    }

    // MARK: Station and place names

    /// Names the start and end of each trip with the same geocoder as Home's address and a fill-up without a station.
    /// The geocoder spaces its lookups out, so this runs on its own, newest trip first, and the list fills in as it goes.
    private func resolveTripPlacesInBackground() {
        guard trips.contains(where: needsPlaces) else { return }
        let previous = tripPlacesTask
        tripPlacesTask = Task { [weak self] in
            await previous?.value
            await self?.resolveTripPlaces()
        }
    }

    private func needsPlaces(_ trip: Trip) -> Bool {
        !tripPlacesTried.contains(trip.id)
            && ((trip.startPlace == nil && trip.startPoint != nil) || (trip.endPlace == nil && trip.endPoint != nil))
    }

    private func resolveTripPlaces() async {
        var found = 0
        defer { if found > 0 { save() } }
        for trip in trips where needsPlaces(trip) {
            // The car may have been forgotten during the lookup before this one.
            guard trips.contains(where: { $0.id == trip.id }) else { continue }
            var start = trip.startPlace
            var end = trip.endPlace
            var isAnswered = true
            do {
                if start == nil, let point = trip.startPoint { start = try await lookUpAddress(at: point) }
                if end == nil, let point = trip.endPoint { end = try await lookUpAddress(at: point) }
            } catch {
                isAnswered = false
            }
            guard !Task.isCancelled else { return }
            if start != nil || end != nil, let index = trips.firstIndex(where: { $0.id == trip.id }) {
                trips[index].startPlace = trips[index].startPlace ?? start
                trips[index].endPlace = trips[index].endPlace ?? end
                found += 1
                // The first round can take minutes, and iOS may close the app before it ends.
                if found.isMultiple(of: 10) { save() }
            }
            // The next lookups would fail too. The next load tries again, beginning with this trip.
            guard isAnswered else { return }
            tripPlacesTried.insert(trip.id)
        }
    }

    /// The address at `point`, or nil when it has none. Throws when the lookup got no answer.
    private func lookUpAddress(at point: GPSPoint) async throws -> String? {
        do {
            return try await geocoder.address(for: point.coordinate)
        } catch GeocodingError.noAddress {
            return nil
        }
    }

    /// The relay sends no names, so a trip keeps those of the list it was in before, also the one from the last launch.
    private func withKnownPlaces(_ trip: Trip) -> Trip {
        guard let known = trips.first(where: { $0.id == trip.id }) else { return trip }
        var copy = trip
        copy.startPlace = copy.startPlace ?? known.startPlace
        copy.endPlace = copy.endPlace ?? known.endPlace
        return copy
    }

    /// Looks up the gas station of each fill-up that has none, once per fill-up and launch. Until one is found, the
    /// fill-up shows the address: a failed search looks the same as no station nearby. When the address gets no answer
    /// either, the next load tries again, beginning with that fill-up.
    private func resolveStations() async {
        for refuel in refuels where refuel.stationID == nil && !stationsTried.contains(refuel.id) {
            // It may have been deleted, or the car forgotten, during the lookup before this one.
            guard let location = refuel.location, refuels.contains(where: { $0.id == refuel.id }) else { continue }
            // Before the lookup, so another load that ends meanwhile doesn't look it up as well.
            stationsTried.insert(refuel.id)
            var station = await stationLookup.nearestStation(to: location.coordinate)
            do {
                // A search that was cancelled finds nothing either.
                try Task.checkCancellation()
                if station == nil, refuel.stationName == nil {
                    station = try await lookUpAddress(at: location).map { GasStation(name: $0) }
                }
            } catch {
                stationsTried.remove(refuel.id)
                return
            }
            guard let station, let index = refuels.firstIndex(where: { $0.id == refuel.id }) else { continue }
            refuels[index].stationName = station.name
            refuels[index].stationID = station.identifier
            save()
        }
    }

    /// As `withKnownPlaces`, for a fill-up's gas station.
    private func withKnownStation(_ refuel: Refuel) -> Refuel {
        guard refuel.stationID == nil, let known = refuels.first(where: { $0.id == refuel.id }) else { return refuel }
        var copy = refuel
        copy.stationName = known.stationName
        copy.stationID = known.stationID
        return copy
    }

    // MARK: Totals

    /// The Trips list's day groups.
    public func tripDays(calendar: Calendar = .current) -> [TripDay] {
        TripGrouping.days(trips, calendar: calendar)
    }

    /// The Fuel chart's buckets.
    public func buckets(series: FuelSeries, period: FuelPeriod, calendar: Calendar = .current) -> [FuelBucket] {
        FuelRollup.buckets(trips: trips, refuels: refuels, idleSessions: idleSessions, series: series, period: period, now: now(), calendar: calendar)
    }

    /// The last load couldn't fetch what `series` adds up. What was saved before still shows.
    public func loadFailed(_ series: FuelSeries) -> Bool {
        switch series {
        case .fillUps: refuelsLoadFailed
        case .drivingCost: tripsLoadFailed
        case .idling: idleSessionsLoadFailed
        case .totalUsed: loadFailed(.drivingCost) || loadFailed(.idling)
        }
    }

    /// The last load failed and nothing was saved before, so a total would be a made-up zero.
    public func isUnavailable(_ series: FuelSeries) -> Bool {
        switch series {
        case .fillUps: refuelsLoadFailed && refuels.isEmpty
        case .drivingCost: tripsLoadFailed && trips.isEmpty
        case .idling: idleSessionsLoadFailed && idleSessions.isEmpty
        case .totalUsed: isUnavailable(.drivingCost) || isUnavailable(.idling)
        }
    }
}
