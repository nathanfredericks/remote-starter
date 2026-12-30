import Foundation
import Observation

/// The single source for views. It derives everything the UI needs so views stay logic-free.
@Observable
@MainActor
public final class VehicleStore {
    // MARK: Observed state

    public private(set) var status: DeviceStatus?
    public private(set) var connection: ConnectionState = .loading
    public private(set) var phase: CommandPhase = .idle
    /// The last refusal, fault or timeout, for Home. Cleared when the next command starts, and a timeout also when the car
    /// shows that it did what was asked.
    public private(set) var lastResult: CommandFeedback?
    /// Why the car didn't open its Bluetooth window, for the Firmware screen. Cleared when the next command starts.
    public private(set) var bleFailure: Message?
    /// Why the last cancel didn't stop the install, for the Firmware screen. Cleared when the next command starts.
    public private(set) var firmwareCancelFailure: Message?
    /// A refresh the person asked for is under way. A fast answer still shows it for a moment, so the spinner doesn't flash.
    public private(set) var isRefreshing = false
    /// Changes on every result Home shows, so its views can drive `.sensoryFeedback`. The Firmware screen plays its own.
    public private(set) var feedback: FeedbackEvent?
    public private(set) var lastFault: FaultCode?
    public private(set) var activity: [ActivityEntry] = []
    /// The geocoded address of the latest fix. nil until resolved or when geocoding fails.
    public private(set) var address: String?
    /// The last lookup found no address, so the coordinates have to do.
    public private(set) var addressLookupFailed = false
    public private(set) var weather: WeatherSnapshot?
    /// Progress of the current firmware install, if any.
    public private(set) var firmwareProgress: FirmwareProgress?
    /// How the last install ended, until dismissed.
    public private(set) var firmwareOutcome: FirmwareOutcome?
    /// Cancel was tapped while the car is asked to begin. Only one command runs at a time, so `OtaAbort` follows its answer.
    private var firmwareAbortPending = false
    /// The 5 minute Bluetooth update window for a Mac, from the moment the car confirmed it. Cleared when dismissed.
    public private(set) var bleWindow: BleUpdateWindow?
    /// Oil change tracking from the relay. nil until loaded.
    public private(set) var maintenance: Maintenance?
    /// The command that just succeeded. The store clears it after `resultDisplayDuration`.
    public private(set) var completed: CompletedCommand?
    /// Where the car was parked before it started moving. Cleared when it parks again.
    public private(set) var departure: Departure?
    /// `WarmupReady` was received during this run.
    public private(set) var cabinWarm = false
    /// How long it takes to walk to the car. The view sets it once it knows the user's location.
    public private(set) var walkingMinutes: Int?
    /// The length of the current remote run in minutes, counting extensions. nil when no run, or when unknown.
    public private(set) var runTotalMinutes: Double?
    /// False for a run the app didn't see begin. `runTotalMinutes` is then what was left at first, so the run is at least that long.
    public private(set) var knowsRunLength = true
    /// Run time, climate reminder, fuel price and reminders.
    public private(set) var appSettings: AppSettings
    public let distance: DistanceStore
    public let fuel: FuelStore
    /// Why a tapped, dimmed control can't be used. Shown on the status card for `DisabledHint.duration`, then cleared.
    public private(set) var disabledHint: DisabledHint?

    // MARK: Dependencies

    @ObservationIgnored private let service: any VehicleService
    @ObservationIgnored private let authenticator: any Authenticator
    @ObservationIgnored private let weatherProvider: any WeatherProvider
    @ObservationIgnored private let geocoder: any Geocoder
    @ObservationIgnored private let walkingTimeProvider: any WalkingTimeProvider
    @ObservationIgnored private let liveActivity: any LiveActivityController
    @ObservationIgnored private let notifications: any NotificationPoster
    @ObservationIgnored private let activityLog: any ActivityLogging
    @ObservationIgnored private let settingsStore: (any SettingsPersistence)?
    @ObservationIgnored private let geofence: (any ParkedGeofence)?
    /// The car's state from an earlier launch, saved for the widgets.
    @ObservationIgnored private let savedState: GlanceStorage?
    /// Where the lists the relay sent last are kept. Tests that keep any pass a folder of their own.
    @ObservationIgnored private let caches: URL
    @ObservationIgnored private var geofenceTask: Task<Void, Never>?
    @ObservationIgnored private var armedCoordinate: Coordinate?
    /// Arming and disarming, one after the other, so the last one asked for wins.
    @ObservationIgnored private var geofenceArming: Task<Void, Never>?
    @ObservationIgnored private var pendingRunMinutes: Int?
    /// The first coolant reading of this run, where the Live Activity's warm-up bar begins.
    @ObservationIgnored private var runStartCoolantC: Int?
    @ObservationIgnored private let now: @Sendable () -> Date
    @ObservationIgnored private let clock: any Clock<Duration>
    @ObservationIgnored private let holdBackgroundTime: HoldBackgroundTime
    /// How long a success row stays on Home.
    @ObservationIgnored public let resultDisplayDuration: Duration
    @ObservationIgnored private var expiryTask: Task<Void, Never>?
    @ObservationIgnored private var hintTask: Task<Void, Never>?
    @ObservationIgnored private var lastLiveState: RunActivityState?
    @ObservationIgnored private var lastAttempted: VehicleCommand?
    /// Whether the car has shown that it did the last command sent.
    @ObservationIgnored private var evidence: CommandEvidence?
    /// The command on its way, and how it will end. Only one runs at a time.
    @ObservationIgnored private(set) var underway: (kind: VehicleCommand.Kind, end: Task<CommandEnd, Never>)?

    @ObservationIgnored private var eventTask: Task<Void, Never>?
    @ObservationIgnored private var detailsTask: Task<Void, Never>?
    @ObservationIgnored private var liveTask: Task<Void, Never>?
    @ObservationIgnored private var notificationTask: Task<Void, Never>?
    @ObservationIgnored private var resolvedCoordinate: Coordinate?
    /// When the relay or the car last told the app anything about the car.
    @ObservationIgnored private var statusReceivedAt: Date?
    /// How many snapshots came from the car itself. A status asked for before the last one is old news.
    @ObservationIgnored private var liveSnapshots = 0
    @ObservationIgnored private var walkingTimeFix: (coordinate: Coordinate, at: Date)?
    /// When the car's last drive began, as far as the app saw.
    @ObservationIgnored private var driveBegan: Date?
    @ObservationIgnored private var userRequestedStop = false
    /// When the app first saw the current run (or pause) start. Within one poll interval of it a later end still replaces the anchor.
    @ObservationIgnored private var endAnchoredAt: Date?
    /// An Extend went unanswered, so it may have landed. The next snapshot may carry a later end, once.
    @ObservationIgnored private var extendUnconfirmed = false
    /// The fault that came with the snapshot being applied.
    @ObservationIgnored private var reportedFault: FaultCode?
    /// False while the phone has no settings of its own, so `appSettings` is only the defaults: on a new phone, or after
    /// a reset. The relay's are then loaded instead of overwritten.
    @ObservationIgnored private var hasSettings: Bool
    /// The settings the relay last took or gave, and which relay and car that was. nil when what it holds isn't known.
    @ObservationIgnored private var relaySettings: (settings: AppSettings, scope: String?)?
    @ObservationIgnored private var settingsTask: Task<Void, Never>?
    /// The firmware image on its way to the relay. Cancel ends it.
    @ObservationIgnored private var firmwareUpload: Task<Void, any Error>?
    /// A fixture or scenario set the state, so there is nothing to load.
    @ObservationIgnored private var previewApplied = false

