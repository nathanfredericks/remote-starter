import Foundation
import Testing
@testable import RemoteStarterKit

private let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 4, sha256: Data(count: 32), signature: Data(count: 64))

/// The Firmware screen shows how its own commands ended. Home says nothing about them.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct FirmwareResultTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func boot(auth: AuthResult = .success) async -> (VehicleStore, StubVehicleService) {
        let service = StubVehicleService(status: DeviceStatus(online: true, lastSeen: t0, latestSnapshot: PreviewFixtures.baseSnapshot(now: t0)))
        let store = VehicleStore.test(service: service, authenticator: MockAuthenticator(result: auth), now: { [t0] in t0 })
        store.start()
        _ = await eventually { store.status != nil }
        return (store, service)
    }

    @Test("Home doesn't show that one failed, and nothing sends it again", arguments: [VehicleCommand.otaBegin(manifest), .otaAbort, .enableBleOta])
    func homeSaysNothing(_ command: VehicleCommand) async {
        let (store, service) = await boot()
        await service.setSendError(.timeoutUnknown)
        await store.perform(command).value
        #expect(store.lastResult == nil)
        #expect(store.feedback == nil)
        #expect(!store.home.rows.contains { $0.kind == .result })
        await store.perform(.retry).value
        #expect(await service.sent == [command])
    }

    @Test("Home's haptics stay out of one that worked", arguments: [VehicleCommand.otaBegin(manifest), .otaAbort, .enableBleOta])
    func homePlaysNothing(_ command: VehicleCommand) async {
        let (store, service) = await boot()
        await store.perform(command).value
        #expect(await service.sent == [command])
        #expect(store.feedback == nil)
    }

    @Test("An update whose end may have been missed isn't left going", arguments: [
        (FirmwareProgress.completed(manifest.version), FirmwareOutcome.updated(manifest.version)),
        (.rolledBack(to: nil), .rolledBack(to: nil)), (.notInstalled, .notInstalled),
    ])
    func aLostConnectionDuringTheDownloadIsUnconfirmed(_ end: FirmwareProgress, _ outcome: FirmwareOutcome) async {
        let (store, service) = await boot()
        await store.installFirmware(data: Data([1, 2, 3, 4]), manifest: manifest)
        #expect(store.firmwareProgress == .carDownloading(percent: nil))
        service.hub.yield(.liveConnectionLost)
        #expect(await eventually { store.firmwareOutcome == .unconfirmed })
        #expect(store.firmwareProgress == nil)
        #expect(store.firmwareInstall(of: manifest.version).canInstall)

        // The app does hear how it ended after all.
        service.hub.yield(.firmware(end))
        #expect(await eventually { store.firmwareOutcome == outcome })
    }

    @Test("Why the Bluetooth window didn't open", arguments: [
        (RelayError.timeoutUnknown, CommandFeedback.timeoutUnknown.message),
        (.unreachable, HomeText.didntSend),
        (.rejected, RelayError.rejected.message),
    ])
    func aWindowThatDidNotOpenSaysWhy(_ error: RelayError, _ reason: Message) async {
        let (store, service) = await boot()
        await service.setSendError(error)
        await store.enableBleUpdate().value
        #expect(store.bleWindow == nil)
        #expect(store.bleFailure == reason)

        await store.refresh()
        await service.setSendError(nil)
        await store.enableBleUpdate().value
        #expect(store.bleWindow != nil)
        #expect(store.bleFailure == nil)
    }

    @Test("The screen's own command is no reason under a dimmed button", arguments: [VehicleCommand.enableBleOta, .otaBegin(manifest), .otaAbort])
    func itsOwnCommandIsNoReason(_ command: VehicleCommand) async throws {
        let (store, service) = await boot()
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let sending = store.perform(command)
        try #require(await eventually { await service.sent == [command] })
        #expect(!store.availability(for: .enableBleOta).isAvailable)
        #expect(store.bleReason == nil)
        let install = store.firmwareInstall(of: manifest.version)
        #expect(!install.canInstall)
        #expect(install.footer == nil)

        // Losing the relay meanwhile still is one.
        service.hub.yield(.connection(.unreachable))
        try #require(await eventually { store.connection == .unreachable })
        #expect(store.bleReason == DisabledReason.relay(.unreachable))
        #expect(store.firmwareInstall(of: manifest.version).footer == DisabledReason.relay(.unreachable))
        gate.open()
        await sending.value
    }

    @Test func aCommandFromHomeIsAReason() async throws {
        let (store, service) = await boot()
        let gate = AsyncGate()
        await service.setSendGate(gate)
        let sending = store.perform(VehicleCommand.lock)
        try #require(await eventually { await service.sent == [.lock] })
        #expect(store.bleReason == DisabledReason.busy)
        #expect(store.firmwareInstall(of: manifest.version).footer == DisabledReason.busy)
        gate.open()
        await sending.value
    }

    @Test func aFailedFaceIDSaysWhyTheWindowStaysClosed() async {
        let (store, service) = await boot(auth: .failed)
        await store.enableBleUpdate().value
        #expect(await service.sent.isEmpty)
        #expect(store.bleFailure == CommandFeedback.authenticationFailed.message)
        #expect(!store.home.rows.contains { $0.kind == .result })
    }
}
