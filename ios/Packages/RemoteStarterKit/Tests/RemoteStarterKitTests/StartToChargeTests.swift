import Foundation
import Testing
@testable import RemoteStarterKit

/// Start Car on the battery notification.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct StartToChargeTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func rig(
        _ change: (inout Snapshot) -> Void = { _ in }, faceID: AuthResult = .success
    ) -> (store: VehicleStore, service: StubVehicleService, authenticator: MockAuthenticator) {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        change(&snapshot)
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot))
        let authenticator = MockAuthenticator(result: faceID)
        return (.test(service: service, authenticator: authenticator, now: { [t0] in t0 }), service, authenticator)
    }

    // MARK: The start

    @Test func itAsksForFaceIDOnceAndRunsForThirtyMinutes() async {
        let (store, service, authenticator) = rig()
        var settings = store.appSettings
        settings.run = RunSettings(minutes: 10)
        store.saveSettings(settings)
        // iOS just launched the app, so nothing is known about the car yet.
        #expect(store.status == nil)
        await store.startToCharge().value
        #expect(await service.sent == [.start(runMinutes: 30)])
        #expect(authenticator.reasons.count == 1)
    }

    @Test func twoTapsAskAndStartOnce() async {
        let (store, service, authenticator) = rig()
        let first = store.startToCharge()
        let second = store.startToCharge()
        await first.value
        await second.value
        #expect(await service.sent.count == 1)
        #expect(authenticator.reasons.count == 1)
    }

    @Test func cancellingFaceIDSendsNothing() async {
        let (store, service, _) = rig(faceID: .cancelled)
        await store.startToCharge().value
        #expect(await service.sent.isEmpty)
        #expect(store.phase == .idle)
    }

    @Test("A car that can't start is not asked to", arguments: ["lockout", "driving", "fuel", "repair", "asleep"])
    func aBlockedStartSendsNothing(_ block: String) async {
        let (store, service, authenticator) = rig { snapshot in
            switch block {
            case "lockout": snapshot.startLockout = true
            case "driving": snapshot.vehicleState = .drivingHidden
            case "asleep": snapshot.vehicleState = .hibernating
            case "fuel": snapshot.fuel = FuelReading(percent: 9.5, observedAt: t0)
            default: snapshot.needsRepair = true
            }
        }
        await store.startToCharge().value
        #expect(await service.sent.isEmpty)
        #expect(authenticator.reasons.isEmpty)
    }

    @Test func withoutSignalNothingIsSentOrWaits() async {
        let (store, service, authenticator) = rig()
        await service.setStatus(.failure(.unreachable))
        await store.startToCharge().value
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0))))
        await store.refresh()
        #expect(await service.sent.isEmpty)
        #expect(authenticator.reasons.isEmpty)
        #expect(store.phase == .idle)
    }

    // MARK: The tap

    @Test("A tap starts the car once, within a minute", arguments: [(0, true), (60, true), (61, false), (-1, false)] as [(TimeInterval, Bool)])
    func aTapIsSoonForgotten(_ wait: TimeInterval, _ starts: Bool) {
        let appState = AppStateController(settings: InMemorySettingsPersistence())
        #expect(!appState.takeStart(now: t0))
        appState.askForStart(until: t0, now: t0)
        #expect(appState.takeStart(now: t0.addingTimeInterval(wait)) == starts)
        #expect(!appState.takeStart(now: t0), "each tap counts once")
    }

    @Test("A notification that is too old only opens the app", arguments: [
        (12.3, 24 * 3600, true), (12.3, 24 * 3600 + 1, false), (12.2, 24 * 3600, true),
        (12.199, 3600, true), (12.199, 3601, false), (nil, 24 * 3600, true),
    ] as [(Double?, TimeInterval, Bool)])
    func anOldNotificationStartsNothing(_ volts: Double?, _ age: TimeInterval, _ starts: Bool) {
        let appState = AppStateController(settings: InMemorySettingsPersistence())
        let lifetime = NotificationContentBuilder.startOfferLifetime(volts: volts)
        appState.askForStart(until: t0.addingTimeInterval(lifetime - age), now: t0)
        #expect(appState.takeStart(now: t0) == starts)
    }
}