    public init(
        service: any VehicleService,
        authenticator: any Authenticator,
        weather: any WeatherProvider,
        geocoder: any Geocoder,
        walkingTime: any WalkingTimeProvider,
        liveActivity: any LiveActivityController,
        notifications: any NotificationPoster,
        activityLog: any ActivityLogging,
        settings: (any SettingsPersistence)? = nil,
        geofence: (any ParkedGeofence)? = nil,
        savedState: GlanceStorage? = nil,
        stations: any GasStationLookup,
        caches: URL = .cachesDirectory,
        now: @escaping @Sendable () -> Date = { Date() },
        clock: any Clock<Duration> = ContinuousClock(),
        holdBackgroundTime: @escaping HoldBackgroundTime,
        resultDisplayDuration: Duration = .seconds(2)
    ) {
        self.service = service
        self.authenticator = authenticator
        self.weatherProvider = weather
        self.geocoder = geocoder
        self.walkingTimeProvider = walkingTime
        self.liveActivity = liveActivity
        self.notifications = notifications
        self.activityLog = activityLog
        self.settingsStore = settings
        self.geofence = geofence
        self.savedState = savedState
        self.caches = caches
        self.distance = DistanceStore(service: service, caches: caches, now: now)
        self.fuel = FuelStore(service: service, geocoder: geocoder, stations: stations, caches: caches, now: now, clock: clock)
        let saved = settings?.loadAppSettings()
        self.appSettings = saved ?? .default
        self.hasSettings = saved != nil
        self.now = now
        self.clock = clock
        self.holdBackgroundTime = holdBackgroundTime
        self.resultDisplayDuration = resultDisplayDuration
        activity = activityLog.entries()
    }

    // MARK: Lifecycle

    /// Subscribes to the service events and loads the first status.
    public func start() {
        guard eventTask == nil else { return }
        let stream = service.events()
        eventTask = Task { [weak self] in
            for await event in stream {
                // A cancelled stream still hands out what it holds, and after `forgetCar` that is about the old car.
                guard let self, !Task.isCancelled else { return }
                self.handle(event)
            }
        }
        watchGeofence()
        Task { await refresh() }
    }

    func stop() {
        eventTask?.cancel()
        eventTask = nil
        geofenceTask?.cancel()
        geofenceTask = nil
        detailsTask?.cancel()
        detailsTask = nil
        distance.stop()
        fuel.stop()
    }

    /// The relay setup changed, or the app was reset: forgets the car it had, closes the connection to it, takes its run
    /// off the Lock Screen and stops watching where it is parked. The activity log stays, and a command on its way ends by
    /// itself. `start()` begins again with the next car.
    public func forgetCar() async {
        stop()
        service.forgetOldSetup()
        CacheFile.removeAll(in: caches)

        status = nil
        statusReceivedAt = nil
        connection = .loading
        maintenance = nil
        lastFault = nil

        lastAttempted = nil
        evidence = nil
        clearFailures()
        clearCompleted()
        disabledHint = nil
        bleWindow = nil
        firmwareUpload?.cancel()
        firmwareUpload = nil
        firmwareAbortPending = false
        firmwareProgress = nil
        firmwareOutcome = nil

        address = nil
        weather = nil
        resolvedCoordinate = nil
        departure = nil
        driveBegan = nil
        walkingMinutes = nil
        walkingTimeFix = nil

        cabinWarm = false
        runTotalMinutes = nil
        runStartCoolantC = nil
        pendingRunMinutes = nil
        lastLiveState = nil
        enqueueLive { await $0.endLeftovers() }

        distance.forgetCar()
        fuel.forgetCar()

        // A reset has deleted the saved settings. After a changed setup they are still this phone's.
        let saved = settingsStore?.loadAppSettings()
        appSettings = saved ?? .default
        hasSettings = saved != nil

        armedCoordinate = nil
        let previous = geofenceArming
        geofenceArming = Task {
            await previous?.value
            await geofence?.disarm()
        }
        await geofenceArming?.value
    }

    /// The app came on screen: loads the status. A run it finds is sent to the Lock Screen even if nothing changed, because
    /// iOS may have refused to show it while the app was closed. A car that needs no walk-away reminder loses it even if it
    /// needed none before either, because the relay posts one without the app knowing.
    public func becameActive() async {
        lastLiveState = nil
        guard await loadStatus(), let snapshot, Self.needsNoReminder(snapshot) else { return }
        removeWalkAwayReminder()
    }

    /// Loads the status from the relay.
    public func refresh() async {
        _ = await loadStatus()
    }

    /// Whether the relay answered, so the status is the latest.
    private func loadStatus() async -> Bool {
        distance.reloadIfNeeded()
        let earlier = connection
        let newsBefore = liveSnapshots
        if status == nil { connection = .loading }
        let scope = cacheScope
        do {
            let fetched = try await service.status()
            // About the old car: the setup changed meanwhile.
            guard scope == cacheScope else { return false }
            fuel.reloadIfFailed()
            // When the car spoke meanwhile, the answer may be older than that. Then it only shows that the relay is there.
            if liveSnapshots == newsBefore { apply(status: fetched) } else { connection = .connected }
            return true
        } catch is CancellationError {
            // The app left the screen or ran out of time, which says nothing about the relay.
            if scope == cacheScope, connection == .loading { connection = earlier }
            return false
        } catch {
            guard scope == cacheScope else { return false }
            apply(connectionError: error as? RelayError ?? .unreachable)
            return false
        }
    }

    // MARK: Derived state

    /// Different for each relay setup. A reply that comes after it changed is about the car the app had before, and is dropped.
    var cacheScope: String? { service.cacheScope }

    public var snapshot: Snapshot? { status?.latestSnapshot }
    public var vehicleState: VehicleState? { snapshot?.vehicleState }
    private var remoteRunEnd: Date? { if case .remoteRunning(let endsAt) = vehicleState { endsAt } else { nil } }
    public var firmwareVersion: FirmwareVersion? { status?.firmwareVersion }

    public var connectionPresentation: ConnectionPresentation { connection.presentation(now: now()) }

    /// Everything Home shows, derived from the observed state. Computed from the injected clock.
    public var home: HomePresentation {
        HomePresentation.make(HomePresentation.Input(
            status: status, connection: connection, phase: phase, lastResult: lastResult, lastFault: lastFault,
            address: address, addressLookupFailed: addressLookupFailed,
            completed: completed, departure: departure, lockPressedAt: lockPressedAt,
            cabinWarm: cabinWarm, walkingMinutes: walkingMinutes, runTotalMinutes: runTotalMinutes,
            knowsRunLength: knowsRunLength, hint: disabledHint, lastAttemptedKind: lastAttempted?.kind, isRefreshing: isRefreshing, now: now()
        ))
    }

    /// When the app did what the lock state came from, by its own log.
    private var lockPressedAt: Date? {
        let kind: ActivityKind = snapshot?.lockState == .locked ? .locked : .unlocked
        return activity.filter { $0.kind == kind }.map(\.date).max()
    }

    /// Whether, and why not, a control can be used right now.
    public func availability(for kind: VehicleCommand.Kind) -> Availability {
        VehicleAvailability.evaluate(kind, snapshot: snapshot, connection: connection, phase: phase, lastFault: lastFault, runTotalMinutes: runTotalMinutes)
    }

    // MARK: Commands

    /// Starts a command and returns the task running it. The task is owned by the store, and iOS is asked for time to
    /// finish it if the app leaves the screen. That is about 30 seconds, less than a sleeping car can take to answer.
    @discardableResult
    public func perform(_ command: VehicleCommand) -> Task<Void, Never> {
        let release = holdBackgroundTime("Send a command")
        let sending = send(command)
        return Task {
            _ = await sending.value
            release()
        }
    }

