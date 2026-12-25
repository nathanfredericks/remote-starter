import CryptoKit
import Foundation
import Testing
@testable import RemoteStarterKit

// MARK: - Maintenance

@Suite(.timeLimit(.minutes(1)))
struct MaintenanceTests {
    @Test func neverLoggedHasNoCountdown() {
        let p = MaintenancePresentation.make(Maintenance(lastOilChangeKm: nil), odometerKm: 48_213)
        #expect(p.status == .neverLogged)
        #expect(p.kmUntilNext == nil)
        #expect(p.fraction == 0)
    }

    @Test func odometerUnknownKeepsTheRecord() {
        let p = MaintenancePresentation.make(Maintenance(lastOilChangeKm: 44_000), odometerKm: nil)
        #expect(p.status == .odometerUnknown)
        #expect(p.lastOilChangeKm == 44_000)
        #expect(p.kmUntilNext == nil)
    }

    @Test func normalCountsDown() {
        let p = MaintenancePresentation.make(Maintenance(lastOilChangeKm: 44_000), odometerKm: 48_213)
        #expect(p.status == .ok)
        #expect(p.kmSinceChange == 4_213)
        #expect(p.kmUntilNext == 3_787)
        #expect(abs(p.fraction - 4_213.0 / 8_000.0) < 0.0001)
        #expect(!p.isWarning)
    }

    @Test func dueSoonWithinATenthOfTheInterval() {
        // 800 km is a tenth of 8,000 km.
        #expect(MaintenancePresentation.make(Maintenance(lastOilChangeKm: 40_000), odometerKm: 47_200).status == .dueSoon)
        #expect(MaintenancePresentation.make(Maintenance(lastOilChangeKm: 40_000), odometerKm: 47_199).status == .ok)
        #expect(MaintenancePresentation.make(Maintenance(lastOilChangeKm: 40_900), odometerKm: 48_213).kmUntilNext == 687)
    }

    @Test func dueNowAtTheIntervalAndOverdueBeyond() {
        let due = MaintenancePresentation.make(Maintenance(lastOilChangeKm: 40_213), odometerKm: 48_213)
        #expect(due.status == .overdue)
        #expect(due.kmUntilNext == 0)
        #expect(ServiceCopy.status(for: due)?.title == "Due now")
        let over = MaintenancePresentation.make(Maintenance(lastOilChangeKm: 39_000), odometerKm: 48_213)
        #expect(over.kmUntilNext == -1_213)
        #expect(over.fraction == 1)
        #expect(over.isWarning)
        #expect(ServiceCopy.status(for: over)?.title.hasPrefix("Overdue by") == true)
    }

    @Test func odometerBelowTheLastChangeDoesNotGoNegative() {
        let p = MaintenancePresentation.make(Maintenance(lastOilChangeKm: 50_000), odometerKm: 48_000)
        #expect(p.kmSinceChange == 0)
        #expect(p.status == .ok)
    }

    @Test func draftValidation() {
        #expect(OilChangeDraft(odometerKm: 48_213).isValid)
        #expect(OilChangeDraft(odometerKm: 48_213, intervalKm: 10_000).isValid)
        #expect(!OilChangeDraft(odometerKm: nil).isValid)
        #expect(!OilChangeDraft(odometerKm: -1).isValid)
        #expect(!OilChangeDraft(odometerKm: 48_213, intervalKm: 0).isValid)
    }

    @MainActor
    @Test func loggingAnOilChangeUpdatesTheStore() async {
        let h = Harness()
        await h.boot()
        await h.store.loadMaintenance()
        #expect(h.store.maintenance == Maintenance(lastOilChangeKm: 44_000))
        #expect(await h.store.logOilChange(OilChangeDraft(odometerKm: 48_213, intervalKm: 10_000)) == nil)
        #expect(h.store.maintenance == Maintenance(lastOilChangeKm: 48_213, oilIntervalKm: 10_000))
        #expect(h.store.maintenancePresentation?.status == .ok)
        // A nil interval keeps the current one.
        _ = await h.store.logOilChange(OilChangeDraft(odometerKm: 50_000))
        #expect(h.store.maintenance?.oilIntervalKm == 10_000)
        #expect(await h.store.logOilChange(OilChangeDraft(odometerKm: nil)) == .rejected)
    }
}

// MARK: - Firmware

@Suite(.timeLimit(.minutes(1)))
struct FirmwareTests {
    @Test func installIsDisabledWithoutAFileAndSaysWhy() {
        let state = FirmwareInstall.make(availability: .available, chosen: nil, progress: nil)
        #expect(!state.canInstall)
        #expect(state.footer?.title == "Choose a signed firmware file to install.")
    }

