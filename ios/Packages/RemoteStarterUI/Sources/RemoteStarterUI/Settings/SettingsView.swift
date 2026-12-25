import RemoteStarterKit
import SwiftUI

enum SettingsRoute: Hashable {
    case firmware
}

/// The Settings sheet. It builds its model from the environment, then hands it to `SettingsForm`.
struct SettingsView: View {
    @Environment(\.settingsPersistence) private var settings
    @Environment(\.connectionTester) private var tester
    @Environment(\.signingKeyGenerator) private var keyGenerator
    @Environment(\.notificationPermission) private var permission
    /// DEBUG launches use this to open the Firmware screen straight away.
    var startsOnFirmware = false

    var body: some View {
        SettingsForm(
            model: SettingsModel(settings: settings, tester: tester, keyGenerator: keyGenerator, permission: permission),
            startsOnFirmware: startsOnFirmware
        )
    }
}

private struct SettingsForm: View {
    @State private var model: SettingsModel
    @State private var path: [SettingsRoute]
    @State private var confirmsRegenerate = false
    @State private var confirmsReset = false
    @State private var isResetting = false
    @State private var askedForNotifications = false
    @State private var typedPrice: Double?? = nil
    @Environment(\.vehicleStore) private var store
    @Environment(\.appStateController) private var appState
    @Environment(\.locationAccess) private var locationAccess
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    @Environment(\.debugLaunch) private var debugLaunch
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @FocusState private var field: ConnectionField?
    @AccessibilityFocusState private var resultFocused: Bool

    private enum ConnectionField { case relay, token, device }

    init(model: SettingsModel, startsOnFirmware: Bool) {
        self.model = model
        self.path = startsOnFirmware ? [.firmware] : []
    }

    // The destructive confirmations are alerts, not confirmation dialogs: on iOS 26 a dialog anchored to a view is a popover
    // with no Cancel, and these can't be undone, so each shows Cancel beside the destructive button.
    var body: some View {
        NavigationStack(path: $path) {
            ScrollViewReader { proxy in
                Form {
                    connectionSection
                    signingKeySection
                    regenerateSection
                    notificationsSection
                    AppSettingsSections(typedPrice: $typedPrice, savePrice: { savePrice() })
                    firmwareSection
                    aboutSection
                    resetSection.id("reset")
                }
                // Each of these adds or removes rows.
                .animation(.sheet(reduceMotion: reduceMotion), value: model.test)
                .animation(.sheet(reduceMotion: reduceMotion), value: model.publicKeyHex)
                .animation(.sheet(reduceMotion: reduceMotion), value: model.failedKeySaves)
                // Not for the check on opening, which would slide a wrong button away every time.
                .animation(askedForNotifications ? .sheet(reduceMotion: reduceMotion) : nil, value: model.notifications)
                .animation(.sheet(reduceMotion: reduceMotion), value: locationAccess?.isAlways)
                .task { await debugScroll(proxy) }
            }
            .navigationTitle(HomeCopy.settings)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { SheetCloseButton { dismiss() } }
            .navigationDestination(for: SettingsRoute.self) { route in
                switch route {
                case .firmware: FirmwareView()
                }
            }
        }
        .scrollsUnderBar(at: .top)
        // The form's own grey, because the room of the keyboard is empty for a moment when it leaves.
        .presentationBackground(Color(.systemGroupedBackground))
        // Also on every return: turning notifications on in iOS Settings doesn't restart the app.
        .task(id: scenePhase) { if scenePhase == .active { await model.refreshNotifications() } }
        .task {
            if debugLaunch.confirmsReset {
                try? await Task.sleep(for: .milliseconds(800))
                confirmsReset = true
            }
        }
        .onDisappear {
            if isResetting {
                // Once the sheet is gone, so nobody sees its settings go back to their defaults.
                store.clearActivity()
                appState.resetApp()
            } else {
                model.commit()
                savePrice()
            }
        }
        // Test connection saves a changed setup. The store then forgets the old relay's prices, which the form shows, or
        // drops them if they were still loading.
        .onChange(of: needsPrices) { _, needed in
            if needed { Task { await store.fuel.load() } }
        }
        // Not on the section, where each row would play it.
        .sensoryFeedback(.success, trigger: model.test) { _, new in new == .ok }
        .sensoryFeedback(.error, trigger: model.test) { _, new in new.isFailure }
        .sensoryFeedback(.error, trigger: model.failedKeySaves) { _, new in new > 0 }
        .onChange(of: model.failedKeySaves) { _, new in if new > 0 { announce(SettingsCopy.keyNotSaved) } }
        .alert(SettingsCopy.regenerateTitle, isPresented: $confirmsRegenerate) {
            Button(SettingsCopy.regenerateKey, role: .destructive) { model.regenerateKey() }
            Button(SettingsCopy.cancel, role: .cancel) {}
        } message: {
            Text(SettingsCopy.regenerateMessage)
        }
        .alert(SettingsCopy.resetTitle, isPresented: $confirmsReset) {
            Button(SettingsCopy.resetApp, role: .destructive) {
                isResetting = true
                dismiss()
            }
            Button(SettingsCopy.cancel, role: .cancel) {}
        } message: {
            Text(SettingsCopy.resetMessage)
        }
    }