    /// Start Car on the battery notification: the longest run there is, whatever Run Time says. iOS may have just launched
    /// the app for it, so the status is loaded first. When the car can't start, Home already says why.
    @discardableResult
    public func startToCharge() -> Task<Void, Never> {
        let release = holdBackgroundTime("Send a command")
        return Task {
            await loadStatusIfNeeded()
            _ = await send(.start(runMinutes: RunSettings.maxMinutes)).value
            release()
        }
    }

    /// For a command from outside the app, which iOS and `OutsideCommands` have already checked: no Face ID prompt can
    /// appear while the app is in the background.
    func performAuthenticated(_ command: VehicleCommand) -> Task<CommandEnd, Never> {
        send(command, isAuthenticated: true)
    }

    private func send(_ command: VehicleCommand, isAuthenticated: Bool = false) -> Task<CommandEnd, Never> {
        let kind = command.kind
        guard availability(for: kind).isAvailable else {
            let reason = unavailableReason(for: kind)
            return Task { CommandEnd.notSent(reason) }
        }
        if case .start(let minutes) = command { pendingRunMinutes = RunSettings.clamp(minutes) }
        clearFailures()
        clearCompleted()
        if kind != .requestStatus { lastAttempted = command }
        let mustAuthenticate = command.requiresAuthentication && !isAuthenticated
        phase = mustAuthenticate ? .authenticating(kind) : .sending(kind)
        let sending = Task {
            let end = await run(command, mustAuthenticate: mustAuthenticate)
            underway = nil
            return end
        }
        underway = (kind, sending)
        return sending
    }

    /// Carries out what the Home UI asked for. The two actions only the view can do are ignored.
    @discardableResult
    public func perform(_ action: HomeAction) -> Task<Void, Never> {
        switch action {
        case .press(let control):
            return perform(control.command)
        case .startEngine:
            return perform(VehicleCommand.start(runMinutes: appSettings.run.minutes))
        case .stopEngine:
            return perform(.stop)
        case .explainDisabled(let control):
            explainDisabled(control)
            return Task {}
        case .extendRun(let minutes):
            return perform(VehicleCommand.extendRun(minutes: minutes))
        case .retry:
            // A panic press is never sent again for the user: a second press is a new press, so after one that could
            // not be confirmed the user decides, with the Panic button.
            if let command = lastAttempted, command.kind == .panicPress, lastResult != nil {
                lastResult = nil
                return Task {}
            }
            if let command = lastAttempted, lastResult != nil, !connection.isRelayBlocked {
                return perform(command)
            }
            return refreshVisibly()
        case .refresh:
            return refreshVisibly()
        case .dismissResult:
            dismissResult()
            return Task {}
        case .openDirections, .openSettings:
            return Task {}
        }
    }

    /// Retry or Refresh. Another tap while the first one works does nothing.
    private func refreshVisibly() -> Task<Void, Never> {
        guard !isRefreshing else { return Task {} }
        isRefreshing = true
        let refreshing = Task { await refresh() }
        let clock = clock
        Task {
            try? await clock.sleep(for: Self.shortestVisibleRefresh)
            await refreshing.value
            isRefreshing = false
        }
        return refreshing
    }

    static let shortestVisibleRefresh: Duration = .milliseconds(500)

    /// For a button that can run before the app's UI does, or long after it was last on screen. Every check of what the
    /// car can do needs a status, so one that is missing or older than a minute is loaded again. So is any status when the
    /// relay couldn't be used last time: it may be back, and without the app on screen nothing else finds out. A command
    /// without an answer may have changed the car, so the status from before it is loaded again too. A preview keeps its state.
    public func loadStatusIfNeeded() async {
        guard !previewApplied, !isStatusCurrent else { return }
        await refresh()
    }

    /// The app heard about the car less than a minute ago, no command went unanswered since, and the relay can still be
    /// reached. A preview's state doesn't age.
    var isStatusCurrent: Bool {
        guard status != nil, !connection.isRelayBlocked else { return false }
        guard !previewApplied else { return true }
        return statusReceivedAt.map { now().timeIntervalSince($0) < Self.statusPollInterval } ?? false
    }

    /// Why `kind` can't be used right now, for something outside the app that offered it anyway. Home hides these instead.
    func unavailableReason(for kind: VehicleCommand.Kind) -> Message {
        if let reason = availability(for: kind).disabledReason { return reason }
        // What the engine does is only a reason when the app knows it.
        if connection.isRelayBlocked { return DisabledReason.relay(connection) }
        if snapshot == nil || !isStatusCurrent { return DisabledReason.statusUnknown }
        switch kind {
        case .start: return (vehicleState?.isDriving == true ? RefusalReason.alreadyDriving : .alreadyRemoteRunning).message
        case .stop, .extendRun: return RefusalReason.notRunning.message
        default: return DisabledReason.statusUnknown
        }
    }

    /// The whole minutes one press of +5 min adds now.
    var extendMinutes: Int {
        runTotalMinutes.map(RunSettings.extendMinutes(totalMinutes:)) ?? RunSettings.extendStepMinutes
    }

    /// Waits until the Live Activity shows the latest state.
    func drainLiveActivity() async { await liveTask?.value }

    /// Asks the walking time provider how far the car is and shows it, rounded up to a whole minute.
    /// Does nothing while there is no fix. A fresh answer for the same spot is reused for a minute, unless `force`.
    /// When the provider has no answer the button reads "Directions", and the next call tries again.
    public func refreshWalkingTime(force: Bool = false) async {
        guard let coordinate = snapshot?.location.fix?.coordinate else {
            walkingMinutes = nil
            walkingTimeFix = nil
            return
        }
        let current = now()
        if !force, walkingMinutes != nil, let fix = walkingTimeFix, fix.coordinate == coordinate,
           current.timeIntervalSince(fix.at) < Self.walkingTimeRefreshInterval {
            return
        }
        let seconds = await walkingTimeProvider.walkingTime(to: coordinate)
        // The car may have moved while the provider worked.
        guard snapshot?.location.fix?.coordinate == coordinate else { return }
        if let seconds, seconds.isFinite, seconds >= 0 {
            walkingMinutes = max(1, Int((seconds / 60).rounded(.up)))
            walkingTimeFix = (coordinate, current)
        } else {
            walkingMinutes = nil
            walkingTimeFix = nil
        }
    }

    /// The least time between two walking time lookups for the same spot.
    public static let walkingTimeRefreshInterval: TimeInterval = 60

    private func clearFailures() {
        lastResult = nil
        bleFailure = nil
        firmwareCancelFailure = nil
    }

    private func clearCompleted() {
        expiryTask?.cancel()
        expiryTask = nil
        completed = nil
    }

    /// Shows the success row, then removes it after `resultDisplayDuration` on the store's clock.
    private func showCompleted(_ kind: VehicleCommand.Kind) {
        guard CompletedCommand.isShown(kind) else { return }
        let item = CompletedCommand(kind: kind, expiresAt: now().addingTimeInterval(resultDisplayDuration.timeInterval))
        completed = item
        expiryTask?.cancel()
        let clock = clock
        let duration = resultDisplayDuration
        expiryTask = Task { [weak self] in
            do { try await clock.sleep(for: duration) } catch { return }
            guard let self, self.completed?.id == item.id else { return }
            self.completed = nil
        }
    }

    /// The reason a control is disabled, or nil when it isn't (or is the one running).
    public func disabledReason(for control: FobControl?) -> Message? {
        let home = home
        guard let control else {
            switch home.track.state {
            case .busy: return DisabledReason.busy
            case .unavailable(let message, _): return message
            case .ready, .inProgress: return nil
            }
        }
        guard let button = home.fob.first(where: { $0.control == control }), !button.isInFlight else { return nil }
        switch button.availability {
        case .available: return nil
        case .busy: return DisabledReason.busy
        case .unavailable(let reason): return reason
        }
    }