    @Test func installIsReadyWithAFile() {
        let state = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: nil)
        #expect(state.canInstall)
        #expect(state.footer == nil)
    }

    @Test("Install is dimmed for a version the car already has, or an older one", arguments: [
        (FirmwareVersion(1, 3, 0), false), (FirmwareVersion(1, 2, 9), false), (FirmwareVersion(1, 3, 1), true),
    ])
    func onlyANewerVersionCanBeInstalled(_ chosen: FirmwareVersion, _ allowed: Bool) {
        let state = FirmwareInstall.make(availability: .available, chosen: chosen, installed: FirmwareVersion(1, 3, 0), progress: nil)
        #expect(state.canInstall == allowed)
        #expect(state.footer?.title == (allowed ? nil : "This version isn’t newer than the one installed."))
        #expect(!state.footerIsWarning)
        // The relay doesn't say what the car runs until an update has finished.
        #expect(FirmwareInstall.make(availability: .available, chosen: chosen, installed: nil, progress: nil).canInstall)
    }

    @Test func blockedWhenNotParkedOrBatteryLow() {
        var running = PreviewFixtures.baseSnapshot()
        running.vehicleState = .remoteRunning(endsAt: .now.addingTimeInterval(600))
        var weak = PreviewFixtures.baseSnapshot()
        weak.batteryVolts = 12.19
        var edge = PreviewFixtures.baseSnapshot()
        edge.batteryVolts = 12.2
        for (snapshot, allowed) in [(running, false), (weak, false), (edge, true), (PreviewFixtures.baseSnapshot(), true)] {
            let availability = VehicleAvailability.evaluate(.otaBegin, snapshot: snapshot, connection: .connected, phase: .idle, lastFault: nil)
            let state = FirmwareInstall.make(availability: availability, chosen: FirmwareVersion(1, 3, 0), progress: nil)
            #expect(state.canInstall == allowed)
            if !allowed { #expect(state.footer?.title == "Park the car with a healthy battery first.") }
        }
    }

    @Test func progressStagesAndFraction() {
        let uploading = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .uploadingToRelay)
        #expect(uploading.stage == .uploading && uploading.isInstalling && !uploading.canInstall && uploading.fraction == nil)
        let waiting = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .waitingForCar)
        #expect(waiting.stage == .waitingForCar && waiting.isInstalling && !waiting.canInstall && waiting.fraction == nil)
        #expect(FirmwareCopy.message(for: .waitingForCar) == "Waiting for the car")
        let downloading = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .carDownloading(percent: 42))
        #expect(downloading.fraction == 0.42)
        #expect(FirmwareCopy.message(for: .carDownloading(percent: 42)).contains("42"))
        let restarting = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .restarting)
        #expect(restarting.stage == .restarting)
        // A finished install is idle again.
        let done = FirmwareInstall.make(availability: .available, chosen: FirmwareVersion(1, 3, 0), progress: .completed(FirmwareVersion(1, 3, 0)))
        #expect(!done.isInstalling)
    }

    @Test func outcomesSayWhatHappened() {
        #expect(FirmwareOutcome.refused(.otaDowngradeRejected).message.title == "This version isn’t newer than the one installed.")
        #expect(FirmwareOutcome.refused(.otaUnsafeState).message.title == "Park the car with a healthy battery first.")
        // The car's answer doesn't say which signature it means. The other two are only ever about the phone's command.
        #expect(FirmwareOutcome.refused(.invalidSignature).message.title
            == "The car didn’t accept a signature. Check that the file is signed with your firmware key, and that the car has this iPhone’s signing key.")
        for reason in [RefusalReason.replayOrStaleCounter, .expiredOrUnknownNonce] {
            #expect(FirmwareOutcome.refused(reason).message == reason.message)
        }
        #expect(FirmwareOutcome.notInstalled.message.title
            == "The update didn’t finish, so the car kept its old firmware. Try installing it again.")
        #expect(FirmwareOutcome.unconfirmed.message.title
            == "Couldn’t confirm the update. Wait a few minutes, then install it again. If the update worked, the car will say this version isn’t newer.")
        #expect(FirmwareOutcome.updated(FirmwareVersion(1, 3, 0)).message.title == "Updated to 1.3.0")
        #expect(FirmwareOutcome.rolledBack(to: FirmwareVersion(1, 2, 0)).message.title == "Update failed. The car rolled back to 1.2.0.")
        #expect(FirmwareOutcome.rolledBack(to: nil).message.title == "Update failed. The car rolled back to its old firmware.")
    }

    // MARK: Image and manifest

    private static let imageData = Data((0..<4_096).map { UInt8(truncatingIfNeeded: $0 &* 31 &+ 0xE9) })
    private static let signature = Data(repeating: 0x5a, count: 64)

    /// A manifest file as `rstart-ble-ota sign-manifest` writes it.
    private static func manifestJSON(
        version: UInt32 = 0x0001_0302,
        size: Int = imageData.count,
        sha256: Data = Data(SHA256.hash(data: imageData)),
        signatureHex: String = SigningKeyFormat.hex(signature)
    ) -> Data {
        Data("""
        {
          "firmware_version": \(version),
          "image_size": \(size),
          "sha256_hex": "\(SigningKeyFormat.hex(sha256))",
          "signature_hex": "\(signatureHex)"
        }
        """.utf8)
    }

    private static let image = FirmwareFile(name: "rstart-9.9.9.bin", data: imageData)
    private static let manifest = FirmwareFile(name: "rstart-9.9.9.manifest.json", data: manifestJSON())

    private static func readError(_ files: [FirmwareFile]) -> FirmwareImage.ReadError? {
        do { _ = try FirmwareImage.read(files); return nil } catch { return error }
    }

    @Test func imageReadsItsManifestFile() throws {
        let read = try FirmwareImage.read([Self.image, Self.manifest])
        // The version is the manifest's, never the "9.9.9" in the file names.
        #expect(read.manifest.version == FirmwareVersion(wireValue: 0x0001_0302))
        #expect(read.manifest.version == FirmwareVersion(1, 3, 2))
        #expect(read.manifest.sizeBytes == 4_096)
        #expect(read.manifest.sha256 == Data(SHA256.hash(data: Self.imageData)))
        #expect(read.manifest.signature == Self.signature)
        #expect(read.data == Self.imageData)
    }

    @Test func pickOrderDoesNotMatter() throws {
        #expect(try FirmwareImage.read([Self.image, Self.manifest]) == FirmwareImage.read([Self.manifest, Self.image]))
    }

    @Test func manifestIsFoundByContentWithoutTheJSONExtension() throws {
        let unnamed = FirmwareFile(name: "manifest.txt", data: Self.manifestJSON())
        #expect(try FirmwareImage.read([unnamed, Self.image]).manifest.signature == Self.signature)
    }

    @Test func uppercaseHexIsAccepted() throws {
        let upper = FirmwareFile(name: "m.json", data: Self.manifestJSON(signatureHex: SigningKeyFormat.hex(Self.signature).uppercased()))
        #expect(try FirmwareImage.read([Self.image, upper]).manifest.signature == Self.signature)
    }

    @Test func imageWithoutAManifestIsRefused() {
        #expect(Self.readError([Self.image]) == .noManifest)
        #expect(Self.readError([Self.image, FirmwareFile(name: "other.bin", data: Self.imageData)]) == .tooManyFiles)
        #expect(Self.readError([Self.image, Self.manifest, Self.manifest]) == .tooManyFiles)
        #expect(Self.readError([Self.manifest]) == .notAFirmwareFile)
        #expect(Self.readError([]) == .notAFirmwareFile)
    }

    @Test func sizeRangeErrorsStillApply() {
        #expect(Self.readError([FirmwareFile(name: "a.bin", data: Data(count: 10)), Self.manifest]) == .notAFirmwareFile)
        let huge = FirmwareFile(name: "a.bin", data: Data(count: FirmwareImage.maximumBytes + 1))
        #expect(Self.readError([huge, Self.manifest]) == .tooLarge)
    }

    @Test func unreadableManifestsAreRefused() {
        let cases: [Data] = [
            Data("{".utf8),
            Data("{\"firmware_version\": 1}".utf8),
            Data("[1, 2]".utf8),
            // Field names other than the tool's.
            Data("{\"firmware_version\": 1, \"image_size\": 4096, \"sha256\": \"00\", \"signature\": \"00\"}".utf8),
            // Version out of u32 range.
            Self.manifestJSON(version: 0).replacing(Data("\"firmware_version\": 0".utf8), with: Data("\"firmware_version\": 4294967296".utf8)),
            // Hash one byte short, signature one byte short, not hex.
            Self.manifestJSON(sha256: Data(count: 31)),
            Self.manifestJSON(signatureHex: SigningKeyFormat.hex(Data(count: 63))),
            Self.manifestJSON(signatureHex: String(repeating: "zz", count: 64)),
        ]
        for data in cases {
            #expect(Self.readError([Self.image, FirmwareFile(name: "m.json", data: data)]) == .manifestUnreadable, "\(String(decoding: data, as: UTF8.self))")
        }
    }

    @Test func manifestForAnotherImageIsRefused() {
        let wrongSize = FirmwareFile(name: "m.json", data: Self.manifestJSON(size: 4_095))
        #expect(Self.readError([Self.image, wrongSize]) == .sizeMismatch)
        let wrongHash = FirmwareFile(name: "m.json", data: Self.manifestJSON(sha256: Data(repeating: 1, count: 32)))
        #expect(Self.readError([wrongHash, Self.image]) == .hashMismatch)
    }

    @Test func errorsHavePlainCopy() {
        #expect(FirmwareImage.ReadError.noManifest.message.title == "Choose the firmware file and its manifest together.")
        #expect(FirmwareImage.ReadError.tooManyFiles.message.title == "Choose the firmware file and its manifest together.")
        #expect(FirmwareImage.ReadError.manifestUnreadable.message.title == "Couldn’t read the manifest.")
        #expect(FirmwareImage.ReadError.sizeMismatch.message.title == "The firmware file isn’t the size its manifest says.")
        #expect(FirmwareImage.ReadError.hashMismatch.message.title == "The firmware file doesn’t match its manifest.")
        #expect(FirmwareImage.ReadError.notAFirmwareFile.message.title == "This doesn’t look like a firmware file.")
        #expect(FirmwareImage.ReadError.tooLarge.message.title == "This file is too large to be a firmware image.")
    }

    @Test func aValidPairEncodesAsOtaBegin() throws {
        let read = try FirmwareImage.read([Self.manifest, Self.image])
        let body = try CommandEncoding.body(deviceID: Data(count: 8), nonce: Data(count: 16), counter: 1, command: .otaBegin(read.manifest))
        // Ends with version u32 LE, size u32 LE, SHA-256, signature.
        let tail = body.suffix(4 + 4 + 32 + 64)
        #expect(Data(tail.prefix(4)) == Data([0x02, 0x03, 0x01, 0x00]))
        #expect(Data(tail.dropFirst(4).prefix(4)) == Data([0x00, 0x10, 0x00, 0x00]))
        #expect(Data(tail.dropFirst(8).prefix(32)) == Data(SHA256.hash(data: Self.imageData)))
        #expect(Data(tail.suffix(64)) == Self.signature)
    }

    @MainActor
    @Test func sampleImageCarriesASignature() {
        #expect(FirmwareScreenModel.sampleImage.manifest.signature.count == 64)
        #expect(FirmwareScreenModel.sampleImage.manifest.sha256.count == 32)
    }

    @MainActor
    @Test func screenModelKeepsErrorsSeparate() {
        let model = FirmwareScreenModel()
        model.select([FirmwareFile(name: "a.bin", data: Data(count: 10))])
        #expect(model.image == nil)
        #expect(model.importError?.title == "This doesn’t look like a firmware file.")
        model.select([Self.image])
        #expect(model.image == nil)
        #expect(model.importError?.title == "Choose the firmware file and its manifest together.")
        model.select([Self.manifest, Self.image])
        #expect(model.image != nil && model.importError == nil)
        model.select([Self.image, FirmwareFile(name: "m.json", data: Self.manifestJSON(size: 1))])
        #expect(model.image == nil)
        #expect(model.importError?.title == "The firmware file isn’t the size its manifest says.")
    }

    @MainActor
    @Test func installRunsToSuccess() async {
        let h = Harness()
        await h.boot()
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 2_048, sha256: Data(count: 32), signature: Data(repeating: 0x5a, count: 64))
        await h.store.installFirmware(data: Data(count: 2_048), manifest: manifest)
        #expect(await eventually { h.store.firmwareOutcome == .updated(FirmwareVersion(1, 3, 0)) })
        #expect(h.store.firmwareVersion == FirmwareVersion(1, 3, 0))
        #expect(!h.store.firmwareInstall(of: manifest.version).canInstall)
    }

    @MainActor
    @Test func downgradeAndSignatureRefusalsBecomeOutcomes() async {
        let h = Harness()
        await h.boot()
        let old = FirmwareManifest(version: FirmwareVersion(1, 2, 0), sizeBytes: 2_048, sha256: Data(count: 32), signature: Data(repeating: 0x5a, count: 64))
        await h.store.installFirmware(data: Data(count: 2_048), manifest: old)
        #expect(h.store.firmwareOutcome == .refused(.otaDowngradeRejected))
        #expect(h.store.firmwareProgress == nil)
        h.store.dismissFirmwareOutcome()
        #expect(h.store.firmwareOutcome == nil)
        await h.service.setRefusalOverride(.invalidSignature)
        await h.store.installFirmware(data: Data(count: 2_048), manifest: old)
        #expect(h.store.firmwareOutcome == .refused(.invalidSignature))
    }

    @MainActor
    @Test func installIsRefusedByTheStoreWhenNotParked() async {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.vehicleState = .remoteRunning(endsAt: .now.addingTimeInterval(600))
        let h = Harness(initial: snapshot)
        await h.boot()
        #expect(h.store.firmwareInstall(of: FirmwareVersion(2, 0, 0)).canInstall == false)
        await h.store.installFirmware(data: Data(count: 2_048), manifest: FirmwareManifest(version: FirmwareVersion(2, 0, 0), sizeBytes: 2_048, sha256: Data(count: 32), signature: Data(repeating: 0x5a, count: 64)))
        #expect(await h.service.uploadedFirmware().isEmpty)
    }

    @MainActor
    @Test func cancelSendsOtaAbort() async {
        // One step of the download lasts longer than the test.
        var timings = MockVehicleService.Timings()
        timings.otaStep = 24 * 3600
        let h = Harness(timings: timings)
        await h.boot()
        let manifest = FirmwareManifest(version: FirmwareVersion(1, 3, 0), sizeBytes: 2_048, sha256: Data(count: 32), signature: Data(repeating: 0x5a, count: 64))
        await h.store.installFirmware(data: Data(count: 2_048), manifest: manifest)
        await h.store.abortFirmware()
        #expect(await h.service.commandLog().contains(.otaAbort))
        #expect(h.store.firmwareOutcome == .cancelled)
        #expect(h.store.firmwareProgress == nil)
    }
}

