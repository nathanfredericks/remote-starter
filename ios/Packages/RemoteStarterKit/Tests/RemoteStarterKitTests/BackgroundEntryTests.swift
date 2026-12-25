import Foundation
import Testing
@testable import RemoteStarterKit

/// What the store does when a button runs before the app's UI has loaded anything, and the Firmware screen after an install begins.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct BackgroundEntryTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func snapshot(_ state: VehicleState) -> Snapshot {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.vehicleState = state
        return snapshot
    }

    private func make(
        _ state: VehicleState = .parked
    ) -> (VehicleStore, StubVehicleService, RecordingLiveActivityController) {
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: t0, latestSnapshot: snapshot(state)))
        let live = RecordingLiveActivityController()
        let store = VehicleStore.test(service: service, liveActivity: live, now: { [t0] in t0 })
        return (store, service, live)
    }

    private func outside(_ store: VehicleStore) -> OutsideCommands {
        OutsideCommands(
            store: store, notifications: RecordingNotificationPoster(), phoneLock: { .unlocked },
            holdBackgroundTime: MockBackgroundTime.hold, now: { [t0] in t0 }
        )
    }

    private var running: VehicleState { .remoteRunning(endsAt: t0.addingTimeInterval(600)) }

    private let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))

    // MARK: Stop and Lock after a background launch

    @Test func stopLoadsTheStatusFirst() async {
        let (store, service, _) = make(running)
        #expect(store.status == nil)
        #expect(await outside(store).send(.stop, from: .liveActivity) == nil)
        #expect(await service.sent == [.stop])
    }

    /// The engine may be running, so "isn't running" would be a guess.
    @Test("Stop and more time say the status couldn't be loaded", arguments: [VehicleCommand.Kind.stop, .extendRun])
    func aStatusThatCannotBeLoadedIsTheReason(_ kind: VehicleCommand.Kind) async {
        let (store, service, _) = make(running)
        await service.setStatus(.failure(.unreachable))
        #expect(await outside(store).send(kind, from: .siri)?.reason == RelayError.unreachable.message)
        await service.setStatus(.success(DeviceStatus(online: true, lastSeen: t0)))
        #expect(await outside(store).send(kind, from: .siri)?.reason == DisabledReason.statusUnknown)
        #expect(await service.sent.isEmpty)
    }

    @Test func startDoesNotSayTheEngineRunsWhenTheRelayIsGone() async {
        let (store, service, _) = make(running)
        await store.refresh()
        await service.setStatus(.failure(.unreachable))
        await store.refresh()
        #expect(await outside(store).send(.start, from: .siri)?.reason == RelayError.unreachable.message)
        #expect(await service.sent.isEmpty)
    }

    @Test func aNotificationButtonLoadsTheStatusFirst() async {
        let (store, service, _) = make()
        await outside(store).send(.lock, from: .button)
        #expect(await service.sent == [.lock])
    }

    @Test func loadingTheStatusIsSkippedWhenOneIsThere() async {
        let (store, service, _) = make()
        await store.refresh()
        await service.setStatus(.failure(.unreachable))
        await outside(store).send(.lock, from: .button)
        #expect(await service.sent == [.lock])
        #expect(store.status != nil)
    }

    @Test func aPreviewKeepsItsStateWhenAButtonRunsFirst() async {
        let (store, service, _) = make(running)
        store.applyPreview(status: nil, connection: .loading)
        await store.loadStatusIfNeeded()
        #expect(store.status == nil)
        #expect(await service.sent.isEmpty)
    }

    // MARK: Live Activity left over from an earlier launch

    @Test func aFirstSnapshotWithNoRunEndsALeftoverActivity() async {
        let (store, _, live) = make()
        await store.refresh()
        await store.drainSideEffects()
        #expect(await live.calls == [.endLeftovers])
    }

    @Test func aLaterSnapshotWithNoRunDoesNotEndAnythingAgain() async {
        let (store, _, live) = make()
        await store.refresh()
        await store.refresh()
        await store.drainSideEffects()
        #expect(await live.calls == [.endLeftovers])
    }

    @Test func aFirstSnapshotWithARunKeepsTheActivity() async {
        let (store, _, live) = make(running)
        await store.refresh()
        await store.drainSideEffects()
        let calls = await live.calls
        #expect(!calls.contains(.endLeftovers))
        #expect(calls.count == 1)
    }

    /// iOS refuses a new Live Activity while the app is closed, so opening the app is the next chance.
    @Test func openingTheAppSendsAnUnchangedRunOnceMore() async {
        let (store, _, live) = make(running)
        await store.refresh()
        await store.refresh()
        await store.drainSideEffects()
        guard case .start(let state)? = await live.calls.last else {
            Issue.record("not sent to the Lock Screen")
            return
        }
        #expect(await live.calls == [.start(state)])
        await store.becameActive()
        await store.refresh()
        await store.drainSideEffects()
        #expect(await live.calls == [.start(state), .update(state)])
    }

    // MARK: Firmware install

    @Test func aConfirmedBeginMovesTheScreenToTheCarDownload() async {
        let (store, service, _) = make()
        await store.refresh()
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest)
        #expect(await service.sent == [.otaBegin(manifest)])
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareInstall(of: manifest.version).stage == .downloading(percent: nil))
    }

    @Test func anyRefusalEndsTheProgressWithItsOwnReason() async {
        let (store, service, _) = make()
        await store.refresh()
        await service.setSendOutcome(.refused(.faultLatched))
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest)
        #expect(store.firmwareProgress == nil)
        #expect(store.firmwareOutcome?.message == RefusalReason.faultLatched.message)
    }

    @Test func anInstallTheAppCanNoLongerSendSaysWhy() async throws {
        let (store, service, _) = make()
        await store.refresh()
        let (upload, lock) = (AsyncGate(), AsyncGate())
        await service.setUploadGate(upload)
        await service.setSendGate(lock)
        let installing = Task { await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest) }
        try #require(await eventually { await service.uploads.count == 1 })
        let locking = store.perform(.lock)
        upload.open()
        await installing.value
        #expect(store.firmwareProgress == nil)
        #expect(store.firmwareOutcome?.message == DisabledReason.busy)
        lock.open()
        await locking.value
    }

    @Test func aFaultOnBeginEndsTheProgress() async {
        let (store, service, _) = make()
        await store.refresh()
        await service.setSendOutcome(.faultAborted(.otaVerifyFailed))
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest)
        #expect(store.firmwareProgress == nil)
        #expect(store.firmwareOutcome == .notInstalled)
    }
}