    /// A tap on a dimmed control: puts its reason on the card for `DisabledHint.duration` on the store's clock.
    public func explainDisabled(_ control: FobControl?) {
        guard let message = disabledReason(for: control) else { return }
        let hint = DisabledHint(message: message, expiresAt: now().addingTimeInterval(DisabledHint.duration))
        disabledHint = hint
        hintTask?.cancel()
        let clock = clock
        hintTask = Task { [weak self] in
            do { try await clock.sleep(for: .seconds(DisabledHint.duration)) } catch { return }
            guard let self, self.disabledHint?.id == hint.id else { return }
            self.disabledHint = nil
        }
    }

    public func dismissResult() {
        lastResult = nil
    }

    /// Uploads a firmware image to the relay, then begins the install on the car.
    public func installFirmware(data: Data, manifest: FirmwareManifest) async {
        guard availability(for: .otaBegin).isAvailable else { return }
        clearFailures()
        firmwareOutcome = nil
        firmwareProgress = .uploadingToRelay
        let upload = Task { [service] in try await service.uploadFirmware(data: data, manifest: manifest) }
        firmwareUpload = upload
        let scope = cacheScope
        let uploaded = await upload.result
        // Cancelled meanwhile, and another install may have started since. Or the setup changed, and the new car must not
        // be told to install what the old relay has.
        guard firmwareUpload == upload, scope == cacheScope else { return }
        firmwareUpload = nil
        do {
            try uploaded.get()
        } catch {
            firmwareProgress = nil
            firmwareOutcome = .relay(error as? RelayError ?? .unreachable)
            return
        }
        firmwareAbortPending = false
        firmwareProgress = .waitingForCar
        let end = await send(.otaBegin(manifest)).value
        guard scope == cacheScope else { return }
        if end == .confirmed {
            // The car took it. The relay reports no progress, so the percentage stays unknown until it finishes or fails.
            if firmwareProgress == .waitingForCar { firmwareProgress = .carDownloading(percent: nil) }
            if firmwareAbortPending { await abortFirmware() }
            return
        }
        // Without an answer the car may have begun all the same, so the cancel still goes out. The progress stays until the
        // car confirms it, so one that is unanswered, or that can't go out now, can be tried again.
        if firmwareAbortPending, end == .failed(.timeoutUnknown) {
            await abortFirmware()
            return
        }
        firmwareProgress = nil
        switch end {
        // The upload took a while: the car or the connection no longer allows the install.
        case .notSent(let reason): firmwareOutcome = .notSent(reason)
        case .failed(.refused(let reason, _)): firmwareOutcome = .refused(reason)
        case .failed(.faultAborted): firmwareOutcome = .notInstalled
        case .failed(.timeoutUnknown): firmwareOutcome = .relay(.timeoutUnknown)
        case .failed(.relay(let error)): firmwareOutcome = .relay(error)
        default: break
        }
    }

    /// Cancels the install. During the upload the car knows nothing of it yet, so that ends here. After that the car is
    /// asked to stop (`OtaAbort`), and the progress stays until it confirms.
    public func abortFirmware() async {
        if let upload = firmwareUpload {
            upload.cancel()
            firmwareUpload = nil
            firmwareProgress = nil
            firmwareOutcome = .cancelled
        } else if phase.kind == .otaBegin {
            firmwareAbortPending = true
        } else if connection.isRelayBlocked {
            // Lost while the car was asked to begin. Cancel is dimmed until the relay is back.
            firmwareCancelFailure = HomeText.didntSend
        } else {
            await perform(.otaAbort).value
        }
    }

    /// Whether Cancel can be used right now. While the car is asked to begin it can, although no other command can. Once the
    /// car restarts into the new firmware it is too late.
    public var canCancelFirmware: Bool {
        if firmwareProgress == .restarting { return false }
        if firmwareUpload != nil { return true }
        if phase.kind == .otaBegin { return !firmwareAbortPending }
        return availability(for: .otaAbort).isAvailable
    }

    public func dismissFirmwareOutcome() {
        firmwareOutcome = nil
    }

    /// Asks the car to open its Bluetooth update window for a Mac (Face ID first). The window runs for 5 minutes from the answer.
    @discardableResult
    public func enableBleUpdate() -> Task<Void, Never> {
        perform(.enableBleOta)
    }

    /// The Bluetooth window while it is open at `date`. nil once it has closed.
    public func openBleWindow(at date: Date) -> BleUpdateWindow? {
        bleWindow.flatMap { $0.isOpen(at: date) ? $0 : nil }
    }

    // MARK: Service

    /// Loads the oil change record from the relay.
    public func loadMaintenance() async {
        let scope = cacheScope
        guard let record = try? await service.maintenance(), scope == cacheScope else { return }
        maintenance = record
    }

    /// Logs an oil change. Returns why the relay didn't take it, or nil when it did. After `.timeoutUnknown` it may have.
    /// Logging the same change again is safe.
    @discardableResult
    public func logOilChange(_ draft: OilChangeDraft) async -> RelayError? {
        guard draft.isValid, let odometer = draft.odometerKm else { return .rejected }
        let scope = cacheScope
        do {
            let record = try await service.logOilChange(odometerKm: odometer, intervalKm: draft.intervalKm)
            if scope == cacheScope { maintenance = record }
            return nil
        } catch RelayError.timeoutUnknown {
            await loadMaintenance()
            // The relay has it, so only its reply was lost.
            return maintenance?.lastOilChangeKm == odometer ? nil : .timeoutUnknown
        } catch {
            return error as? RelayError ?? .unreachable
        }
    }

    public var odometerKm: Int? { snapshot?.odometerKm }

    public var maintenancePresentation: MaintenancePresentation? {
        maintenance.map { MaintenancePresentation.make($0, odometerKm: odometerKm) }
    }

    /// The firmware install button state for the chosen file's version, nil without a file.
    public func firmwareInstall(of chosen: FirmwareVersion?) -> FirmwareInstall {
        FirmwareInstall.make(
            availability: availability(for: .otaBegin), chosen: chosen, installed: firmwareVersion, progress: firmwareProgress,
            cancelFailure: firmwareCancelFailure, ownCommandRuns: isBusyWithFirmware
        )
    }

    /// One of the Firmware screen's own commands is under way, and nothing else stops the next one.
    private var isBusyWithFirmware: Bool {
        switch phase.kind {
        case .otaBegin, .otaAbort, .enableBleOta: availability(for: .enableBleOta) == .disabled(.busy)
        default: false
        }
    }

    /// Why the Bluetooth window can't be opened now, or why it didn't open last time. nil while the screen's own command
    /// runs, which it shows by itself.
    public var bleReason: Message? {
        isBusyWithFirmware ? nil : availability(for: .enableBleOta).disabledReason ?? bleFailure
    }

    /// The Activity sheet's day groups.
    public func activitySections(now: Date = .now, calendar: Calendar = .current) -> [ActivitySection] {
        ActivitySections.make(activity, now: now, calendar: calendar)
    }