// MARK: - Bluetooth window

@Suite(.timeLimit(.minutes(1)))
struct BleWindowTests {
    @Test func countdownRunsFiveMinutes() {
        let start = Date(timeIntervalSinceReferenceDate: 1_000)
        let window = BleUpdateWindow.opened(at: start)
        #expect(window.remaining(at: start) == 300)
        #expect(window.countdown(at: start) == "5:00")
        #expect(window.countdown(at: start.addingTimeInterval(48)) == "4:12")
        #expect(window.countdown(at: start.addingTimeInterval(299.2)) == "0:01")
        #expect(window.isOpen(at: start.addingTimeInterval(299)))
        #expect(!window.isOpen(at: start.addingTimeInterval(300)))
        #expect(window.remaining(at: start.addingTimeInterval(900)) == 0)
        // A clock that runs backwards never shows more than five minutes.
        #expect(window.remaining(at: start.addingTimeInterval(-60)) == 300)
        #expect(FirmwareCopy.bleOpen(remaining: 252).hasPrefix("Bluetooth window open for 4"))
    }

    @MainActor
    @Test func enablingTheWindowNeedsFaceIDAndOpensIt() async {
        let h = Harness()
        await h.boot()
        await h.store.enableBleUpdate().value
        #expect(await h.service.commandLog() == [.enableBleOta])
        #expect(h.authenticator.reasons.count == 1)
        #expect(h.store.bleWindow?.remaining(at: .now) ?? 0 > 290)
        #expect(h.store.openBleWindow(at: .now) != nil)
        #expect(h.store.openBleWindow(at: .now.addingTimeInterval(301)) == nil)
    }

