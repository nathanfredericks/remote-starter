import RemoteStarterKit
import SwiftUI
import UniformTypeIdentifiers

/// The Firmware screen, pushed from Settings.
struct FirmwareView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.debugLaunch) private var debugLaunch
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var model = FirmwareScreenModel()
    @State private var isImporting = false
    @State private var confirmsInstall = false
    /// Counts the installs started here, to give each one's progress row and the button after it an identity of their own.
    /// The list shows a row that comes back with its old look first, so without one the last install's progress would fade
    /// into this one's, and Install would come back blue before it dims.
    @State private var attempt = 0
    /// The last 25 percent step of the car's download that was announced.
    @State private var announcedQuarter = 0
    /// Moves on when the Bluetooth window runs out, so the view switches back to the button.
    @State private var clock = Date()

    var body: some View {
        form
            .animation(.sheet(reduceMotion: reduceMotion), value: store.bleFailure)
            // Home says and plays nothing about what this screen sends, so every result is announced and felt here.
            .onChange(of: store.firmwareProgress) { _, new in announceProgress(new) }
            .onChange(of: store.firmwareOutcome) { _, new in
                if let new { announce(new.message.title) }
            }
            .onChange(of: store.firmwareCancelFailure) { _, new in
                if let new { announce(new.title) }
            }
            .onChange(of: store.bleFailure) { _, new in
                if let new { announce(new.title) }
            }
            .onChange(of: store.bleWindow) { _, new in
                if let new { announce(FirmwareCopy.bleOpen(remaining: new.remaining(at: .now))) }
            }
            .sensoryFeedback(.success, trigger: store.firmwareOutcome) { _, new in new?.isSuccess == true }
            .sensoryFeedback(.error, trigger: store.firmwareOutcome) { _, new in new.map { !$0.isSuccess && $0 != .cancelled } ?? false }
            .sensoryFeedback(.error, trigger: store.firmwareCancelFailure) { _, new in new != nil }
            // Also for a second window: the first one is still in the store once it has run out.
            .sensoryFeedback(.success, trigger: store.bleWindow) { _, new in new != nil }
            .sensoryFeedback(.error, trigger: store.bleFailure) { _, new in new != nil }
    }

    private var form: some View {
        let install = store.firmwareInstall(of: model.image?.manifest.version)
        return Form {
            versionSection
            if let outcome = store.firmwareOutcome { outcomeSection(outcome) }
            fileSection(install)
            if model.image != nil || install.isInstalling { installSection(install) }
            bluetoothSection(install)
        }
        // Each of these adds or removes rows.
        .animation(.sheet(reduceMotion: reduceMotion), value: [
            install.isInstalling, install.footer == nil, model.image == nil, model.importError == nil, store.firmwareOutcome == nil,
            store.openBleWindow(at: clock) == nil,
        ])
        .animation(.sheet(reduceMotion: reduceMotion), value: store.firmwareProgress)
        .navigationTitle(FirmwareCopy.title)
        .navigationBarTitleDisplayMode(.inline)
        // The image and its manifest are picked together; FirmwareImage.read tells them apart.
        .fileImporter(
            isPresented: $isImporting,
            allowedContentTypes: [UTType(filenameExtension: "bin") ?? .data, .json],
            allowsMultipleSelection: true
        ) { result in
            load(result)
        }
        #if DEBUG
        .task { if debugLaunch.seedsFirmwareImage { model.use(FirmwareScreenModel.sampleImage) } }
        #endif
        // An alert, not a confirmation dialog: on iOS 26 a dialog anchored to a view is a popover with no Cancel, and an install can't be undone.
        .alert(
            FirmwareCopy.installTitle(model.image?.manifest.version ?? FirmwareVersion(0, 0, 0)),
            isPresented: $confirmsInstall
        ) {
            Button(FirmwareCopy.install) {
                attempt += 1
                Task { await model.install(using: store) }
            }
            Button(SettingsCopy.cancel, role: .cancel) {}
        } message: {
            Text(FirmwareCopy.installMessage)
        }
    }

    // MARK: Sections

    private var versionSection: some View {
        Section {
            LabeledContent(FirmwareCopy.currentVersion, value: store.firmwareVersion?.description ?? FirmwareCopy.versionUnknown)
        }
    }

    private func outcomeSection(_ outcome: FirmwareOutcome) -> some View {
        let tint: ResultTint = outcome.isSuccess ? .success : (outcome == .cancelled ? .neutral : .failure)
        return Section {
            Label { Text(outcome.message.title) } icon: { Image(systemName: outcome.symbolName).foregroundStyle(tint.color) }
                // Another result is another row, for the same reason as `attempt`.
                .id(outcome)
            Button(FirmwareCopy.dismiss) { store.dismissFirmwareOutcome() }
        }
    }

    private func fileSection(_ install: FirmwareInstall) -> some View {
        Section {
            Button(model.image == nil ? FirmwareCopy.chooseFile : FirmwareCopy.chooseAnotherFile) { isImporting = true }
                .disabled(install.isInstalling)
            if let manifest = model.image?.manifest {
                LabeledContent(FirmwareCopy.version, value: manifest.version.description)
                LabeledContent(FirmwareCopy.size, value: Formatting.fileSize(bytes: manifest.sizeBytes))
                LabeledContent(FirmwareCopy.sha256) {
                    Text(manifest.sha256Prefix).font(.body.monospaced())
                }
            }
            if let error = model.importError {
                WarningFootnote(text: error.title, tint: .red)
            }
        } header: {
            Text(FirmwareCopy.installFromFile)
        } footer: {
            Text(FirmwareCopy.fileFootnote)
        }
    }

    private func installSection(_ install: FirmwareInstall) -> some View {
        Section {
            if install.isInstalling {
                installProgress(install)
                    .id(attempt)
                Button(FirmwareCopy.cancelUpdate) { Task { await store.abortFirmware() } }
                    .disabled(!store.canCancelFirmware)
            } else {
                Button {
                    // The last result is gone before the new install starts.
                    store.dismissFirmwareOutcome()
                    confirmsInstall = true
                } label: {
                    Text(FirmwareCopy.install).frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .id(attempt)
                .disabled(!install.canInstall)
                .accessibilityHint(install.canInstall ? "" : (install.footer?.title ?? ""))
                .listRowBackground(Color.clear)
                .listRowInsets(EdgeInsets())
            }
        } footer: {
            if let footer = install.footer, model.image != nil || install.footerIsWarning {
                if install.footerIsWarning {
                    WarningFootnote(text: footer.title)
                } else {
                    Text(footer.title)
                }
            }
        }
    }

    @ViewBuilder
    private func installProgress(_ install: FirmwareInstall) -> some View {
        if let progress = store.firmwareProgress {
            let message = FirmwareCopy.message(for: progress)
            Group {
                if let fraction = install.fraction {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(message).homeTextSwap(message)
                        ProgressView(value: fraction)
                    }
                } else {
                    HStack(spacing: 12) {
                        // Hidden, or VoiceOver reads its value after the words.
                        ProgressView().accessibilityHidden(true)
                        Text(message).homeTextSwap(message)
                    }
                }
            }
            .accessibilityElement(children: .combine)
        }
    }

    private func bluetoothSection(_ install: FirmwareInstall) -> some View {
        let installShowsReason = (model.image != nil || install.isInstalling) && install.footerIsWarning
        let reason = store.bleReason?.title
        let enabled = store.availability(for: .enableBleOta).isAvailable && !install.isInstalling
        let window = store.openBleWindow(at: clock)
        return Section {
            Group {
                if let window {
                    bluetoothWindow(window)
                } else {
                    Button { store.enableBleUpdate() } label: {
                        HStack {
                            Text(FirmwareCopy.bleTitle).multilineTextAlignment(.leading)
                            Spacer(minLength: 0)
                            // A sleeping car can take a while to answer.
                            if store.phase.kind == .enableBleOta { ProgressView() }
                        }
                    }
                    .disabled(!enabled)
                    .accessibilityHint(enabled ? "" : (reason ?? ""))
                }
            }
            .fadesInPlace(on: window != nil)
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                Text(FirmwareCopy.bleFootnote)
                // The install section already shows the same reason when the car isn't ready, so it shows once.
                if let reason, !(installShowsReason && reason == install.footer?.title) {
                    WarningFootnote(text: reason)
                }
            }
        }
        .task(id: store.bleWindow) {
            clock = .now
            guard let end = store.bleWindow?.endsAt else { return }
            let wait = end.timeIntervalSinceNow
            if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
            clock = .now
        }
    }

    private func bluetoothWindow(_ window: BleUpdateWindow) -> some View {
        LabeledContent {
            TimelineView(.periodic(from: clock, by: 1)) { timeline in
                let left = window.countdown(at: timeline.date)
                Text(left)
                    // In whole minutes, so VoiceOver doesn't read it again every second.
                    .accessibilityLabel(HomeCopy.spokenMinutes(window.remaining(at: timeline.date)))
                    .monospacedDigit()
                    .rollingDigits(left, .numericText(countsDown: true))
            }
        } label: {
            GreyLabel(title: FirmwareCopy.bleWindowOpen, symbolName: "antenna.radiowaves.left.and.right")
        }
        .accessibilityElement(children: .combine)
    }

    /// Announces the car's download at 25, 50 and 75 percent, then Restarting. The bar itself isn't re-read on every change.
    private func announceProgress(_ progress: FirmwareProgress?) {
        switch progress {
        case .carDownloading(let percent?):
            let quarter = min(percent, 100) / 25
            if (1...3).contains(quarter), quarter > announcedQuarter {
                announcedQuarter = quarter
                announce(FirmwareCopy.downloading(percent: quarter * 25))
            }
        case .restarting:
            announce(FirmwareCopy.restarting)
        case .uploadingToRelay:
            announcedQuarter = 0
            announce(FirmwareCopy.uploading)
        default:
            announcedQuarter = 0
        }
    }

    private func load(_ result: Result<[URL], Error>) {
        guard case .success(let urls) = result else {
            model.importFailed()
            return
        }
        var files: [FirmwareFile] = []
        for url in urls {
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url) else {
                model.importFailed()
                return
            }
            files.append(FirmwareFile(name: url.lastPathComponent, data: data))
        }
        model.select(files)
    }
}

