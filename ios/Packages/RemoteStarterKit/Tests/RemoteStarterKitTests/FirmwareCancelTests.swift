import Foundation
import Testing
@testable import RemoteStarterKit

/// Cancel on the Firmware screen: what the car is told, and when the app says the update was cancelled.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct FirmwareCancelTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let version = FirmwareVersion(1, 3, 0)

    private func manifest(_ version: FirmwareVersion) -> FirmwareManifest {
        FirmwareManifest(version: version, sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))
    }

    private func boot() async -> (VehicleStore, StubVehicleService) {
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0)))
        let store = VehicleStore.test(service: service, now: { [t0] in t0 })
        store.start()
        _ = await eventually { store.status != nil }
        return (store, service)
    }

    private func install(_ version: FirmwareVersion, with store: VehicleStore) async {
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest(version))
    }

    // MARK: After the car began

    @Test(arguments: [(RelayError.timeoutUnknown, CommandFeedback.timeoutUnknown.message), (.unreachable, HomeText.didntSend)])
    func aCancelTheCarNeverConfirmedKeepsTheProgress(_ error: RelayError, _ reason: Message) async {
        let (store, service) = await boot()
        await install(version, with: store)
        await service.setSendError(error)
        await store.abortFirmware()
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
        let screen = store.firmwareInstall(of: version)
        #expect(screen.footer == reason)
        #expect(screen.footerIsWarning)

        service.hub.yield(.firmware(.completed(version)))
        #expect(await eventually { store.firmwareOutcome == .updated(version) })
        #expect(store.firmwareVersion == version)
    }

    @Test func aRefusedCancelKeepsTheProgressAndCanBeTriedAgain() async {
        let (store, service) = await boot()
        await install(version, with: store)
        await service.setSendOutcome(.refused(.busy))
        await store.abortFirmware()
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
        #expect(store.firmwareInstall(of: version).footer == RefusalReason.busy.message(for: .otaAbort))
        #expect(store.canCancelFirmware)

        await service.setSendOutcome(.confirmed)
        await store.abortFirmware()
        #expect(await service.sent == [.otaBegin(manifest(version)), .otaAbort, .otaAbort])
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aRestartingCarCanNoLongerBeCancelled() async {
        let (store, service) = await boot()
        await install(version, with: store)
        #expect(store.canCancelFirmware)
        service.hub.yield(.firmware(.restarting))
        #expect(await eventually { store.firmwareProgress == .restarting })
        #expect(!store.canCancelFirmware)
    }

    @Test func anUpdateThatFinishesDuringTheCancelStaysFinished() async throws {
        let (store, service) = await boot()
        await install(version, with: store)
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let cancel = Task { await store.abortFirmware() }
        try #require(await eventually { await service.sent.last == .otaAbort })
        #expect(!store.canCancelFirmware)
        service.hub.yield(.firmware(.completed(version)))
        try #require(await eventually { store.firmwareOutcome == .updated(version) })
        gate.open()
        await cancel.value
        #expect(store.firmwareOutcome == .updated(version))
    }

    /// The car confirms every cancel, also one that comes after it has staged the image, and then restarts into it.
    @Test func anUpdateThatFinishesAfterAConfirmedCancelIsShown() async {
        let (store, service) = await boot()
        await install(version, with: store)
        await store.abortFirmware()
        #expect(store.firmwareOutcome == .cancelled)
        service.hub.yield(.firmware(.completed(version)))
        #expect(await eventually { store.firmwareOutcome == .updated(version) })
        #expect(store.firmwareVersion == version)
    }

    /// The update may have finished while the app couldn't hear it, and the car confirms the cancel all the same.
    @Test func aCancelConfirmedAfterTheConnectionWasLostClaimsNothing() async throws {
        let (store, service) = await boot()
        await install(version, with: store)
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let cancel = Task { await store.abortFirmware() }
        try #require(await eventually { await service.sent.last == .otaAbort })
        service.hub.yield(.liveConnectionLost)
        try #require(await eventually { store.firmwareOutcome == .unconfirmed })
        gate.open()
        await cancel.value
        #expect(store.firmwareOutcome == .unconfirmed)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aCancelConfirmedAfterTheLostUpdateWasDismissedClaimsNothing() async throws {
        let (store, service) = await boot()
        await install(version, with: store)
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let cancel = Task { await store.abortFirmware() }
        try #require(await eventually { await service.sent.last == .otaAbort })
        service.hub.yield(.liveConnectionLost)
        try #require(await eventually { store.firmwareOutcome == .unconfirmed })
        store.dismissFirmwareOutcome()
        gate.open()
        await cancel.value
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == nil)
    }

    @Test func progressAlreadyOnItsWayDoesNotBringACancelledUpdateBack() async {
        let (store, service) = await boot()
        await install(version, with: store)
        await store.abortFirmware()
        service.hub.yield(.firmware(.carDownloading(percent: 50)))
        service.hub.yield(.liveConnectionLost)
        service.hub.yield(.connection(.offline(lastSeen: t0)))
        #expect(await eventually { store.connection == .offline(lastSeen: t0) })
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    // MARK: While the file uploads

    @Test func aCancelDuringTheUploadStopsItAndTellsTheCarNothing() async throws {
        let (store, service) = await boot()
        let gate = AsyncGate()
        await service.setUploadGate(gate)
        let installing = Task { await install(version, with: store) }
        try #require(await eventually { await service.uploads.count == 1 })
        await store.abortFirmware()
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)

        gate.open()
        await installing.value
        #expect(await service.sent.isEmpty)
        #expect(await service.cancelledUploads == [manifest(version)])
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aCancelledUploadLeavesTheNextInstallAlone() async throws {
        let (store, service) = await boot()
        let gate = AsyncGate()
        await service.setUploadGate(gate)
        let first = Task { await install(version, with: store) }
        try #require(await eventually { await service.uploads.count == 1 })
        await store.abortFirmware()
        let next = FirmwareVersion(1, 4, 0)
        let second = Task { await install(next, with: store) }
        try #require(await eventually { await service.uploads.count == 2 })

        gate.open()
        await first.value
        await second.value
        #expect(await service.sent == [.otaBegin(manifest(next))])
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
    }

    // MARK: While the car is asked to begin

    /// Starts an install and cancels it while the car hasn't answered `OtaBegin` yet.
    private func cancelDuringBegin(_ store: VehicleStore, _ service: StubVehicleService) async throws {
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let installing = Task { await install(version, with: store) }
        try #require(await eventually { await service.sent.count == 1 })
        #expect(store.canCancelFirmware)
        await store.abortFirmware()
        #expect(!store.canCancelFirmware)
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .waitingForCar)
        gate.open()
        await installing.value
    }

    @Test func aCancelWhileTheCarIsAskedToBeginIsSentOnceItAnswers() async throws {
        let (store, service) = await boot()
        try await cancelDuringBegin(store, service)
        #expect(await service.sent == [.otaBegin(manifest(version)), .otaAbort])
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aCancelIsSentWhenTheCarMayHaveBegun() async throws {
        let (store, service) = await boot()
        await service.setSendError(.timeoutUnknown, for: .otaBegin)
        try await cancelDuringBegin(store, service)
        #expect(await service.sent == [.otaBegin(manifest(version)), .otaAbort])
        #expect(store.firmwareOutcome == .cancelled)
    }

    @Test func aCancelLeftUnansweredAfterAnUnansweredBeginCanBeTriedAgain() async throws {
        let (store, service) = await boot()
        await service.setSendError(.timeoutUnknown)
        try await cancelDuringBegin(store, service)
        #expect(await service.sent == [.otaBegin(manifest(version)), .otaAbort])
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .waitingForCar)
        #expect(store.firmwareInstall(of: version).footer == CommandFeedback.timeoutUnknown.message)
        #expect(store.canCancelFirmware)

        await service.setSendError(nil)
        await store.abortFirmware()
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aCancelThatCannotBeSentAfterAnUnansweredBeginCanBeTriedOnceTheRelayIsBack() async throws {
        let (store, service) = await boot()
        let gate = AsyncGate()
        await service.setSendGate(gate)
        await service.setSendError(.timeoutUnknown)
        let installing = Task { await install(version, with: store) }
        try #require(await eventually { await service.sent.count == 1 })
        await store.abortFirmware()
        service.hub.yield(.connection(.unreachable))
        try #require(await eventually { store.connection == .unreachable })
        gate.open()
        await installing.value
        #expect(await service.sent == [.otaBegin(manifest(version))])
        #expect(store.firmwareOutcome == nil)
        #expect(store.firmwareProgress == .waitingForCar)
        #expect(store.firmwareInstall(of: version).footer == HomeText.didntSend)
        #expect(!store.canCancelFirmware)

        await service.setSendError(nil)
        service.hub.yield(.connection(.connected))
        #expect(await eventually { store.canCancelFirmware })
        await store.abortFirmware()
        #expect(await service.sent == [.otaBegin(manifest(version)), .otaAbort])
        #expect(store.firmwareOutcome == .cancelled)
        #expect(store.firmwareProgress == nil)
    }

    @Test func aCancelIsNotSentWhenTheCarRefusedToBegin() async throws {
        let (store, service) = await boot()
        await service.setSendOutcome(.refused(.otaDowngradeRejected))
        try await cancelDuringBegin(store, service)
        #expect(await service.sent == [.otaBegin(manifest(version))])
        #expect(store.firmwareOutcome == .refused(.otaDowngradeRejected))

        // The next install isn't cancelled by it.
        await service.setSendOutcome(.confirmed)
        await install(version, with: store)
        #expect(await service.sent.count == 2)
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
    }
}