    @MainActor
    @Test func theWindowStaysClosedWhenTheCarRefuses() async {
        var snapshot = PreviewFixtures.baseSnapshot()
        snapshot.vehicleState = .drivingHidden
        let h = Harness(initial: snapshot)
        await h.boot()
        await h.store.enableBleUpdate().value
        #expect(h.store.bleWindow == nil)
        #expect(h.store.availability(for: .enableBleOta).isAvailable == false)
    }

    @MainActor
    @Test func cancelledFaceIDKeepsItClosed() async {
        let h = Harness(auth: .cancelled)
        await h.boot()
        await h.store.enableBleUpdate().value
        #expect(h.store.bleWindow == nil)
    }
}

// MARK: - Connection test and onboarding

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct SetupTests {
    func makeModel(_ forced: ConnectionTestResult? = nil, permission: MockNotificationPermission = MockNotificationPermission()) -> (OnboardingModel, InMemorySettingsPersistence, MockConnectionTester) {
        let settings = InMemorySettingsPersistence()
        let tester = MockConnectionTester(forced: forced, delay: .zero)
        let model = OnboardingModel(settings: settings, tester: tester, keyGenerator: MockSigningKeyGenerator(seed: Data(repeating: 9, count: 32)), permission: permission)
        return (model, settings, tester)
    }

    @Test func urlRules() {
        #expect(RelayURL.parse("https://relay.example.com") != nil)
        #expect(RelayURL.parse("  http://192.168.1.5:8080 ") != nil)
        #expect(RelayURL.parse("relay.example.com") == nil)
        #expect(RelayURL.parse("ftp://relay.example.com") == nil)
        #expect(RelayURL.parse("https://") == nil)
        #expect(RelayURL.parse("https://relay example.com") == nil)
        #expect(RelayURL.parse("") == nil)
    }

    @Test func deviceIDRules() {
        #expect(DeviceID.isValid("a1b2c3d4e5f60718"))
        #expect(DeviceID.isValid(" A1B2C3D4E5F60718 "))
        #expect(!DeviceID.isValid("a1b2c3d4e5f6071"))
        #expect(!DeviceID.isValid("a1b2c3d4e5f6071g"))
        #expect(!DeviceID.isValid("a1b2c3d4e5f607189"))
        #expect(DeviceID.normalise(" A1B2 ") == "a1b2")
    }

    @Test func relayStepStatesFollowTheInput() async {
        let (model, _, _) = makeModel()
        #expect(!model.canContinue(from: .relay))
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .idle)
        model.relayURL = "relay.example.com"
        model.token = "secret"
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .invalidURL)
        model.relayURL = "https://offline.example.com"
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .unreachable)
        model.relayURL = "https://relay.example.com"
        model.token = "bad token"
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .unauthorized)
        model.token = "secret"
        #expect(model.relayCheck == .idle)
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .ok)
        #expect(model.canContinue(from: .relay))
    }

    @Test func editingResetsTheChecks() async {
        let (model, _, _) = makeModel()
        model.relayURL = "https://relay.example.com"
        model.token = "secret"
        await model.checkRelay(debounce: .zero)
        model.deviceID = "a1b2c3d4e5f60718"
        await model.checkDevice(debounce: .zero)
        #expect(model.deviceCheck == .ok)
        model.deviceID = "a1b2c3d4e5f6071"
        #expect(model.deviceCheck == .idle)
        model.token = "other"
        #expect(model.relayCheck == .idle)
    }

    @Test func deviceStepFindsOrMissesTheCar() async {
        let (model, _, tester) = makeModel()
        model.relayURL = "https://relay.example.com"
        model.token = "secret"
        await model.checkRelay(debounce: .zero)
        model.deviceID = "a1b2c3"
        #expect(model.deviceDigitCount == 6 && !model.deviceIDIsValid)
        await model.checkDevice(debounce: .zero)
        #expect(model.deviceCheck == .idle)
        model.deviceID = "0000000000000000"
        await model.checkDevice(debounce: .zero)
        #expect(model.deviceCheck == .deviceNotFound)
        #expect(tester.requests.last?.deviceIDHex == "0000000000000000")
        model.deviceID = "zzzzzzzzzzzzzzzz"
        #expect(model.deviceIDHasInvalidDigits)
        model.deviceID = "a1b2c3d4e5f60718"
        await model.checkDevice(debounce: .zero)
        #expect(model.deviceCheck == .ok)
        #expect(model.canContinue(from: .device))
    }

    /// Try Again checks the same text, so it doesn't wait as typing does. The wait here is longer than the suite may take.
    @Test func tryAgainChecksTheSameTextAtOnce() async {
        let (model, _, tester) = makeModel(.unreachable)
        model.relayURL = "https://relay.example.com"
        model.token = "secret"
        await model.checkRelay(debounce: .zero)
        #expect(model.relayCheck == .unreachable)
        tester.forced = nil
        await model.checkRelay(debounce: .seconds(3600))
        #expect(model.canContinue(from: .relay))

        tester.forced = .deviceNotFound
        model.deviceID = "a1b2c3d4e5f60718"
        await model.checkDevice(debounce: .zero)
        #expect(model.deviceCheck == .deviceNotFound)
        tester.forced = nil
        await model.checkDevice(debounce: .seconds(3600))
        #expect(model.canContinue(from: .device))
    }

    @Test func forcedResultsCoverEveryState() async {
        for result in ConnectionTestResult.allCases {
            let (model, _, _) = makeModel(result)
            model.relayURL = "https://relay.example.com"
            model.token = "secret"
            await model.checkRelay(debounce: .zero)
            #expect(model.relayCheck == ConnectionTestState(result))
            #expect(model.relayCheck.message != nil)
        }
        #expect(ConnectionTestState.idle.message == nil)
        #expect(ConnectionTestState.testing.message == nil)
        #expect(ConnectionTestState.unauthorized.message?.title == "Your relay rejected this token.")
    }

    @Test func keyIsCreatedOnceAndFormatted() {
        let (model, _, _) = makeModel()
        #expect(!model.canContinue(from: .signingKey))
        model.createKey()
        let hex = model.publicKeyHex
        #expect(hex?.count == 64)
        #expect(hex?.allSatisfy(\.isHexDigit) == true)
        model.createKey()
        #expect(model.publicKeyHex == hex)
        #expect(model.canContinue(from: .signingKey))
    }

    @Test func onboardingReusesAKeptKeyAfterReset() throws {
        // A key made before Reset app is still in the store; onboarding must show it, not replace it.
        let store = InMemorySecretStore()
        let signer = KeychainSigningKey(store: store)
        let kept = try #require(signer.generatePublicKey())
        let settings = InMemorySettingsPersistence(onboardingComplete: true)
        settings.reset()
        let model = OnboardingModel(settings: settings, tester: MockConnectionTester(delay: .zero), keyGenerator: signer, permission: MockNotificationPermission())
        #expect(model.publicKeyHex == SigningKeyFormat.hex(kept))
        #expect(model.canContinue(from: .signingKey))
        model.createKey()
        #expect(signer.publicKey() == kept)
        #expect(model.publicKeyHex == SigningKeyFormat.hex(kept))
    }

    @Test func onboardingMakesAKeyOnlyWhenNoneIsKept() {
        let signer = KeychainSigningKey(store: InMemorySecretStore())
        let model = OnboardingModel(settings: InMemorySettingsPersistence(), tester: MockConnectionTester(delay: .zero), keyGenerator: signer, permission: MockNotificationPermission())
        #expect(model.publicKeyHex == nil)
        model.createKey()
        #expect(model.publicKeyHex == signer.publicKey().map(SigningKeyFormat.hex))
        #expect(model.publicKeyHex != nil)
        let existing = Data(repeating: 7, count: 32)
        #expect(MockSigningKeyGenerator(existing: existing).existingOrNewPublicKey() == existing)
        #expect(MockSigningKeyGenerator().publicKey() == nil)
    }

    @Test func onboardingStaysOnTheKeyStepWhenTheKeyCouldNotBeSaved() {
        let model = OnboardingModel(
            settings: InMemorySettingsPersistence(), tester: MockConnectionTester(delay: .zero),
            keyGenerator: KeychainSigningKey(store: RefusingSecretStore()), permission: MockNotificationPermission()
        )
        model.createKey()
        #expect(model.failedKeySaves == 1)
        model.createKey()
        #expect(model.failedKeySaves == 2)
        #expect(model.publicKeyHex == nil)
        #expect(!model.canContinue(from: .signingKey))
    }

    @Test func notificationsExplainThenAsk() async {
        let granting = MockNotificationPermission(grants: true)
        let (model, _, _) = makeModel(permission: granting)
        #expect(granting.requestCount == 0)
        await model.refreshNotifications()
        #expect(model.notifications == .notDetermined)
        await model.requestNotifications()
        #expect(model.notifications == .authorized)
        let denying = MockNotificationPermission(grants: false)
        let (second, _, _) = makeModel(permission: denying)
        await second.requestNotifications()
        #expect(second.notifications == .denied)
        #expect(second.canContinue(from: .notifications))
    }

    @Test func finishSavesAndCompletes() async {
        let (model, settings, _) = makeModel()
        model.seedSampleAnswers(before: .done)
        let appState = AppStateController(settings: settings)
        appState.start()
        model.finish(appState: appState)
        #expect(appState.state == .main)
        #expect(settings.isOnboardingComplete)
        let saved = settings.loadConfiguration()
        #expect(saved.relayURL == "https://relay.example.com")
        #expect(saved.deviceIDHex == "a1b2c3d4e5f60718")
    }
}