    /// The setup on screen works, and its prices aren't here. A reset forgets them too, but leaves no setup to ask.
    private var needsPrices: Bool { model.test == .ok && !store.fuel.hasLoaded && !isResetting }

    /// Typing the fuel price is finished: the field lost focus, or the sheet closed. A reset forgets the settings, so
    /// nothing is saved after it.
    private func savePrice() {
        guard let typed = typedPrice, !isResetting else { return }
        typedPrice = nil
        var settings = store.appSettings
        settings.manualFuelPrice = ManualFuelPrice.afterTyping(typed, old: settings.manualFuelPrice)
        store.saveSettings(settings)
    }

    /// DEBUG launches jump to a section. A Form is lazy, so the first jump lands short of rows it hasn't measured yet:
    /// the jump runs twice, the second once the rows in between exist.
    private func debugScroll(_ proxy: ScrollViewProxy) async {
        let target: String? = if debugLaunch.scrollsSettingsToBottom {
            "reset"
        } else {
            switch debugLaunch.sheet {
            case .settingsRun: "run"
            case .settingsClimate: "climate"
            case .settingsFuel: "fuel"
            case .settingsReminders: "reminders"
            default: nil
            }
        }
        guard let target else { return }
        // Only .top and .bottom land true in a List: other anchors land far off. The ids sit on the section headers.
        let anchor = target == "reset" ? UnitPoint.bottom : UnitPoint.top
        // Unanimated, so each pass finishes before the next measures the rows it has just revealed.
        for _ in 0..<2 {
            try? await Task.sleep(for: .milliseconds(700))
            proxy.scrollTo(target, anchor: anchor)
        }
    }

    // MARK: Connection

    private var connectionSection: some View {
        Section(SettingsCopy.connection) {
            LabeledField(title: SettingsCopy.relayAddress) {
                RelayAddressField(text: $model.relayURL) { field = .token }
                    .focused($field, equals: .relay)
                    .submitLabel(.next)
            }
            LabeledField(title: SettingsCopy.token) {
                TokenField(text: $model.token) { field = .device }
                    .focused($field, equals: .token)
                    .submitLabel(.next)
            }
            LabeledField(title: SettingsCopy.deviceID) {
                DeviceIDField(text: $model.deviceID) { field = nil }
                    .focused($field, equals: .device)
                    .submitLabel(.done)
            }
            Button {
                field = nil
                Task { await model.runTest() }
            } label: {
                // Not a LabeledContent: its label stays black in a button, also in a dimmed one.
                HStack {
                    Text(model.test == .testing ? SettingsCopy.testing : SettingsCopy.testConnection)
                    if model.test == .testing {
                        Spacer()
                        ProgressView()
                    }
                }
            }
            .disabled(!model.canTest)
            .accessibilityHint(model.canTest ? "" : SettingsCopy.testNeedsFields)
            if let message = model.test.message {
                ConnectionResultRow(state: model.test, message: message)
                    .accessibilityFocused($resultFocused)
            }
        }
        .onChange(of: model.test) { _, new in
            // The result appears below the button, so move VoiceOver to it. The row reads its own words.
            resultFocused = new.message != nil
        }
    }

