#if DEBUG
import Foundation
import Observation

/// Plays a scenario script against the mock car and the app's `VehicleStore`.
///
/// The player resets the mock and the store to a clean parked car before every run, performs user
/// commands through the store (Face ID, in-flight states, haptics) and applies external events to the mock.
/// The time scale divides every wait and every timer inside `MockVehicleService`.
@Observable
@MainActor
public final class ScenarioPlayer {
    public enum State: Sendable, Hashable {
        case idle, playing, paused, finished
    }

    /// The speeds the DEBUG picker offers.
    public static let timeScales: [Double] = [1, 10, 60]

    public let scenarios: [Scenario]

    public private(set) var current: Scenario?
    public private(set) var state: State = .idle
    /// The step being run, counting from zero. Equals the step count once finished.
    public private(set) var stepIndex = 0
    public private(set) var caption: String?
    /// Expectations that did not hold and waits that timed out in the current or last run.
    public private(set) var failures: [String] = []

    public var timeScale: Double {
        didSet {
            let scale = timeScale
            let service = service
            Task { await service.setTimeScale(scale) }
        }
    }

    @ObservationIgnored private let service: MockVehicleService
    @ObservationIgnored private let store: VehicleStore
    @ObservationIgnored private let clock: any Clock<Duration>
    @ObservationIgnored private let makeBaseSnapshot: @Sendable () -> Snapshot
    @ObservationIgnored private var chain: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var inFlight: Task<Void, Never>?

    /// - Parameters:
    ///   - service: The same `MockVehicleService` the store was built with.
    ///   - store: The app's store.
    public init(
        service: MockVehicleService,
        store: VehicleStore,
        scenarios: [Scenario] = Scenarios.all,
        timeScale: Double = 10,
        clock: any Clock<Duration> = ContinuousClock(),
        baseSnapshot: @escaping @Sendable () -> Snapshot = { PreviewFixtures.baseSnapshot() }
    ) {
        self.service = service
        self.store = store
        self.scenarios = scenarios
        self.timeScale = timeScale
        self.clock = clock
        self.makeBaseSnapshot = baseSnapshot
    }

    // MARK: Derived

    public var isActive: Bool { state == .playing || state == .paused }
    public var stepCount: Int { current?.steps.count ?? 0 }

    /// 0 through 1.
    public var progress: Double {
        guard stepCount > 0 else { return 0 }
        return Double(min(stepIndex, stepCount)) / Double(stepCount)
    }

    // MARK: Controls

    /// Resets the car and plays `scenario` from its first step. Replaces any run in progress.
    public func play(_ scenario: Scenario) {
        generation += 1
        let run = generation
        let previous = chain
        previous?.cancel()
        current = scenario
        state = .playing
        stepIndex = 0
        caption = nil
        failures = []
        chain = Task { [weak self] in
            await previous?.value
            guard let self, run == self.generation else { return }
            await self.execute(scenario, run: run)
        }
    }

    public func pause() {
        guard state == .playing else { return }
        state = .paused
        let service = service
        Task { await service.setPaused(true) }
    }

    public func resume() {
        guard state == .paused else { return }
        state = .playing
        let service = service
        Task { await service.setPaused(false) }
    }

    /// Stops the script and puts the car back to a clean parked state.
    public func stop() {
        generation += 1
        let run = generation
        let previous = chain
        previous?.cancel()
        current = nil
        state = .idle
        stepIndex = 0
        caption = nil
        chain = Task { [weak self] in
            await previous?.value
            guard let self, run == self.generation else { return }
            await self.resetCar()
        }
    }

    /// Plays the current scenario again from the start.
    public func restart() {
        guard let scenario = current else { return }
        play(scenario)
    }

    /// Returns when the current run, or stop, has finished. Tests use this.
    public func waitUntilSettled() async {
        await chain?.value
    }

    // MARK: Running

    private func execute(_ scenario: Scenario, run: Int) async {
        await resetCar()
        for (index, step) in scenario.steps.enumerated() {
            guard !Task.isCancelled, run == generation else { return }
            stepIndex = index
            do {
                try await perform(step)
            } catch {
                return
            }
        }
        guard !Task.isCancelled, run == generation else { return }
        stepIndex = scenario.steps.count
        state = .finished
    }