    private func run(_ command: VehicleCommand, mustAuthenticate: Bool) async -> CommandEnd {
        let kind = command.kind
        if mustAuthenticate {
            switch await authenticator.authenticate(reason: kind.authenticationReason) {
            case .success:
                break
            case .cancelled:
                phase = .idle
                return .cancelled
            case .failed:
                phase = .idle
                return fail(.authenticationFailed, of: kind)
            case .unavailable:
                phase = .idle
                return fail(.authenticationUnavailable, of: kind)
            }
            phase = .sending(kind)
        }
        if kind == .stop { userRequestedStop = true }
        defer {
            userRequestedStop = false
            phase = .idle
        }
        evidence = CommandEvidence(for: kind, lastKnown: snapshot)
        let scope = cacheScope
        do {
            let result = try await service.send(command)
            guard scope == cacheScope else { return Self.droppedAnswer }
            return handle(result: result, for: command)
        } catch {
            guard scope == cacheScope else { return Self.droppedAnswer }
            // Cancelled means the time iOS gives a background command ran out before the car answered.
            let error = error as? RelayError ?? (error is CancellationError ? .timeoutUnknown : .unreachable)
            if case .extendRun = command, error == .timeoutUnknown { extendUnconfirmed = true }
            return handle(error: error, for: kind)
        }
    }

    /// How a command ends when the setup changed before its answer came. The old car may have done it.
    private static let droppedAnswer = CommandEnd.failed(.timeoutUnknown)

    /// Shows the failure on the screen the command came from. Home also gets its haptic.
    private func fail(_ result: CommandFeedback, of kind: VehicleCommand.Kind, haptic: FeedbackEvent.Kind = .refused) -> CommandEnd {
        switch kind {
        // `installFirmware` turns how this ended into `firmwareOutcome`.
        case .otaBegin: break
        case .otaAbort: firmwareCancelFailure = firmwareMessage(for: result)
        case .enableBleOta: bleFailure = firmwareMessage(for: result)
        default:
            lastResult = result
            feedback = FeedbackEvent(kind: haptic)
        }
        return .failed(result)
    }

    /// The Firmware screen keeps showing this after the relay is back.
    private func firmwareMessage(for result: CommandFeedback) -> Message {
        if case .relay(let error) = result, error.isAboutConnection { HomeText.didntSend } else { result.message }
    }

    private func handle(result: CommandResult, for command: VehicleCommand) -> CommandEnd {
        let kind = command.kind
        var extended = false
        // Before the snapshot, because applying it sends the run's length to the Lock Screen, where it hides +5 min at the limit.
        if case .extendRun(let minutes) = command {
            extended = result.outcome == .confirmed
            if extended, let total = runTotalMinutes {
                runTotalMinutes = RunSettings.extendedTotal(totalMinutes: total, adding: minutes)
            } else if result.outcome == .refused(.runLimitReached) {
                runTotalMinutes = Double(RunSettings.maxMinutes)
                knowsRunLength = true
            }
        }
        apply(snapshot: result.snapshot, allowingLaterEnd: extended)
        switch result.outcome {
        case .confirmed:
            return confirm(kind)
        case .refused(let reason):
            log(ActivityEntries.refused(reason, command: kind, at: now()))
            return fail(.refused(reason, kind), of: kind)
        case .faultAborted(let fault):
            lastFault = fault
            log(ActivityEntries.fault(fault, at: now()))
            return fail(.faultAborted(fault), of: kind, haptic: .fault)
        }
    }

    /// Shows that the car did it, on the screen the command came from. Home also gets its haptic.
    private func confirm(_ kind: VehicleCommand.Kind) -> CommandEnd {
        lastResult = nil
        switch kind {
        case .otaBegin: break
        case .otaAbort:
            // The car confirms every cancel, also of an update that finished meanwhile. One that may have finished unseen
            // has no progress any more.
            if let progress = firmwareProgress, !progress.isFinished {
                firmwareProgress = nil
                firmwareOutcome = .cancelled
            }
        case .enableBleOta: bleWindow = BleUpdateWindow.opened(at: now())
        default: feedback = FeedbackEvent(kind: .confirmed(kind))
        }
        showCompleted(kind)
        if let entry = ActivityEntries.confirmed(kind, at: now()) { log(entry) }
        return .confirmed
    }

    private func handle(error: RelayError, for kind: VehicleCommand.Kind) -> CommandEnd {
        switch error {
        case .timeoutUnknown:
            // Only the answer got lost.
            if evidence?.isDone == true { return confirm(kind) }
            // The car may have done it, so what the app knows is no longer how the car is now.
            statusReceivedAt = nil
            log(ActivityEntries.unconfirmed(at: now()))
            return fail(.timeoutUnknown, of: kind)
        case .unreachable, .unauthorized, .deviceNotFound:
            apply(connectionError: error)
            return fail(.relay(error), of: kind)
        case .invalidConfiguration, .noSigningKey, .rejected, .invalidResponse:
            return fail(.relay(error), of: kind)
        }
    }

    // MARK: Events and state application

    private func handle(_ event: VehicleEvent) {
        switch event {
        case .telemetry(let snapshot):
            apply(snapshot: snapshot)
        case .alert(let alert, let snapshot, let raisedAt):
            let current = now()
            // An alert the car replays after an outage is only logged: its snapshot is older than what the app has,
            // and a notification or a banner about it would be news from the past.
            if let raisedAt, current.timeIntervalSince(raisedAt) > AlertEvent.staleAge {
                log(ActivityEntries.alert(alert, at: raisedAt))
                return
            }
            if case .fault(let code) = alert { reportedFault = code }
            apply(snapshot: snapshot)
            if let reportedFault { lastFault = reportedFault }
            reportedFault = nil
            if case .warmupReady = alert { cabinWarm = true }
            log(ActivityEntries.alert(alert, at: raisedAt ?? current))
            enqueueNotification { await $0.post(alert: alert, snapshot: snapshot) }
        case .replayedAlert(let alert):
            log(ActivityEntries.alert(alert, at: now()))
        case .connection(let state):
            if case .connected = state, connection != .connected {
                distance.reloadIfNeeded()
                fuel.reloadIfFailed()
            }
            connection = state
            if case .offline(let lastSeen) = state, let current = status {
                status = DeviceStatus(online: false, lastSeen: lastSeen, latestSnapshot: current.latestSnapshot, firmwareVersion: current.firmwareVersion)
            }
        case .liveConnectionLost:
            // The car says only once how an install ended, and the app may now miss it.
            if case .carDownloading = firmwareProgress {
                firmwareProgress = nil
                firmwareOutcome = .unconfirmed
            }
        case .waitingForCar:
            if case .sending(let kind) = phase { phase = .waitingForCar(kind) }
        case .firmware(let progress):
            // Progress already on its way when the car confirmed a cancel is dropped. The end of an update is not, because
            // the car also confirms a cancel that came too late to stop it.
            guard firmwareOutcome != .cancelled || progress.isFinished else { break }
            firmwareProgress = progress
            switch progress {
            case .completed(let version): firmwareOutcome = .updated(version)
            case .rolledBack(let version): firmwareOutcome = .rolledBack(to: version)
            case .notInstalled: firmwareOutcome = .notInstalled
            case .uploadingToRelay, .waitingForCar, .carDownloading, .restarting: break
            }
            if case .completed(let version) = progress, let current = status {
                status = DeviceStatus(online: current.online, lastSeen: current.lastSeen, latestSnapshot: current.latestSnapshot, firmwareVersion: version)
            }
        case .status(let newStatus):
            if connection.isRelayBlocked {
                distance.reloadIfNeeded()
                fuel.reloadIfFailed()
            }
            apply(status: newStatus)
        case .fuelDataChanged:
            distance.reloadIfNeeded()
            fuel.reloadIfNeeded()
        }
    }