// MARK: - Settings model

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct SettingsModelTests {
    func makeModel(
        _ forced: ConnectionTestResult? = nil,
        configuration: RelayConfiguration = RelayConfiguration(relayURL: "https://relay.example.com", token: "secret", deviceIDHex: "a1b2c3d4e5f60718"),
        keyGenerator: any SigningKeyGenerating = MockSigningKeyGenerator()
    ) -> (SettingsModel, InMemorySettingsPersistence) {
        let settings = InMemorySettingsPersistence(configuration: configuration, onboardingComplete: true)
        let model = SettingsModel(
            settings: settings, tester: MockConnectionTester(forced: forced, delay: .zero),
            keyGenerator: keyGenerator, permission: MockNotificationPermission(status: .denied)
        )
        return (model, settings)
    }

    @Test func testStatesFollowTheResult() async {
        for (forced, expected) in [(ConnectionTestResult.ok, ConnectionTestState.ok), (.unreachable, .unreachable), (.unauthorized, .unauthorized), (.deviceNotFound, .deviceNotFound)] {
            let (model, _) = makeModel(forced)
            #expect(model.test == .idle)
            await model.runTest()
            #expect(model.test == expected)
        }
    }

    @Test func badAddressIsItsOwnState() async {
        let (model, _) = makeModel(configuration: RelayConfiguration(relayURL: "relay", token: "t", deviceIDHex: "a1b2c3d4e5f60718"))
        await model.runTest()
        #expect(model.test == .invalidURL)
    }

    @Test func testNeedsTokenAndDeviceID() {
        let (model, _) = makeModel(configuration: RelayConfiguration(relayURL: "https://relay.example.com", token: "", deviceIDHex: "a1"))
        #expect(!model.canTest)
        model.token = "t"
        #expect(!model.canTest)
        model.deviceID = "a1b2c3d4e5f60718"
        #expect(model.canTest)
    }

    @Test func editingClearsTheResultAndTestSaves() async {
        let (model, settings) = makeModel(.ok)
        await model.runTest()
        #expect(model.test == .ok)
        model.token = "changed"
        #expect(model.test == .idle)
        await model.runTest()
        #expect(settings.loadConfiguration().token == "changed")
    }

    @Test func createKeyKeepsAKeyThisPhoneAlreadyHolds() throws {
        let signer = KeychainSigningKey(store: InMemorySecretStore())
        let (model, _) = makeModel(keyGenerator: signer)
        #expect(model.publicKeyHex == nil)
        let kept = try #require(signer.generatePublicKey())
        model.createKey()
        #expect(signer.publicKey() == kept)
        #expect(model.publicKeyHex == SigningKeyFormat.hex(kept))
    }

    /// Demo and screenshot launches make the key with the mock, then open Settings on it.
    @Test func theMockKeepsTheKeyItMakes() throws {
        let mock = MockSigningKeyGenerator()
        let made = try #require(mock.generatePublicKey())
        #expect(mock.publicKey() == made)
        #expect(makeModel(keyGenerator: mock).0.publicKeyHex == SigningKeyFormat.hex(made))
    }

    @Test func regeneratingReplacesTheKey() {
        let (model, _) = makeModel()
        #expect(model.publicKeyHex == nil)
        model.regenerateKey()
        let first = model.publicKeyHex
        model.regenerateKey()
        #expect(first != nil && model.publicKeyHex != first)
        #expect(model.failedKeySaves == 0)
    }

    @Test func aFailedRegenerateStillShowsTheKeyThisPhoneHolds() {
        let old = Curve25519.Signing.PrivateKey()
        let (model, _) = makeModel(keyGenerator: KeychainSigningKey(store: RefusingSecretStore(kept: old.rawRepresentation)))
        model.regenerateKey()
        #expect(model.failedKeySaves == 1)
        model.regenerateKey()
        #expect(model.failedKeySaves == 2)
        #expect(model.publicKeyHex == SigningKeyFormat.hex(old.publicKey.rawRepresentation))
    }

    @Test func notificationStatusIsReported() async {
        let (model, _) = makeModel()
        await model.refreshNotifications()
        #expect(model.notifications == .denied)
        #expect(SettingsCopy.notificationStatus(.denied) == "Off")
    }
}