    // MARK: Signing key

    private var signingKeySection: some View {
        Section {
            if let hex = model.publicKeyHex {
                PublicKeyBlock(hex: hex)
            } else {
                LabeledContent(SettingsCopy.publicKey, value: SettingsCopy.noKeyYet)
                Button(SettingsCopy.createKey) { model.createKey() }
            }
        } header: {
            Text(SettingsCopy.signingKey)
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                Text(SettingsCopy.signingKeyFootnote)
                if model.failedKeySaves > 0 { WarningFootnote(text: SettingsCopy.keyNotSaved, tint: .red) }
            }
        }
    }

    @ViewBuilder
    private var regenerateSection: some View {
        if model.publicKeyHex != nil {
            Section {
                Button(SettingsCopy.regenerateKey, role: .destructive) { confirmsRegenerate = true }
            } footer: {
                Text(SettingsCopy.regenerateFootnote)
            }
        }
    }

    // MARK: Notifications

    private var notificationsSection: some View {
        Section {
            LabeledContent(SettingsCopy.notificationsStatus) {
                let status = SettingsCopy.notificationStatus(model.notifications)
                Text(status).homeTextSwap(status)
            }
            switch model.notifications {
            case .denied:
                Button(SettingsCopy.openSettings) {
                    askedForNotifications = true
                    if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                }
            case .notDetermined:
                Button(SettingsCopy.allowNotifications) {
                    askedForNotifications = true
                    Task { await model.requestNotifications() }
                }
            case .authorized:
                EmptyView()
            }
        } header: {
            Text(SettingsCopy.notifications)
        } footer: {
            if model.notifications == .denied { Text(SettingsCopy.notificationsDeniedFootnote) }
        }
    }

    // MARK: Firmware, About, Reset

    private var firmwareSection: some View {
        Section {
            NavigationLink(value: SettingsRoute.firmware) {
                LabeledContent(SettingsCopy.firmware, value: store.firmwareVersion?.description ?? FirmwareCopy.versionUnknown)
            }
        }
    }

    private var aboutSection: some View {
        Section {
            LabeledContent(SettingsCopy.version, value: AppInfo.version)
            LabeledContent(SettingsCopy.build, value: AppInfo.build)
        } header: {
            Text(SettingsCopy.about)
        } footer: {
            Text(SettingsCopy.aboutFootnote)
        }
    }

    private var resetSection: some View {
        Section {
            Button(SettingsCopy.resetApp, role: .destructive) { confirmsReset = true }
        }
    }
}

#if DEBUG
// MARK: - Previews

private func previewSettings(
    _ result: ConnectionTestResult? = nil,
    permission: NotificationAuthorization = .authorized,
    key: Bool = true
) -> some View {
    let settings = InMemorySettingsPersistence(
        configuration: RelayConfiguration(
            relayURL: "https://relay.example.com", token: "sample-token", deviceIDHex: "a1b2c3d4e5f60718"
        ),
        onboardingComplete: true
    )
    return SettingsView()
        .environment(\.settingsPersistence, settings)
        .environment(\.connectionTester, MockConnectionTester(forced: result, delay: .milliseconds(300)))
        .environment(\.signingKeyGenerator, MockSigningKeyGenerator(existing: key ? Data(repeating: 7, count: 32) : nil))
        .environment(\.notificationPermission, MockNotificationPermission(status: permission))
}

#Preview("Settings") { previewSettings() }
#Preview("Notifications denied") { previewSettings(permission: .denied) }
#Preview("Notifications not asked") { previewSettings(permission: .notDetermined) }
#Preview("No signing key") { previewSettings(key: false) }
#Preview("Dark") { previewSettings().preferredColorScheme(.dark) }
#Preview("Largest accessibility size") { previewSettings().dynamicTypeSize(.accessibility5) }
#endif
