import Foundation
import Testing
@testable import RemoteStarterKit

/// Every state the car can be reached in: the fob presses lock, unlock and panic are all offered.
private let reachableFixtures: [PreviewFixture] = [
    .parkedLocked, .parkedUnlocked, .parkedLockUnknown, .starting, .running, .runningWarm, .runAtLimit, .drivingHidden,
    .cooldown, .lowBatteryLockout, .needsRepair, .towed, .offline, .staleGarageFix, .unknownLocation,
    .fuelTooLow, .batteryLow, .batteryCritical, .doorsOpen,
]

@MainActor
struct AvailabilityTests {
    private func availability(_ fixture: PreviewFixture, _ kind: VehicleCommand.Kind) -> Availability {
        PreviewStore.make(fixture).availability(for: kind)
    }

    @Test("Parked car offers start, lock, unlock, trunk and Panic", arguments: [PreviewFixture.parkedLocked, .parkedUnlocked, .parkedLockUnknown])
    func parked(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        for kind in [VehicleCommand.Kind.start, .lock, .unlock, .trunkRelease, .panicPress] {
            #expect(store.availability(for: kind) == .available, "\(kind)")
        }
        #expect(store.availability(for: .stop) == .hidden)
    }

    @Test("Stop replaces Start while cranking or running", arguments: [PreviewFixture.starting, .running])
    func engineActive(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        #expect(store.availability(for: .stop) == .available)
        #expect(store.availability(for: .start) == .hidden)
        #expect(store.availability(for: .lock) == .available)
    }

    @Test("Panic is offered in every reachable state and always sends a panic press", arguments: reachableFixtures)
    func panicIsAlwaysOffered(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        #expect(store.availability(for: .panicPress) == .available, "\(fixture.name)")
        let fob = store.home.fob.first { $0.control == .horn }
        #expect(fob?.availability == .available, "\(fixture.name)")
        #expect(fob?.command == .panicPress)
        #expect(fob?.title == "Panic")
    }

    @Test("Lock and unlock are offered in every reachable state, a run included", arguments: reachableFixtures)
    func locksAreAlwaysOffered(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        #expect(store.availability(for: .lock) == .available, "\(fixture.name)")
        #expect(store.availability(for: .unlock) == .available, "\(fixture.name)")
    }

    @Test("The trunk is disabled whenever the engine is on or a start is under way", arguments: [PreviewFixture.starting, .running, .runningWarm, .runAtLimit, .drivingHidden, .towed])
    func trunkNeedsTheEngineOff(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        #expect(store.availability(for: .trunkRelease).disabledReason == RefusalReason.notParked.message(for: .trunkRelease), "\(fixture.name)")
        let fob = store.home.fob.first { $0.control == .trunk }
        #expect(fob?.availability != .available, "\(fixture.name)")
    }

    @Test("The trunk is offered when parked with the engine off", arguments: [PreviewFixture.parkedLocked, .parkedUnlocked, .lowBatteryLockout, .cooldown, .staleGarageFix, .offline])
    func trunkWhenParked(_ fixture: PreviewFixture) {
        #expect(availability(fixture, .trunkRelease) == .available, "\(fixture.name)")
    }

    @Test func drivingHidesStartAndStopButNotTheFob() {
        let store = PreviewStore.make(.drivingHidden)
        for kind in [VehicleCommand.Kind.start, .stop] {
            #expect(store.availability(for: kind) == .hidden, "\(kind)")
        }
        #expect(store.availability(for: .trunkRelease).disabledReason != nil)
        #expect(store.availability(for: .panicPress) == .available)
        #expect(store.availability(for: .lock) == .available)
        #expect(store.availability(for: .unlock) == .available)
    }

    @Test func cooldownDisablesStartWithTheFaultAsReason() {
        let store = PreviewStore.make(.cooldown)
        let reason = store.availability(for: .start).disabledReason
        #expect(reason?.title == "Start is paused.")
        #expect(reason?.detail == FaultCode.crankFailedNoRpm.message.title)
        #expect(store.availability(for: .lock) == .available)
    }

    @Test func lockoutDisablesStartButNotLocks() {
        let store = PreviewStore.make(.lowBatteryLockout)
        #expect(store.availability(for: .start).disabledReason == DisabledReason.startLocked)
        #expect(store.availability(for: .lock) == .available)
        #expect(store.availability(for: .unlock) == .available)
    }

    @Test func hibernatingDisablesEverything() {
        let store = PreviewStore.make(.hibernating)
        for kind in [VehicleCommand.Kind.start, .lock, .unlock, .trunkRelease, .panicPress] {
            #expect(store.availability(for: kind).disabledReason == DisabledReason.hibernating, "\(kind)")
        }
    }

    @Test func anOfflineCarCanStillBeTried() {
        let store = PreviewStore.make(.offline)
        for kind in [VehicleCommand.Kind.start, .lock, .unlock, .trunkRelease, .panicPress] {
            #expect(store.availability(for: kind) == .available, "\(kind)")
        }
    }

    @Test("No relay connection disables every control", arguments: [PreviewFixture.unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration])
    func relayBlocked(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        for kind in [VehicleCommand.Kind.start, .lock, .unlock, .trunkRelease, .panicPress, .requestStatus] {
            #expect(store.availability(for: kind).disabledReason != nil, "\(kind)")
        }
    }

    @Test("Other commands are disabled while one is in flight", arguments: [PreviewFixture.authenticating, .sending, .waitingForCar])
    func busy(_ fixture: PreviewFixture) {
        let store = PreviewStore.make(fixture)
        #expect(store.availability(for: .lock).disabledReason == DisabledReason.busy)
        #expect(store.availability(for: .start).disabledReason == DisabledReason.busy)
    }

    @Test func firmwareInstallNeedsParkedAndHealthyBattery() {
        #expect(availability(.parkedLocked, .otaBegin) == .available)
        #expect(availability(.running, .otaBegin).disabledReason == DisabledReason.otaUnsafe)
        #expect(availability(.batteryLow, .otaBegin).disabledReason == DisabledReason.otaUnsafe)
    }

    @Test func everyFixtureBuilds() {
        for fixture in PreviewFixture.allCases {
            let store = PreviewStore.make(fixture)
            #expect(store.status != nil || fixture == .unreachable || fixture == .checking, "\(fixture.name)")
        }
        #expect(Set(PreviewFixture.allCases.map(\.name)).count == PreviewFixture.allCases.count)
    }
}