// MARK: - Activity

struct ActivitySectionTests {
    var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        return calendar
    }

    @Test func groupsByDayNewestFirst() {
        let now = Date(timeIntervalSince1970: 1_800_000_000) // 2027-01-15 08:00 UTC
        let entries = [
            ActivityEntries.confirmed(.lock, at: now.addingTimeInterval(-26 * 3600))!,
            ActivityEntries.confirmed(.unlock, at: now.addingTimeInterval(-3600))!,
            ActivityEntries.engineStarted(at: now.addingTimeInterval(-60)),
            ActivityEntries.confirmed(.lock, at: now.addingTimeInterval(-5 * 86_400))!,
        ]
        let sections = ActivitySections.make(entries, now: now, calendar: calendar)
        #expect(sections.map(\.title).prefix(2) == ["Today", "Yesterday"])
        #expect(sections.count == 3)
        #expect(sections[0].entries.map(\.kind) == [.engineStarted, .unlocked])
        #expect(sections[2].title.contains("10") || sections[2].title.contains("Sunday"))
    }

    @Test func emptyHasNoSections() {
        #expect(ActivitySections.make([], now: .now).isEmpty)
    }

    @Test func warningKinds() {
        #expect(ActivityKind.fault.isWarning && ActivityKind.lowBattery.isWarning)
        #expect(!ActivityKind.locked.isWarning && !ActivityKind.engineStarted.isWarning)
    }
}