    private func perform(_ step: ScenarioStep) async throws {
        switch step {
        case .wait(let seconds):
            try await sleep(virtual: seconds)
        case .waitUntil(let condition, let timeout):
            var elapsed = 0.0
            while !condition.evaluate(store) {
                if elapsed >= timeout {
                    failures.append("Timed out waiting until \(condition.description).")
                    return
                }
                let slice = 0.002 * timeScale
                try await sleep(virtual: slice)
                elapsed += slice
            }
        case .userCommand(let command):
            let task = store.perform(command)
            inFlight = task
            await task.value
        case .userAction(let action):
            let task = store.perform(action)
            inFlight = task
            await task.value
        case .installFirmware(let manifest):
            await store.installFirmware(data: Data(repeating: 0, count: 16), manifest: manifest)
        case .external(let event):
            await apply(event)
        case .expect(let condition):
            for _ in 0..<40 {
                if condition.evaluate(store) { return }
                try await clock.sleep(for: .milliseconds(5))
            }
            failures.append("Expected \(condition.description).")
        case .annotate(let text):
            caption = text
        }
    }

    /// Sleeps for virtual seconds in short slices, so pause and time scale changes take effect at once.
    private func sleep(virtual seconds: Double) async throws {
        var remaining = seconds
        while remaining > 0 {
            try Task.checkCancellation()
            if state == .paused {
                try await clock.sleep(for: .milliseconds(50))
                continue
            }
            let scale = timeScale
            let slice = min(remaining, 0.05 * scale)
            try await clock.sleep(for: .seconds(slice / scale))
            remaining -= slice
        }
    }

    private func apply(_ event: ExternalEvent) async {
        switch event {
        case .keyTakeover: await service.simulateKeyTakeover()
        case .brake(let withKey): await service.simulateBrake(withKey: withKey)
        case .botchedTakeover: await service.simulateBotchedTakeover()
        case .stall: await service.simulateStall()
        case .driveAway: await service.simulateDrive()
        case .park(let coordinate): await service.simulatePark(at: coordinate)
        case .gpsLost: await service.simulateGPSLoss()
        case .connectionLost: await service.setConnection(.offline(lastSeen: Date()))
        case .connectionRestored: await service.setConnection(.connected)
        case .alert(let alert): await service.emit(alert: alert)
        case .battery(let volts): await service.simulateBattery(volts: volts)
        case .hibernation: await service.simulateHibernation()
        case .keyStartRecovery: await service.simulateKeyStartRecovery()
        case .historyGap(let gap): await service.setHistoryGap(gap)
        case .doors(let doors): await service.modifySnapshot { $0.doors = doors }
        case .fuel(let percent): await service.simulateFuel(percent: percent)
        case .walkAway:
            await store.handleWalkedAway(force: true)
        case .timeoutUnknown(let enabled): await service.setTimeoutUnknown(enabled)
        case .refusal(let reason): await service.setRefusalOverride(reason)
        case .fault(let fault): await service.setFaultOverride(fault)
        case .crank(let behaviour): await service.setCrankBehaviour(behaviour)
        case .ota(let behaviour): await service.setOtaBehaviour(behaviour)
        }
    }

    // MARK: Reset

    /// Puts the mock and the store in a clean, connected, parked car.
    private func resetCar() async {
        await inFlight?.value
        inFlight = nil
        let base = makeBaseSnapshot()
        await service.resetScripting(snapshot: base)
        await service.setTimeScale(timeScale)
        // Let the store consume the reset events, so no stale event lands after the reset.
        for _ in 0..<200 where store.snapshot != base {
            try? await clock.sleep(for: .milliseconds(1))
        }
        let version = await service.installedVersion()
        store.applyPreview(
            status: DeviceStatus(online: true, lastSeen: Date(), latestSnapshot: base, firmwareVersion: version),
            connection: .connected,
            address: base.location.fix == nil ? nil : PreviewFixtures.address,
            weather: base.location.fix == nil ? nil : MockWeatherProvider.snowy
        )
    }
}
#endif
