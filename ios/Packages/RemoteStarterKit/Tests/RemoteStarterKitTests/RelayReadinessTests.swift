import Foundation
import Testing
@testable import RemoteStarterKit

/// A service the test scripts directly: it emits any event, fails any call, and records what the store sent.
actor StubVehicleService: VehicleService {
    nonisolated let hub = EventHub()
    nonisolated let cacheScope: String?
    var statusResult: Result<DeviceStatus, RelayError>
    var sendError: RelayError?
    /// The one kind `sendError` is for. nil means every command.
    var sendErrorKind: VehicleCommand.Kind?
    var storedSettings: Result<AppSettings, RelayError> = .success(.default)
    var saveSettingsError: RelayError?
    /// Holds loading and saving the settings until it opens.
    var settingsGate: AsyncGate?
    /// For a firmware upload and an oil change.
    var uploadError: RelayError?
    var oilChangeError: RelayError?
    var sendOutcome: CommandOutcome = .confirmed
    /// The car never answers, so only cancelling ends a send.
    var neverAnswers = false
    /// The relay never answers a status, so only cancelling ends one.
    var statusNeverAnswers = false
    /// Statuses wait here until the test opens the gate, and then say what the relay knew when it was asked.
    var statusGate: AsyncGate?
    private(set) var statusRequests = 0
    /// Commands and uploads wait here until the test opens the gate.
    var sendGate: AsyncGate?
    var uploadGate: AsyncGate?
    /// What the car reports from the first command on.
    var statusAfterSending: DeviceStatus?
    private(set) var sent: [VehicleCommand] = []
    private(set) var settingsLoads = 0
    private(set) var uploads: [FirmwareManifest] = []
    private(set) var cancelledUploads: [FirmwareManifest] = []
    private(set) var savedSettings: [AppSettings] = []
    private(set) var tripLoads = 0
    private(set) var updatedRefuels: [Refuel] = []
    var storedRefuels: [Refuel] = []
    /// Adding, correcting and deleting a fill-up works, but the reply never arrives.
    var losesRefuelReplies = false
    var refuelsError: RelayError?
    /// Requests for the fill-ups wait here until the test opens the gate, and then say what the relay knew when it was asked.
    var refuelsGate: AsyncGate?
    var storedMaintenance = Maintenance()
    /// nil fails the request.
    var inventory: FuelInventory?

    init(status: DeviceStatus, cacheScope: String? = nil) {
        statusResult = .success(status)
        self.cacheScope = cacheScope
    }

    func setStatus(_ result: Result<DeviceStatus, RelayError>) { statusResult = result }
    func setSendError(_ error: RelayError?, for kind: VehicleCommand.Kind? = nil) { (sendError, sendErrorKind) = (error, kind) }
    func setStoredSettings(_ settings: Result<AppSettings, RelayError>) { storedSettings = settings }
    func setSaveSettingsError(_ error: RelayError?) { saveSettingsError = error }
    func setSettingsGate(_ gate: AsyncGate) { settingsGate = gate }
    func setUploadError(_ error: RelayError?) { uploadError = error }
    func setOilChangeError(_ error: RelayError?) { oilChangeError = error }
    func setMaintenance(_ record: Maintenance) { storedMaintenance = record }
    func setSendOutcome(_ outcome: CommandOutcome) { sendOutcome = outcome }
    func setNeverAnswers() { neverAnswers = true }
    func setStatusNeverAnswers() { statusNeverAnswers = true }
    func setStatusGate(_ gate: AsyncGate) { statusGate = gate }
    func setSendGate(_ gate: AsyncGate) { sendGate = gate }
    func setUploadGate(_ gate: AsyncGate) { uploadGate = gate }
    func setStatusAfterSending(_ status: DeviceStatus) { statusAfterSending = status }
    func setRefuels(_ refuels: [Refuel]) { storedRefuels = refuels }
    func setLosesRefuelReplies() { losesRefuelReplies = true }
    func setRefuelsError(_ error: RelayError?) { refuelsError = error }
    func setRefuelsGate(_ gate: AsyncGate) { refuelsGate = gate }
    func setInventory(_ inventory: FuelInventory) { self.inventory = inventory }

    func status() async throws -> DeviceStatus {
        statusRequests += 1
        let answer = statusResult
        await statusGate?.wait()
        if statusNeverAnswers { try await Task.sleep(for: .seconds(3600)) }
        return try answer.get()
    }
    func send(_ command: VehicleCommand) async throws -> CommandResult {
        sent.append(command)
        await sendGate?.wait()
        if neverAnswers { try await Task.sleep(for: .seconds(3600)) }
        if let sendError, sendErrorKind == nil || sendErrorKind == command.kind { throw sendError }
        let answer = CommandResult(outcome: sendOutcome, snapshot: try statusResult.get().latestSnapshot ?? Snapshot())
        if let statusAfterSending { statusResult = .success(statusAfterSending) }
        return answer
    }
    nonisolated func events() -> AsyncStream<VehicleEvent> { hub.stream() }
    nonisolated func forgetOldSetup() {}
    func uploadFirmware(data: Data, manifest: FirmwareManifest) async throws {
        uploads.append(manifest)
        await uploadGate?.wait()
        if Task.isCancelled { cancelledUploads.append(manifest) }
        if let uploadError { throw uploadError }
    }
    func maintenance() async throws -> Maintenance { storedMaintenance }
    func logOilChange(odometerKm: Int, intervalKm: Int?) async throws -> Maintenance {
        if let oilChangeError { throw oilChangeError }
        return Maintenance(lastOilChangeKm: odometerKm)
    }
    func trips(in interval: DateInterval) async throws -> [Trip] {
        tripLoads += 1
        return []
    }
    func distanceHistory() async throws -> [DistanceSample] { [] }
    func fuelInventory() async throws -> FuelInventory {
        guard let inventory else { throw RelayError.unreachable }
        return inventory
    }
    func fuelHistory() async throws -> [FuelHistoryEntry] { [] }
    func idleSessions() async throws -> [IdleSession] { [] }
    func refuels() async throws -> [Refuel] {
        if let refuelsError { throw refuelsError }
        let answer = storedRefuels
        await refuelsGate?.wait()
        return answer
    }
    func addRefuel(date: Date, actualLitres: Double?, actualTotal: Decimal?, requestID: UUID) async throws -> Refuel {
        let refuel = Refuel(
            id: requestID, date: date, pctBefore: 0, pctAfter: 0, estimatedLitres: 0, priceZone: .zone(1), centsPerLitre: nil,
            actualLitres: actualLitres, actualTotalCAD: actualTotal
        )
        storedRefuels.append(refuel)
        if losesRefuelReplies { throw RelayError.timeoutUnknown }
        return refuel
    }
    func deleteRefuel(_ refuel: Refuel) async throws {
        storedRefuels.removeAll { $0.id == refuel.id }
        if losesRefuelReplies { throw RelayError.timeoutUnknown }
    }
    func updateRefuel(_ refuel: Refuel, actualLitres: Double?, actualTotal: Decimal?) async throws -> Refuel {
        updatedRefuels.append(refuel)
        var copy = refuel
        copy.actualLitres = actualLitres
        copy.actualTotalCAD = actualTotal
        if let index = storedRefuels.firstIndex(where: { $0.id == refuel.id }) { storedRefuels[index] = copy }
        if losesRefuelReplies { throw RelayError.timeoutUnknown }
        return copy
    }
    func fuelPrices() async throws -> [FuelPrice] { [] }
    func settings() async throws -> AppSettings {
        settingsLoads += 1
        await settingsGate?.wait()
        return try storedSettings.get()
    }
    func saveSettings(_ settings: AppSettings) async throws {
        savedSettings.append(settings)
        await settingsGate?.wait()
        if let saveSettingsError { throw saveSettingsError }
    }
    func registerPushToken(_ token: Data, kind: PushTokenKind) async throws {}
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct RelayStoreEventTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let defaults = TemporaryDefaults()

    private func make(
        settings: (any SettingsPersistence)? = nil, clock: any Clock<Duration> = ContinuousClock()
    ) -> (VehicleStore, StubVehicleService, RecordingNotificationPoster) {
        let snapshot = PreviewFixtures.baseSnapshot(now: t0)
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot))
        let poster = RecordingNotificationPoster()
        let store = VehicleStore.test(service: service, notifications: poster, settings: settings, now: { [t0] in t0 }, clock: clock)
        return (store, service, poster)
    }

    private func boot(_ store: VehicleStore) async {
        store.start()
        _ = await eventually { store.status != nil }
    }

    private var battery: AlertEvent { .lowBatteryWarning(volts: 11.9) }

    @Test func aFreshAlertIsShownPostedAndStampedWhenRaised() async {
        let (store, service, poster) = make()
        await boot(store)
        var moved = PreviewFixtures.baseSnapshot(now: t0)
        moved.location = .movingHidden
        let raised = t0.addingTimeInterval(-90)
        service.hub.yield(.alert(battery, moved, raisedAt: raised))
        #expect(await eventually { !store.activity.isEmpty })
        await store.drainSideEffects()
        #expect(await poster.posted.map(\.alert) == [battery])
        #expect(store.snapshot?.location == .movingHidden)
        #expect(store.activity.first?.date == raised)
    }

    @Test func anAlertWithoutATimeIsStampedNow() async {
        let (store, service, _) = make()
        await boot(store)
        service.hub.yield(.alert(.remoteStartExpired, PreviewFixtures.baseSnapshot(now: t0), raisedAt: nil))
        #expect(await eventually { !store.activity.isEmpty })
        #expect(store.activity.first?.date == t0)
    }

    @Test func anOldReplayedAlertIsOnlyLogged() async {
        let (store, service, poster) = make()
        await boot(store)
        let before = store.snapshot
        var old = PreviewFixtures.baseSnapshot(now: t0)
        old.location = .movingHidden
        old.batteryVolts = 11.9
        let raised = t0.addingTimeInterval(-(AlertEvent.staleAge + 60))
        service.hub.yield(.alert(battery, old, raisedAt: raised))
        service.hub.yield(.alert(.warmupReady(coolantC: 55), old, raisedAt: raised))
        #expect(await eventually { store.activity.count == 2 })
        await store.drainSideEffects()
        #expect(await poster.posted.isEmpty)
        #expect(!store.cabinWarm)
        #expect(store.snapshot == before)
        #expect(store.activity.allSatisfy { $0.date == raised })
    }

    @Test func anAlertOfUnknownAgeIsOnlyLoggedAtTheTimeItArrives() async {
        let (store, service, poster) = make()
        await boot(store)
        let before = store.snapshot
        service.hub.yield(.replayedAlert(battery))
        service.hub.yield(.replayedAlert(.warmupReady(coolantC: 55)))
        #expect(await eventually { store.activity.count == 2 })
        await store.drainSideEffects()
        #expect(await poster.posted.isEmpty)
        #expect(!store.cabinWarm)
        #expect(store.snapshot == before)
        #expect(store.activity.allSatisfy { $0.date == t0 })
    }

    @Test func anAlertJustInsideTheWindowIsStillFresh() async {
        let (store, service, poster) = make()
        await boot(store)
        let raised = t0.addingTimeInterval(-AlertEvent.staleAge)
        service.hub.yield(.alert(battery, PreviewFixtures.baseSnapshot(now: t0), raisedAt: raised))
        #expect(await eventually { !store.activity.isEmpty })
        await store.drainSideEffects()
        #expect(await poster.posted.count == 1)
    }

    @Test func aStatusEventIsAppliedLikeARefresh() async {
        let (store, service, _) = make()
        await boot(store)
        service.hub.yield(.connection(.unreachable))
        #expect(await eventually { store.connection == .unreachable })
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.batteryVolts = 12.2
        service.hub.yield(.status(DeviceStatus(online: false, lastSeen: t0, latestSnapshot: snapshot)))
        #expect(await eventually { store.connection == .offline(lastSeen: t0) })
        #expect(store.snapshot?.batteryVolts == 12.2)
    }

    @Test func aLateStatusDoesNotReplaceNewerNews() async throws {
        let (store, service, _) = make()
        await boot(store)
        let requests = await service.statusRequests
        let gate = AsyncGate()
        await service.setStatusGate(gate)
        let refreshing = Task { await store.refresh() }
        try #require(await eventually { await service.statusRequests == requests + 1 })
        var unlocked = PreviewFixtures.baseSnapshot(now: t0)
        unlocked.lockState = .unlocked
        service.hub.yield(.telemetry(unlocked))
        service.hub.yield(.connection(.unreachable))
        try #require(await eventually { store.connection == .unreachable })
        gate.open()
        await refreshing.value
        #expect(store.snapshot?.lockState == .unlocked)
        // The relay did answer.
        #expect(store.connection == .connected)
    }

    /// The relay keeps the car's last snapshot in memory only.
    @Test func aRestartedRelayDoesNotMakeTheAppForgetTheCar() async {
        let (store, service, _) = make()
        await boot(store)
        let known = store.snapshot
        await service.setStatus(.success(DeviceStatus(online: false)))
        await store.refresh()
        #expect(store.snapshot == known)
        #expect(store.connection == .offline(lastSeen: t0))

        // The car has only sent a keepalive, which doesn't say how it is.
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0.addingTimeInterval(60))))
        await store.refresh()
        #expect(store.snapshot == known)
        #expect(store.status?.lastSeen == t0, "no newer than it was")
        #expect(store.connection == .connected)
    }

    /// The relay reports a new version once, when the update finishes, and never in a status.
    @Test func theInstalledVersionOutlivesTheNextStatus() async {
        let (store, service, _) = make()
        await boot(store)
        let version = FirmwareVersion(1, 3, 0)
        service.hub.yield(.firmware(.completed(version)))
        #expect(await eventually { store.firmwareVersion == version })
        await store.refresh()
        #expect(store.firmwareVersion == version)
    }

    @Test func fuelDataChangedReloadsOnlyAfterAFirstLoad() async {
        let (store, service, _) = make()
        await boot(store)
        service.hub.yield(.fuelDataChanged)
        service.hub.yield(.telemetry(PreviewFixtures.baseSnapshot(now: t0)))
        _ = await eventually { store.status != nil }
        await store.drainSideEffects()
        #expect(await service.tripLoads == 0)

        await store.fuel.load()
        #expect(await service.tripLoads == 1)
        service.hub.yield(.fuelDataChanged)
        #expect(await eventually { await service.tripLoads == 2 })
    }

    @Test(arguments: [RelayError.rejected, .invalidResponse])
    func newRelayErrorsShowAsAResultAndKeepTheConnection(_ error: RelayError) async {
        let (store, service, _) = make()
        await boot(store)
        #expect(store.connection == .connected)
        await service.setSendError(error)
        await store.perform(.lock).value
        #expect(store.lastResult == .relay(error))
        #expect(store.connection == .connected)

        await service.setStatus(.failure(error))
        await store.refresh()
        #expect(store.connection == .connected)
    }

    @Test("Once the relay is back, a command it never got can be sent again", arguments: [RelayError.unreachable, .unauthorized, .deviceNotFound])
    func aCommandThatWasNeverSentOffersTryAgain(_ error: RelayError) async {
        let (store, service, _) = make()
        await boot(store)
        await service.setSendError(error)
        await store.perform(.lock).value
        #expect(store.home.rows.first?.kind == .relay)
        await store.refresh()
        let row = store.home.rows.first
        #expect(row?.title == Message("Couldn’t send it"))
        #expect(row?.subtitle == nil)
        #expect(row?.accessory == .button(HomeText.tryAgain, action: .retry))

        await service.setSendError(nil)
        await store.perform(.retry).value
        #expect(await service.sent == [.lock, .lock])
        #expect(store.lastResult == nil)
    }

    @Test func aPanicPressThatWasNeverSentOffersOnlyDismiss() async {
        let (store, service, _) = make()
        await boot(store)
        await service.setSendError(.unreachable)
        await store.perform(.panicPress).value
        await store.refresh()
        let row = store.home.rows.first
        #expect(row?.title == Message("Couldn’t send it"))
        #expect(row?.accessory == .button(HomeText.dismiss, action: .dismissResult))
    }

    @Test("Once the run has ended, a failed Stop or +5 min can only be dismissed", arguments: [
        (VehicleCommand.extendRun(minutes: 5), RelayError.unreachable), (.stop, .unreachable), (.extendRun(minutes: 5), .timeoutUnknown),
    ])
    func aCommandTheCarNoLongerAllowsOffersOnlyDismiss(_ command: VehicleCommand, _ error: RelayError) async {
        let (store, service, _) = make()
        let parked = PreviewFixtures.baseSnapshot(now: t0)
        var running = parked
        running.vehicleState = .remoteRunning(endsAt: t0.addingTimeInterval(600))
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: running)))
        await boot(store)
        await service.setSendError(error)
        await store.perform(command).value
        await store.refresh()
        #expect(store.home.rows.first?.accessory == .button(HomeText.tryAgain, action: .retry))

        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: parked)))
        await store.refresh()
        let row = store.home.rows.first
        #expect(row?.kind == .result)
        #expect(row?.accessory == .button(HomeText.dismiss, action: .dismissResult))
        await store.perform(.dismissResult).value
        #expect(store.home.rows.first?.kind == .place)
    }

    @Test func newsFromTheCarShowsThatTheRelayIsBack() async {
        let (store, service, _) = make()
        await boot(store)
        service.hub.yield(.connection(.unreachable))
        #expect(await eventually { store.connection == .unreachable })
        service.hub.yield(.telemetry(PreviewFixtures.baseSnapshot(now: t0)))
        #expect(await eventually { store.connection == .connected })
    }

    @Test("News from the car doesn't put a wrong setup right", arguments: [ConnectionState.unauthorized, .deviceNotFound, .invalidConfiguration])
    func newsFromTheCarKeepsAWrongSetup(_ state: ConnectionState) async {
        let (store, service, _) = make()
        await boot(store)
        service.hub.yield(.connection(state))
        #expect(await eventually { store.connection == state })
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.batteryVolts = 12.2
        service.hub.yield(.telemetry(snapshot))
        #expect(await eventually { store.snapshot?.batteryVolts == 12.2 })
        #expect(store.connection == state)
    }

    @Test func anOilChangeWhoseReplyWasLostIsLookedUp() async {
        let (store, service, _) = make()
        await boot(store)
        await service.setOilChangeError(.timeoutUnknown)
        #expect(await store.logOilChange(OilChangeDraft(odometerKm: 50_000)) == .timeoutUnknown)
        await service.setMaintenance(Maintenance(lastOilChangeKm: 50_000))
        #expect(await store.logOilChange(OilChangeDraft(odometerKm: 50_000)) == nil)
        #expect(store.maintenance?.lastOilChangeKm == 50_000)
    }

    /// Each says for itself why it failed.
    @Test func aFailedUploadOrOilChangeKeepsTheConnection() async {
        let (store, service, _) = make()
        await boot(store)
        for error in [RelayError.unreachable, .unauthorized, .deviceNotFound, .rejected, .invalidResponse] {
            await service.setOilChangeError(error)
            #expect(await store.logOilChange(OilChangeDraft(odometerKm: 50_000)) == error)
        }
        #expect(store.connection == .connected)

        await service.setUploadError(.unreachable)
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest)
        #expect(store.firmwareOutcome == .relay(.unreachable))
        #expect(store.connection == .connected)
    }

    /// iOS cancels the refresh when the app leaves the screen, and a Lock Screen command when its time is up.
    @Test func aCancelledRefreshKeepsTheConnection() async {
        let (store, service, _) = make()
        await store.refresh()
        #expect(store.connection == .connected)
        await service.setStatusNeverAnswers()
        let refreshing = Task { await store.refresh() }
        refreshing.cancel()
        await refreshing.value
        #expect(store.connection == .connected)
    }

    @Test("Retry and Refresh show that they work, and only once", arguments: [ConnectionState.unreachable, .offline(lastSeen: nil)])
    func aRefreshThePersonAskedForShowsProgress(_ state: ConnectionState) async throws {
        let clock = ManualClock()
        let (store, service, _) = make(clock: clock)
        await boot(store)
        service.hub.yield(.connection(state))
        try #require(await eventually { store.connection == state })
        let gate = AsyncGate()
        await service.setStatusGate(gate)

        let refreshing = store.perform(.refresh)
        #expect(store.home.rows.first?.accessory == .refreshing(state == .unreachable ? HomeText.retry : HomeText.refresh))
        await store.perform(.refresh).value
        gate.open()
        await refreshing.value
        #expect(await service.statusRequests == 2)
        // The answer was fast, so the spinner stays for a moment.
        #expect(store.isRefreshing)
        #expect(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: VehicleStore.shortestVisibleRefresh)
        #expect(await eventually { !store.isRefreshing })
    }

    @Test func aCancelledRetryBringsTheMessageBack() async throws {
        let (store, service, _) = make()
        await service.setStatus(.failure(.unreachable))
        await store.refresh()
        await service.setStatusNeverAnswers()
        let retrying = Task { await store.refresh() }
        try #require(await eventually { store.connection == .loading })
        retrying.cancel()
        await retrying.value
        #expect(store.connection == .unreachable)
    }

    /// A Wi-Fi sign-in page, for example, answers every address with its own page.
    @Test("Retry stays when the first status can't be read", arguments: [RelayError.rejected, .invalidResponse])
    func anUnreadableFirstStatusKeepsRetry(_ error: RelayError) async {
        let (store, service, _) = make()
        await service.setStatus(.failure(error))
        await store.refresh()
        #expect(store.connection == .unreachable)
        #expect(store.home.rows.first?.accessory == .button(HomeText.retry, action: .refresh))
    }

    /// An app restored on a new iPhone doesn't get its token back. The relay was never asked, so it isn't to blame.
    @Test func aMissingSetupLeadsToSettings() async {
        let (store, service, _) = make()
        await service.setStatus(.failure(.invalidConfiguration))
        await store.refresh()
        #expect(store.home.rows.first?.title == Message("Check the relay settings"))
        #expect(store.home.rows.first?.accessory == .button(HomeText.openSettings, action: .openSettings))

        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0))))
        await store.refresh()
        #expect(store.connection == .connected)
    }

    @Test func settingsAreSentOnceAfterTheFirstGoodStatus() async {
        let persistence = InMemorySettingsPersistence()
        var mine = AppSettings.default
        mine.run = RunSettings(minutes: 7)
        persistence.saveAppSettings(mine)
        let (store, service, _) = make(settings: persistence)
        await service.setStatus(.failure(.unreachable))
        store.start()
        _ = await eventually { store.connection == .unreachable }
        await store.drainSideEffects()
        #expect(await service.savedSettings.isEmpty)

        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0))))
        await store.refresh()
        await store.drainSideEffects()
        #expect(await service.savedSettings == [mine])

        await store.refresh()
        service.hub.yield(.status(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0))))
        _ = await eventually { store.connection == .connected }
        await store.drainSideEffects()
        #expect(await service.savedSettings.count == 1)
    }

    @Test func aPhoneWithoutSettingsTakesTheRelaysAndSendsNone() async {
        let persistence = InMemorySettingsPersistence()
        let (store, service, _) = make(settings: persistence)
        await service.setStoredSettings(.failure(.unreachable))
        await boot(store)
        await store.drainSideEffects()
        #expect(store.appSettings == .default)
        #expect(persistence.loadAppSettings() == nil)

        let relays = AppSettings(climate: ClimateReminderSettings(enabled: true, heatBelowC: -8), manualFuelPrice: ManualFuelPrice(centsPerLitre: 162.5))
        await service.setStoredSettings(.success(relays))
        await store.refresh()
        await store.drainSideEffects()
        #expect(store.appSettings == relays)
        #expect(persistence.loadAppSettings() == relays)
        #expect(await service.savedSettings.isEmpty)
    }

    @Test func aChangeMadeWhileTheRelaysSettingsLoadWins() async {
        let (store, service, _) = make()
        await service.setStoredSettings(.success(AppSettings(run: RunSettings(minutes: 22))))
        let gate = AsyncGate()
        await service.setSettingsGate(gate)
        await boot(store)
        #expect(await eventually { await service.settingsLoads == 1 })
        let mine = AppSettings(run: RunSettings(minutes: 7))
        store.saveSettings(mine)
        gate.open()
        await store.drainSideEffects()
        #expect(store.appSettings == mine)
        #expect(await service.savedSettings == [mine])
    }

    @Test func aResetAppTakesTheRelaysSettingsAgain() async {
        let persistence = InMemorySettingsPersistence()
        let mine = AppSettings(run: RunSettings(minutes: 7))
        persistence.saveAppSettings(mine)
        let (store, service, _) = make(settings: persistence)
        await boot(store)
        await store.drainSideEffects()
        persistence.reset()
        await store.forgetCar()
        #expect(store.appSettings == .default)
        let relays = AppSettings(manualFuelPrice: ManualFuelPrice(centsPerLitre: 162.5))
        await service.setStoredSettings(.success(relays))
        await boot(store)
        await store.drainSideEffects()
        #expect(store.appSettings == relays)
        #expect(await service.savedSettings == [mine], "the defaults were never sent")
    }

    @Test func aFailedSettingsSaveIsTriedAgainAfterTheNextGoodStatus() async {
        let (store, service, _) = make()
        await boot(store)
        await store.drainSideEffects()
        await service.setSaveSettingsError(.unreachable)
        let mine = AppSettings(run: RunSettings(minutes: 7))
        store.saveSettings(mine)
        await store.drainSideEffects()
        #expect(store.appSettings == mine)
        #expect(await service.savedSettings == [mine])
        #expect(store.connection == .connected)
        #expect(store.lastResult == nil)

        await service.setSaveSettingsError(nil)
        for _ in 1...2 {
            await store.refresh()
            await store.drainSideEffects()
            #expect(await service.savedSettings == [mine, mine], "sent again once, and then the relay has it")
        }
    }

    @Test func quickSettingsChangesAreSentOneAtATimeAndTheLastOneWins() async {
        let (store, service, _) = make()
        await boot(store)
        await store.drainSideEffects()
        let gate = AsyncGate()
        await service.setSettingsGate(gate)
        let changes = [20, 21, 22].map { AppSettings(run: RunSettings(minutes: $0)) }
        store.saveSettings(changes[0])
        #expect(await eventually { await service.savedSettings == [changes[0]] })
        store.saveSettings(changes[1])
        store.saveSettings(changes[2])
        #expect(store.appSettings == changes[2])
        #expect(await service.savedSettings == [changes[0]], "the first save has no answer yet")
        gate.open()
        await store.drainSideEffects()
        #expect(await service.savedSettings == [changes[0], changes[2]])
    }

    @Test func anotherCarIsSentTheSettings() async {
        let configuration = ConfigurationBox()
        let transport = StubTransport { RelayRoutes.ok($0) }
        let service = RelayVehicleService(
            configuration: configuration.provider, localSettings: { .default },
            signer: KeychainSigningKey(store: InMemorySecretStore(), key: "settings"), counter: CommandCounter(suiteName: defaults.suiteName),
            transport: transport, openWebSocket: FakeSocketOpener().opener
        )
        let store = VehicleStore.test(service: service)
        store.saveSettings(AppSettings(run: RunSettings(minutes: 7)))
        await store.drainSideEffects()
        await store.refresh()
        await store.drainSideEffects()
        #expect(transport.requests("putSettings").count == 1)

        var other = RelayConfiguration.test
        other.deviceIDHex = "a1b2c3d4e5f60718"
        configuration.set(other)
        await store.refresh()
        await store.drainSideEffects()
        #expect(transport.requests("putSettings").map(\.request.path) == [
            "/v1/devices/\(RelayJSON.deviceID)/settings", "/v1/devices/a1b2c3d4e5f60718/settings",
        ])
    }

    /// A fuel store that has loaded `refuels`.
    private func loadedFuel(_ refuels: [Refuel] = []) async -> (FuelStore, StubVehicleService) {
        let service = StubVehicleService(status: DeviceStatus(online: true))
        await service.setRefuels(refuels)
        let store = FuelStore.test(service: service, now: { [t0] in t0 })
        await store.load()
        return (store, service)
    }

    @Test func aRefuelEditSendsTheRefuelItself() async {
        let refuel = Refuel(
            relayID: 42, date: t0, pctBefore: 20, pctAfter: 90, estimatedLitres: 35, priceZone: .zone(1), centsPerLitre: 154
        )
        let (store, service) = await loadedFuel([refuel])
        #expect(await store.updateRefuel(id: refuel.id, draft: RefuelEditDraft(litresText: "36", totalText: "55.10")) == .done)
        #expect(await service.updatedRefuels.map(\.relayID) == [42])
        #expect(store.refuels.first?.actualTotalCAD == Decimal(string: "55.10"))
        #expect(await store.clearRefuelReceipt(id: refuel.id) == .done)
        #expect(store.refuels.first?.isEstimated == true)
        // A fill-up the store doesn't have is not sent.
        #expect(await store.updateRefuel(id: UUID(), draft: RefuelEditDraft(litresText: "36", totalText: "55.10")) == .failed(.rejected))
        #expect(await service.updatedRefuels.count == 2)
    }

    /// The form and the fill-up's page close on `.done`, and loading everything again can take many seconds.
    @Test func aConfirmedChangeDoesNotWaitForTheReload() async {
        let refuel = Refuel(
            relayID: 42, date: t0, pctBefore: 20, pctAfter: 90, estimatedLitres: 35, priceZone: .zone(1), centsPerLitre: 154
        )
        let (store, service) = await loadedFuel([refuel])
        let gate = AsyncGate()
        await service.setRefuelsGate(gate)
        // A task's `value` ignores the time limit, so this waits on a stream.
        let (changes, answered) = AsyncStream<RefuelChange>.makeStream()
        Task {
            answered.yield(await store.addRefuel(date: t0, draft: RefuelEditDraft(totalText: "20")))
            answered.yield(await store.updateRefuel(id: refuel.id, draft: RefuelEditDraft(totalText: "55.10")))
            answered.yield(await store.deleteRefuel(id: refuel.id))
            answered.finish()
        }
        var results: [RefuelChange] = []
        for await change in changes { results.append(change) }
        #expect(results == [.done, .done, .done])
        #expect(store.refuels.map(\.actualTotalCAD) == [20])
        gate.open()
        await store.drain()
        #expect(store.refuels.map(\.actualTotalCAD) == [20])
    }

    @Test func aNewFillUpWhoseReplyIsLostShowsInTheReloadedList() async {
        let (store, service) = await loadedFuel()
        await service.setLosesRefuelReplies()
        #expect(await store.addRefuel(date: t0, draft: RefuelEditDraft(totalText: "20")) == .unconfirmed)
        #expect(store.refuels.map(\.actualTotalCAD) == [20])
    }

    @Test func aDeleteWhoseReplyIsLostIsDoneOnceTheRelayNoLongerListsTheFillUp() async {
        let refuel = Refuel(
            relayID: 42, date: t0, pctBefore: 20, pctAfter: 90, estimatedLitres: 35, priceZone: .zone(1), centsPerLitre: 154
        )
        let (store, service) = await loadedFuel([refuel])
        await service.setLosesRefuelReplies()
        await service.setRefuelsError(.unreachable)
        #expect(await store.deleteRefuel(id: refuel.id) == .unconfirmed)
        #expect(store.refuels.map(\.id) == [refuel.id])
        await service.setRefuelsError(nil)
        #expect(await store.deleteRefuel(id: refuel.id) == .done)
        #expect(store.refuels.isEmpty)
    }

    @Test func goingBackToTheEstimateWhoseReplyIsLostIsDoneOnceTheRelayListsAnEstimate() async {
        let refuel = Refuel(
            relayID: 42, date: t0, pctBefore: 20, pctAfter: 90, estimatedLitres: 35, priceZone: .zone(1), centsPerLitre: 154,
            actualLitres: 36, actualTotalCAD: 55
        )
        let (store, service) = await loadedFuel([refuel])
        await service.setLosesRefuelReplies()
        await service.setRefuelsError(.unreachable)
        #expect(await store.clearRefuelReceipt(id: refuel.id) == .unconfirmed)
        #expect(store.refuels.map(\.isEstimated) == [false])
        await service.setRefuelsError(nil)
        #expect(await store.clearRefuelReceipt(id: refuel.id) == .done)
        #expect(store.refuels.map(\.isEstimated) == [true])
    }
}