    /// What `fetched` leaves out stays as it was: a relay that restarted has nothing from the car until it speaks again,
    /// and the relay's status has no firmware version.
    private func apply(status fetched: DeviceStatus) {
        let old = status?.latestSnapshot
        var newStatus = fetched
        newStatus.lastSeen = fetched.lastSeen ?? status?.lastSeen
        if let snapshot = fetched.latestSnapshot {
            newStatus.latestSnapshot = placed(Self.keepingRunEnd(snapshot, over: old, allowingLaterEnd: laterEndAllowed(for: snapshot)), over: old)
        } else if let old {
            // As old as it was, although the relay may have heard from the car since.
            newStatus.latestSnapshot = old
            newStatus.lastSeen = status?.lastSeen
        }
        newStatus.firmwareVersion = fetched.firmwareVersion ?? status?.firmwareVersion
        status = newStatus
        fuel.runChanged(endsAt: remoteRunEnd)
        statusReceivedAt = now()
        connection = newStatus.online ? .connected : .offline(lastSeen: newStatus.lastSeen)
        if fetched.latestSnapshot != nil, let new = newStatus.latestSnapshot {
            checkLastCommand(against: new, isLive: false)
            observe(from: old, to: new)
        }
        refreshLocationDetails(askingAgain: true)
        syncSettings()
    }

    private var relayHasSettings: Bool { relaySettings?.settings == appSettings && relaySettings?.scope == cacheScope }

    /// The phone is the source of truth for settings. Sends the latest ones unless the relay has them, one save at a
    /// time, so an older save never lands last. A phone that has none takes the relay's first. What fails is tried
    /// again after the next good status.
    private func syncSettings() {
        guard settingsTask == nil else { return }
        settingsTask = Task {
            defer { settingsTask = nil }
            if !hasSettings { await loadSettings() }
            var failed: AppSettings?
            while hasSettings, !relayHasSettings, appSettings != failed {
                let (latest, scope) = (appSettings, cacheScope)
                // A save that gets no answer may still have landed.
                relaySettings = nil
                do {
                    try await service.saveSettings(latest)
                    relaySettings = (latest, scope)
                } catch {
                    failed = latest
                }
            }
        }
    }

    /// Takes the relay's settings, unless the user changed one, or the relay setup, while they loaded.
    private func loadSettings() async {
        let scope = cacheScope
        guard let loaded = try? await service.settings(), !hasSettings, scope == cacheScope else { return }
        relaySettings = (loaded, scope)
        keepSettings(loaded)
    }

    private func keepSettings(_ settings: AppSettings) {
        appSettings = settings
        hasSettings = true
        settingsStore?.saveAppSettings(settings)
    }

    /// A run's end is anchored when the first snapshot of the run reaches the app, and the app keeps it. The relay hands out
    /// the same held snapshot on every 60 second poll, and the mapping dates its time left from the moment it arrives, so
    /// each poll would otherwise push the end later, and a run that is over would still show time left.
    /// The end moves only for a state change (the anchor is set again), a snapshot that gives an earlier end, or, with
    /// `allowingLaterEnd`, a confirmed Extend, an Extend that may have landed, or a run still younger than one poll.
    /// A pause after a failed start (`faultCooldown`) is held the same way.
    nonisolated static func keepingRunEnd(_ new: Snapshot, over old: Snapshot?, allowingLaterEnd: Bool = false) -> Snapshot {
        guard !allowingLaterEnd else { return new }
        var kept = new
        switch (new.vehicleState, old?.vehicleState) {
        case (.remoteRunning(let newEnd), .remoteRunning(let oldEnd)?) where newEnd > oldEnd:
            kept.vehicleState = .remoteRunning(endsAt: oldEnd)
        case (.faultCooldown(let newEnd), .faultCooldown(let oldEnd)?) where newEnd > oldEnd:
            kept.vehicleState = .faultCooldown(endsAt: oldEnd)
        default:
            return new
        }
        return kept
    }

    /// `new` with the place as Home may show it.
    private func placed(_ new: Snapshot, over old: Snapshot?) -> Snapshot {
        guard case .parkedFix(var fix) = new.location else { return new }
        // A fix's age comes in whole minutes, so the same fix seems up to a minute newer in each report. The earliest counts.
        if let known = old?.location.fix, known.coordinate == fix.coordinate,
           (0..<60).contains(fix.observedAt.timeIntervalSince(known.observedAt)) {
            fix.observedAt = known.observedAt
        }
        // A parked car reports the place from before its drive until it has a new fix. It is only the last known one.
        let isFromBeforeDrive = driveBegan.map { fix.observedAt < $0 } ?? false
        var placed = new
        placed.location = isFromBeforeDrive ? .staleGarageFix(fix) : .parkedFix(fix)
        return placed
    }

    nonisolated static let statusPollInterval: TimeInterval = 60

    /// Whether a snapshot may carry a later end than the anchor: a young run, whose first reading can be a transient
    /// value, or the first snapshot after an Extend that was never answered.
    private func laterEndAllowed(for snapshot: Snapshot) -> Bool {
        let old = status?.latestSnapshot?.vehicleState
        switch (snapshot.vehicleState, old) {
        case (.remoteRunning, .remoteRunning?), (.faultCooldown, .faultCooldown?): break
        default: return false
        }
        if case .remoteRunning = snapshot.vehicleState, extendUnconfirmed { return true }
        guard let anchored = endAnchoredAt else { return false }
        return now().timeIntervalSince(anchored) < Self.statusPollInterval
    }

    /// Notes when the app first saw a run or a pause begin, and clears the unanswered-Extend allowance once a snapshot is in.
    private func trackEndAnchor(from old: Snapshot?, to new: Snapshot) {
        func isTimed(_ state: VehicleState?) -> Bool {
            switch state {
            case .remoteRunning?, .faultCooldown?: true
            default: false
            }
        }
        let continuing: Bool = switch (old?.vehicleState, new.vehicleState) {
        case (.remoteRunning?, .remoteRunning), (.faultCooldown?, .faultCooldown): true
        default: false
        }
        if !continuing { endAnchoredAt = isTimed(new.vehicleState) ? now() : nil }
        extendUnconfirmed = false
    }

    private func apply(snapshot received: Snapshot, allowingLaterEnd: Bool = false) {
        liveSnapshots += 1
        let old = status?.latestSnapshot
        let new = placed(Self.keepingRunEnd(received, over: old, allowingLaterEnd: allowingLaterEnd || laterEndAllowed(for: received)), over: old)
        status = DeviceStatus(online: true, lastSeen: now(), latestSnapshot: new, firmwareVersion: status?.firmwareVersion)
        fuel.runChanged(endsAt: remoteRunEnd)
        statusReceivedAt = now()
        if connection == .unreachable {
            // The snapshot came through the relay, so that is back. A wrong setup stays until a status works.
            distance.reloadIfNeeded()
            fuel.reloadIfFailed()
            connection = .connected
        } else if !connection.isRelayBlocked {
            connection = .connected
        }
        checkLastCommand(against: new, isLive: true)
        observe(from: old, to: new)
        refreshLocationDetails()
    }

    /// "Couldn't reach the car" goes away once the car shows that it did what was asked.
    private func checkLastCommand(against snapshot: Snapshot, isLive: Bool) {
        evidence?.add(snapshot, isLive: isLive)
        if evidence?.isDone == true, lastResult == .timeoutUnknown { lastResult = nil }
    }

    private func apply(connectionError error: RelayError) {
        switch error {
        case .unauthorized: connection = .unauthorized
        case .deviceNotFound: connection = .deviceNotFound
        case .invalidConfiguration: connection = .invalidConfiguration
        case .unreachable, .timeoutUnknown: connection = .unreachable
        // About one request, not the connection. Before the first status there is nothing else to go on, and only a
        // blocked connection offers Retry.
        case .noSigningKey, .rejected, .invalidResponse:
            if status == nil { connection = .unreachable }
        }
    }