#if DEBUG
// MARK: - Previews

private func previewFirmware(
    _ fixture: PreviewFixture = .parkedLocked,
    progress: FirmwareProgress? = nil,
    outcome: FirmwareOutcome? = nil,
    ble: Bool = false,
    image: Bool = false
) -> some View {
    NavigationStack {
        FirmwareView()
    }
    .environment(\.vehicleStore, PreviewStore.make(
        fixture, firmwareProgress: progress, firmwareOutcome: outcome,
        bleWindow: ble ? BleUpdateWindow(endsAt: .now.addingTimeInterval(252)) : nil
    ))
    .environment(\.debugLaunch, DebugLaunch(seedsFirmwareImage: image))
}

#Preview("Idle") { previewFirmware() }
#Preview("File chosen") { previewFirmware(image: true) }
#Preview("Uploading") { previewFirmware(progress: .uploadingToRelay, image: true) }
#Preview("Car downloading") { previewFirmware(progress: .carDownloading(percent: 42), image: true) }
#Preview("Restarting") { previewFirmware(progress: .restarting, image: true) }
#Preview("Updated") { previewFirmware(outcome: .updated(FirmwareVersion(1, 3, 0))) }
#Preview("Rolled back") { previewFirmware(outcome: .rolledBack(to: FirmwareVersion(1, 2, 0))) }
#Preview("Not installed") { previewFirmware(outcome: .notInstalled, image: true) }
#Preview("Unconfirmed") { previewFirmware(outcome: .unconfirmed, image: true) }
#Preview("Downgrade rejected") { previewFirmware(outcome: .refused(.otaDowngradeRejected), image: true) }
#Preview("Unsafe state") { previewFirmware(outcome: .refused(.otaUnsafeState), image: true) }
#Preview("Invalid signature") { previewFirmware(outcome: .refused(.invalidSignature), image: true) }
#Preview("Cancelled") { previewFirmware(outcome: .cancelled, image: true) }
#Preview("Install blocked, running") { previewFirmware(.running, image: true) }
#Preview("Install blocked, low battery") { previewFirmware(.batteryLow, image: true) }
#Preview("Unreachable") { previewFirmware(.unreachable, image: true) }
#Preview("Bluetooth window open") { previewFirmware(ble: true) }
#Preview("Idle, dark") { previewFirmware(image: true).preferredColorScheme(.dark) }
#Preview("Largest accessibility size") { previewFirmware(.running, image: true).dynamicTypeSize(.accessibility5) }
#endif