struct RelayModelTests {
    private let defaults = TemporaryDefaults()

    @Test func firmwareVersionPacksEveryU32Losslessly() {
        #expect(FirmwareVersion(wireValue: 1) == FirmwareVersion(0, 0, 1))
        #expect(FirmwareVersion(wireValue: 0x0001_0300) == FirmwareVersion(1, 3, 0))
        #expect(FirmwareVersion(wireValue: 0xFFFF_FFFF) == FirmwareVersion(65_535, 255, 255))
        for value: UInt32 in [0, 1, 0xFF, 0x100, 0x00FF_0000, 0x0100_0000, 0x1234_5678, 0xFFFF_0000, 0xFFFF_FFFF] {
            #expect(FirmwareVersion(wireValue: value).wireValue == value)
        }
        #expect(FirmwareVersion(300, 2, 1).wireValue == 300 << 16 | 2 << 8 | 1)
        #expect(FirmwareVersion(wireValue: 0x0200_0000) > FirmwareVersion(wireValue: 0x01FF_FFFF))
        #expect(FirmwareVersion(string: "256.0.1") == FirmwareVersion(256, 0, 1))
    }

    @Test func manifestSignatureIsRequiredData() {
        let signature = Data(repeating: 7, count: 64)
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 10, sha256: Data(count: 32), signature: signature)
        #expect(manifest.signature == signature)
    }

    @Test func theManifestShowsTheStartOfItsHash() {
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 10, sha256: Data(repeating: 0xAB, count: 32), signature: Data(count: 64))
        #expect(manifest.sha256Prefix == "abababab")
    }

    @Test func downloadWithoutAPercentIsIndeterminate() {
        let unknown = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .carDownloading(percent: nil))
        #expect(unknown.stage == .downloading(percent: nil))
        #expect(unknown.isInstalling && !unknown.canInstall)
        #expect(unknown.fraction == nil)
        let known = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .carDownloading(percent: 40))
        #expect(known.fraction == 0.4)
    }

    @Test func alertEventUsesSynthesizedCodable() throws {
        let alerts: [AlertEvent] = [
            .fault(.canBusFault), .fault(.unknown), .lowBatteryWarning(volts: 12.1), .remoteStartExpired,
            .otaCompleted(version: FirmwareVersion(1, 3, 0)), .warmupReady(coolantC: 55),
            .parked, .refuelDetected, .unknown,
        ]
        for alert in alerts {
            #expect(try JSONDecoder().decode(AlertEvent.self, from: JSONEncoder().encode(alert)) == alert)
        }
    }

    @Test func unknownCodesDecodeFromTheirName() throws {
        #expect(try JSONDecoder().decode(RefusalReason.self, from: Data(#""Unknown""#.utf8)) == .unknown)
        #expect(try JSONDecoder().decode(FaultCode.self, from: Data(#""Unknown""#.utf8)) == .unknown)
    }

    @Test func theTokenLivesInTheSecretStoreAndSurvivesARelaunch() {
        let secrets = InMemorySecretStore()
        let first = UserDefaultsSettingsPersistence(suiteName: defaults.suiteName, secrets: secrets)
        first.saveConfiguration(RelayConfiguration(relayURL: "https://relay.example", token: "s3cret", deviceIDHex: "0102030405060708"))
        #expect(secrets.data(for: "relayToken") == Data("s3cret".utf8))
        #expect(UserDefaults(suiteName: defaults.suiteName)?.string(forKey: "relayToken") == nil)

        let relaunched = UserDefaultsSettingsPersistence(suiteName: defaults.suiteName, secrets: secrets)
        #expect(relaunched.loadConfiguration().token == "s3cret")
        #expect(relaunched.loadConfiguration().relayURL == "https://relay.example")

        relaunched.reset()
        #expect(secrets.data(for: "relayToken") == nil)
        #expect(relaunched.loadConfiguration().token == "")
    }
}