    /// Reacts to vehicle state changes: the Live Activity and the "Engine started" log row.
    private func observe(from old: Snapshot?, to new: Snapshot) {
        trackEndAnchor(from: old, to: new)
        trackPlace(from: old, to: new)
        clearWalkAwayReminder(from: old, to: new)
        if case .remoteRunning = new.vehicleState {} else { cabinWarm = false }
        let oldState = old?.vehicleState
        let wasActive = oldState?.isEngineActive == true
        switch new.vehicleState {
        case .cranking:
            let state = RunActivityState(phase: .starting)
            updateLive(state, wasActive: wasActive)
        case .remoteRunning(let endsAt):
            if runTotalMinutes == nil {
                // The run's length is what was asked for. After a relaunch the Lock Screen still knows it. Without either,
                // it is what is left, to the minute, which is right only when the run begins now.
                let length = pendingRunMinutes.map(Double.init) ?? liveActivity.shownRun?.minutes(endingAt: endsAt)
                let beginsNow = switch oldState {
                case nil, .remoteRunning?: false
                default: true
                }
                knowsRunLength = length != nil || beginsNow
                runTotalMinutes = length ?? max(1, (endsAt.timeIntervalSince(now()) / 60).rounded())
            }
            if runStartCoolantC == nil { runStartCoolantC = liveActivity.shownRun?.startCoolantC ?? new.coolantC }
            let state = RunActivityState(
                phase: .running, endsAt: endsAt, totalDuration: (runTotalMinutes ?? Double(RunSettings.maxMinutes)) * 60,
                coolantC: new.coolantC, startCoolantC: runStartCoolantC
            )
            if case .cranking = oldState { log(ActivityEntries.engineStarted(at: now())) }
            updateLive(state, wasActive: wasActive)
        default:
            runTotalMinutes = nil
            runStartCoolantC = nil
            pendingRunMinutes = nil
            guard wasActive else {
                // The first snapshot of this launch says no run is going: one from an earlier launch has ended.
                if old == nil {
                    lastLiveState = nil
                    enqueueLive { await $0.endLeftovers() }
                }
                return
            }
            let reason = endReason(from: oldState, to: new.vehicleState)
            let state = RunActivityState(phase: .ended(reason))
            lastLiveState = nil
            enqueueLive { await $0.end(state) }
        }
    }

    /// Remembers where the car was when it started to move, and forgets it once the car reports a new fix.
    private func trackPlace(from old: Snapshot?, to new: Snapshot) {
        func moves(_ snapshot: Snapshot) -> Bool { snapshot.vehicleState.isDriving || snapshot.location == .movingHidden }
        // Dated by the car's report, which the relay may have held for a while.
        if moves(new), !(old.map(moves) ?? false) { driveBegan = status?.lastSeen ?? now() }
        if case .parkedFix(let fix) = new.location {
            armGeofence(at: fix.coordinate)
        }
        switch new.location {
        case .movingHidden:
            if departure == nil, let fix = old?.location.fix {
                departure = Departure(address: address, coordinate: fix.coordinate, at: now())
            }
        case .parkedFix, .staleGarageFix:
            departure = nil
        case .unknown:
            break
        }
    }

    private func clearWalkAwayReminder(from old: Snapshot?, to new: Snapshot) {
        guard Self.needsNoReminder(new) else { return }
        if let old, Self.needsNoReminder(old) { return }
        removeWalkAwayReminder()
    }

    /// A locked car needs no reminder, and one that drives gets a new one where it parks.
    private static func needsNoReminder(_ snapshot: Snapshot) -> Bool {
        snapshot.lockState == .locked || snapshot.vehicleState.isDriving
    }

    private func removeWalkAwayReminder() {
        enqueueNotification { await $0.removeWalkAwayReminder(before: .distantFuture) }
    }

    private func endReason(from old: VehicleState?, to new: VehicleState) -> RunEndReason {
        if userRequestedStop { return .stopped }
        // The car says "parked" for a few seconds after either of these, so its state alone would read as a normal stop.
        if reportedFault == .midRunStall { return .stalled }
        if reportedFault != nil, case .cranking = old { return .failedToStart }
        switch new {
        case .faultCooldown:
            if case .cranking = old { return .failedToStart }
            return .stalled
        case .drivingHidden:
            return .drivingWithKey
        default:
            if case .remoteRunning(let endsAt) = old, endsAt <= now().addingTimeInterval(5) { return .expired }
            return .stopped
        }
    }

    /// Starts or updates the Live Activity. An update identical to the last one is skipped,
    /// so periodic telemetry doesn't spam it.
    private func updateLive(_ state: RunActivityState, wasActive: Bool) {
        if wasActive {
            guard state != lastLiveState else { return }
            lastLiveState = state
            enqueueLive { await $0.update(state) }
        } else {
            lastLiveState = state
            enqueueLive { await $0.start(state) }
        }
    }

    private func enqueueLive(_ operation: @escaping @Sendable (any LiveActivityController) async -> Void) {
        let controller = liveActivity
        let previous = liveTask
        liveTask = Task {
            await previous?.value
            await operation(controller)
        }
    }

    private func enqueueNotification(_ operation: @escaping @Sendable (any NotificationPoster) async -> Void) {
        let poster = notifications
        let previous = notificationTask
        notificationTask = Task {
            await previous?.value
            await operation(poster)
        }
    }

    /// Waits for queued Live Activity, notification and geofence calls, the settings and a fuel reload. Tests use this.
    func drainSideEffects() async {
        await liveTask?.value
        await notificationTask?.value
        await geofenceArming?.value
        await settingsTask?.value
        await distance.reloadTask?.value
        await fuel.drain()
    }

    private func log(_ entry: ActivityEntry) {
        activityLog.append(entry)
        activity = activityLog.entries()
    }

    public func clearActivity() {
        activityLog.removeAll()
        activity = []
    }

    /// Looks up the address and weather where the car is parked. A moving car has no spot, so nothing is looked up for it.
    /// A new status, about once a minute, asks again for the same spot: the providers answer from their caches until the
    /// weather is old or a lookup has failed. The car's own reports don't, because they come too often.
    private func refreshLocationDetails(askingAgain: Bool = false) {
        guard let coordinate = snapshot?.location.fix?.coordinate else { return }
        if coordinate != resolvedCoordinate {
            resolvedCoordinate = coordinate
            address = nil
            addressLookupFailed = false
            // The weather stays until the lookup ends, or its button would go and come back at every new spot.
            detailsTask?.cancel()
        } else {
            // A preview keeps the address and weather it was given.
            guard askingAgain, detailsTask == nil, !previewApplied else { return }
        }
        let geocoder = geocoder
        let provider = weatherProvider
        detailsTask = Task {
            async let resolvedAddress = try? geocoder.address(for: coordinate)
            async let resolvedWeather = try? provider.current(at: coordinate)
            let (newAddress, newWeather) = await (resolvedAddress, resolvedWeather)
            guard !Task.isCancelled else { return }
            detailsTask = nil
            // The spot's address stays true. An old temperature doesn't.
            address = newAddress ?? address
            addressLookupFailed = address == nil
            weather = newWeather
        }
    }

    /// Waits for the address and weather lookups. Tests use this.
    func drainLocationDetails() async {
        await detailsTask?.value
    }

    // MARK: Preview support

