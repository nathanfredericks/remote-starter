import Foundation
import Testing
@testable import RemoteStarterKit

/// A command whose answer never comes, while the car's own news shows what became of it.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct UnansweredCommandTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func snapshot(_ lock: LockState = .locked, _ state: VehicleState = .parked) -> Snapshot {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.lockState = lock
        snapshot.vehicleState = state
        return snapshot
    }

    private func status(_ snapshot: Snapshot) -> DeviceStatus {
        DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot)
    }

    /// A store that has loaded `snapshot`. Every command it sends goes unanswered.
    private func boot(_ snapshot: Snapshot) async -> (VehicleStore, StubVehicleService) {
        let service = StubVehicleService(status: status(snapshot))
        await service.setSendError(.timeoutUnknown)
        let store = VehicleStore.test(service: service, now: { [t0] in t0 })
        store.start()
        _ = await eventually { store.status != nil }
        return (store, service)
    }

    @Test("The message goes away once the car shows it was done", arguments: [VehicleCommand.start(), .stop, .lock, .unlock])
    func newsAfterTheTimeoutClearsTheMessage(_ command: VehicleCommand) async {
        let running = VehicleState.remoteRunning(endsAt: t0.addingTimeInterval(600))
        let car: (before: Snapshot, after: Snapshot) = switch command.kind {
        case .start: (snapshot(), snapshot(.locked, .cranking))
        case .stop: (snapshot(.locked, running), snapshot())
        case .lock: (snapshot(.unlocked), snapshot(.locked))
        default: (snapshot(.locked), snapshot(.unlocked))
        }
        let (store, service) = await boot(car.before)
        await store.perform(command).value
        #expect(store.lastResult == .timeoutUnknown)
        service.hub.yield(.telemetry(car.after))
        #expect(await eventually { store.snapshot == car.after })
        #expect(store.lastResult == nil)
    }

    /// Sends Lock to an unlocked car, delivers `news` while the answer is still awaited, and then lets the time run out.
    private func lock(with news: [Snapshot]) async -> (VehicleStore, CommandEnd) {
        let (store, service) = await boot(snapshot(.unlocked))
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let locking = store.performAuthenticated(.lock)
        #expect(await eventually { await service.sent == [.lock] })
        for snapshot in news {
            service.hub.yield(.telemetry(snapshot))
            #expect(await eventually { store.snapshot == snapshot })
        }
        gate.open()
        return (store, await locking.value)
    }

    @Test func newsBeforeTheTimeoutIsTheAnswer() async {
        let (store, end) = await lock(with: [snapshot(.locked)])
        #expect(end == .confirmed)
        #expect(store.lastResult == nil)
        #expect(store.feedback?.kind == .confirmed(.lock))
        #expect(store.activity.map(\.kind) == [.locked])
    }

    @Test func aCarUnlockedAgainIsNotCalledLocked() async {
        let (store, end) = await lock(with: [snapshot(.locked), snapshot(.unlocked)])
        #expect(end == .failed(.timeoutUnknown))
        #expect(store.lastResult == .timeoutUnknown)
    }

    /// The relay can hold an old snapshot although it heard from the car just now.
    @Test("A status only counts when the lock changed", arguments: [LockState.unlocked, .locked])
    func aStatusThatSaysTheSameProvesNothing(_ before: LockState) async {
        let (store, service) = await boot(snapshot(before))
        await store.perform(VehicleCommand.lock).value
        await service.setStatus(.success(status(snapshot(.locked))))
        await store.refresh()
        let expected: CommandFeedback? = before == .locked ? .timeoutUnknown : nil
        #expect(store.lastResult == expected)
    }
}