    #if DEBUG
    /// Sets the observable state directly. Fixtures and the scenario player use this.
    public func applyPreview(
        status: DeviceStatus?,
        connection: ConnectionState,
        phase: CommandPhase = .idle,
        lastResult: CommandFeedback? = nil,
        lastFault: FaultCode? = nil,
        address: String? = nil,
        weather: WeatherSnapshot? = nil,
        activity: [ActivityEntry]? = nil,
        firmwareProgress: FirmwareProgress? = nil,
        completed: CompletedCommand? = nil,
        departure: Departure? = nil,
        cabinWarm: Bool = false,
        walkingMinutes: Int? = nil,
        runTotalMinutes: Double? = nil,
        firmwareOutcome: FirmwareOutcome? = nil,
        bleWindow: BleUpdateWindow? = nil,
        maintenance: Maintenance? = nil
    ) {
        previewApplied = true
        self.status = status
        fuel.runChanged(endsAt: remoteRunEnd)
        self.connection = connection
        self.phase = phase
        self.lastResult = lastResult
        self.lastFault = lastFault
        self.address = address
        addressLookupFailed = address == nil
        self.weather = weather
        self.firmwareProgress = firmwareProgress
        self.completed = completed
        self.departure = departure
        self.cabinWarm = cabinWarm
        self.walkingMinutes = walkingMinutes
        self.runTotalMinutes = runTotalMinutes
        self.firmwareOutcome = firmwareOutcome
        self.bleWindow = bleWindow
        self.maintenance = maintenance
        resolvedCoordinate = status?.latestSnapshot?.location.fix?.coordinate
        if let activity { self.activity = activity }
    }
    #endif
}

// MARK: - Fuel prices, settings and the walk-away reminder

extension VehicleStore {
    /// Shown in place of an empty price list. Waiting for the relay only makes sense when it couldn't be reached.
    public var emptyFuelPrices: String {
        let relayAnswered = fuel.hasLoaded && !fuel.pricesLoadFailed && !connection.isRelayBlocked
        return relayAnswered ? FuelPriceCopy.relayHasNoPrices : connection.setupAdvice ?? FuelPriceCopy.noPrices
    }

    /// Keeps `settings` on this phone, where every view shows them at once, and sends them to the relay. The geofence
    /// follows the walk-away setting.
    public func saveSettings(_ settings: AppSettings) {
        guard settings != appSettings else { return }
        keepSettings(settings)
        let previous = geofenceArming
        geofenceArming = Task {
            await previous?.value
            await syncGeofence()
        }
        syncSettings()
    }

    // MARK: Walking away

    private func armGeofence(at coordinate: Coordinate) {
        guard let geofence, appSettings.reminders.walkAwayUnlocked, coordinate != armedCoordinate else { return }
        armedCoordinate = coordinate
        let previous = geofenceArming
        geofenceArming = Task {
            await previous?.value
            await geofence.arm(around: coordinate, radiusM: Self.geofenceRadiusMetres)
        }
    }

    /// Arms or disarms the geofence to match the setting and the car's last parked fix.
    func syncGeofence() async {
        guard let geofence else { return }
        if appSettings.reminders.walkAwayUnlocked, let coordinate = snapshot?.location.fix?.coordinate {
            armedCoordinate = coordinate
            await geofence.arm(around: coordinate, radiusM: Self.geofenceRadiusMetres)
        } else if !appSettings.reminders.walkAwayUnlocked {
            armedCoordinate = nil
            await geofence.disarm()
        }
    }

    /// The circle around the parked car.
    public static let geofenceRadiusMetres = 100.0

    /// Listens for the user leaving the circle. The app calls this on every launch, because iOS launches it in the
    /// background, without any screen, to say so.
    public func watchGeofence() {
        guard let geofence, geofenceTask == nil else { return }
        let exits = geofence.exits()
        geofenceTask = Task { [weak self] in
            for await spot in exits {
                guard let self else { return }
                await self.handleWalkedAway(from: spot)
            }
        }
    }

    /// The relay's silent push: the car just parked. Finds out where, and starts watching for the user to walk away.
    public func carParked() async {
        let release = holdBackgroundTime("Remember where the car is parked")
        defer { release() }
        await refresh()
        await geofenceArming?.value
        // The app may have slept through the drive. A reminder left from the last parking would hide this one's. The push
        // can also come after the relay's reminder about this parking, and that one stays.
        if let earliestParking { await notifications.removeWalkAwayReminder(before: earliestParking) }
    }

    /// The car parked where it is now no earlier than this. The fix is dated as if the car sent the snapshot when the relay
    /// last heard from it. It can be older than that: a parked car mostly sends keepalives, without one.
    private var earliestParking: Date? {
        snapshot?.location.fix?.observedAt.addingTimeInterval(-Self.parkedSnapshotInterval)
    }

    /// How often a parked car sends a snapshot when nothing changes.
    private static let parkedSnapshotInterval: TimeInterval = 15 * 60

    /// The user left the circle around `spot`. Asks the relay for the latest status, then does what they chose in
    /// Settings, unless the car is somewhere else by now: then someone drove it, and the user didn't walk away from it.
    /// `force` reminds even when that is Off, for the DEBUG scenario.
    public func handleWalkedAway(from spot: Coordinate? = nil, force: Bool = false) async {
        let chosen = appSettings.reminders.walkAway
        let action: WalkAwayAction = force && chosen == .off ? .remind : chosen
        guard action != .off else { return }
        let release = holdBackgroundTime("Check the car is locked")
        defer { release() }
        let scope = cacheScope
        await refresh()
        // The setup changed meanwhile, and this is no longer the app's car.
        guard scope == cacheScope else { return }
        let unreachable = connection.isRelayBlocked ? DisabledReason.relay(connection).title : nil
        guard let snapshot else {
            // iOS just launched the app, and the status couldn't be loaded.
            if action == .lock, wasNotLocked { await notifications.post(notification: .autoLockFailed(reason: unreachable)) }
            return
        }
        if let spot {
            guard let fix = snapshot.location.fix, fix.coordinate.distance(to: spot) < Self.geofenceRadiusMetres else { return }
        }
        switch WalkAwayDecision.make(action, status: status, isReachable: !connection.isRelayBlocked, now: now()) {
        case .nothing:
            break
        case .remind:
            log(ActivityEntries.walkAwayReminder(isUnlocked: true, at: now()))
            await notifications.post(notification: .walkAwayUnlocked)
        case .remindToCheck:
            log(ActivityEntries.walkAwayReminder(isUnlocked: false, at: now()))
            await notifications.post(notification: .walkAwayLockUnknown)
        case .lock:
            await lockAfterWalkingAway()
        case .tellOpen(let doors):
            await notifications.post(notification: .autoLockOpen(doors))
        case .tellUnreachable:
            await notifications.post(notification: .autoLockFailed(reason: unreachable))
        }
    }

    /// By the last state saved. Not while the car was driving or running: the circle also reports leaving when the user
    /// drives off.
    private var wasNotLocked: Bool {
        guard let last = savedState?.load()?.state, last.isLoaded else { return false }
        return last.lockState != .locked && !last.vehicleState.isDriving && !last.isEngineActive(at: now())
    }

    private func lockAfterWalkingAway() async {
        // Already being locked, and that says for itself how it went.
        guard phase.kind != .lock else { return }
        let scope = cacheScope
        let sending = send(.lock)
        let end = await withTimeLimit(Self.autoLockTimeLimit, clock: clock) {
            await withTaskCancellationHandler { await sending.value } onCancel: { sending.cancel() }
        }
        // The setup changed meanwhile, and this is no longer the app's car.
        guard scope == cacheScope else { return }
        switch end {
        case .confirmed: await notifications.post(notification: .autoLocked)
        case .notSent(let reason): await notifications.post(notification: .autoLockFailed(reason: reason.title))
        case .failed(.timeoutUnknown): await notifications.post(notification: .autoLockFailed(reason: nil))
        case .failed(let result): await notifications.post(notification: .autoLockFailed(reason: result.message.title))
        // Never happens: Lock doesn't ask for Face ID.
        case .cancelled: break
        }
    }

    /// iOS gives a background launch about 30 seconds, and loading the status takes some of it.
    private static let autoLockTimeLimit: Duration = .seconds(18)
}
