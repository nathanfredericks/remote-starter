import RemoteStarterKit
import SwiftUI

/// The Service sheet: oil change tracking.
struct ServiceView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.dismiss) private var dismiss
    @State private var isLogging = false
    @State private var loadFailed = false
    @State private var savedCount = 0

    var body: some View {
        NavigationStack {
            // A ZStack, so the old and new screens fade over each other instead of sharing the height.
            ZStack { content }
                .animation(.sheetFade, value: loadFailed)
                .animation(.sheetFade, value: store.maintenancePresentation?.status)
                .navigationTitle(ServiceCopy.title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { SheetCloseButton { dismiss() } }
        }
        .scrollsUnderBar(at: .top)
        // On opening, and again when the relay comes back.
        .task(id: store.connection.isRelayBlocked) {
            if !loadFailed || !store.connection.isRelayBlocked { await load() }
        }
        .sheet(isPresented: $isLogging) { LogOilChangeView { savedCount += 1 } }
        .sensoryFeedback(.success, trigger: savedCount)
    }

    private func load() async {
        loadFailed = false
        await store.loadMaintenance()
        // The relay came or went meanwhile, and the next load says how it went.
        guard !Task.isCancelled else { return }
        if store.maintenancePresentation == nil { loadFailed = true }
    }

    @ViewBuilder
    private var content: some View {
        if let presentation = store.maintenancePresentation {
            if presentation.status == .neverLogged {
                ContentUnavailableView {
                    Label(ServiceCopy.neverLogged.title, systemImage: "wrench.and.screwdriver")
                } description: {
                    if let detail = ServiceCopy.neverLogged.detail { Text(detail) }
                } actions: {
                    Button(ServiceCopy.logOilChange) { isLogging = true }
                        .buttonStyle(.borderedProminent)
                }
            } else {
                OilChangeForm(presentation: presentation) { isLogging = true }
            }
        } else if loadFailed {
            ContentUnavailableView {
                Label(ServiceCopy.loadFailed, systemImage: "wrench.and.screwdriver")
            } description: {
                Text(store.connection.loadFailureAdvice)
            } actions: {
                Button(ServiceCopy.retry) { Task { await load() } }
                    .buttonStyle(.borderedProminent)
            }
        } else {
            ProgressView(ServiceCopy.loading)
        }
    }
}

private struct OilChangeForm: View {
    let presentation: MaintenancePresentation
    let log: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var motion: Animation { .sheet(reduceMotion: reduceMotion) }

    var body: some View {
        Form {
            Section {
                LabeledContent(ServiceCopy.odometer) { value(presentation.odometerKm) }
                LabeledContent(ServiceCopy.lastOilChange) { value(presentation.lastOilChangeKm) }
                LabeledContent(ServiceCopy.interval) { value(presentation.intervalKm) }
                LabeledContent(ServiceCopy.untilNextChange) {
                    if let text = ServiceCopy.untilNextText(for: presentation) {
                        HStack(spacing: 6) {
                            if let symbol = ServiceCopy.untilNextSymbol(for: presentation) {
                                Image(systemName: symbol)
                                    .foregroundStyle(Color.orange)
                                    .accessibilityHidden(true)
                            }
                            Text(text)
                                .rollingDigits(text)
                        }
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(ServiceCopy.untilNextSpoken(for: presentation) ?? text)
                    } else {
                        Text(ServiceCopy.unknown)
                    }
                }
            } header: {
                Text(ServiceCopy.oilChange)
            } footer: {
                if presentation.status == .odometerUnknown { Text(ServiceCopy.odometerUnknownFootnote) }
            }
            if let since = presentation.kmSinceChange {
                Section {
                    VStack(alignment: .leading, spacing: 8) {
                        LabeledContent(ServiceCopy.drivenSinceChange) { Text(Formatting.kilometres(since)).rollingDigits(since) }
                        Gauge(value: presentation.fraction) { EmptyView() }
                            .gaugeStyle(.linearCapacity)
                            .tint(presentation.isWarning ? Color.orange : Color.green)
                            .animation(motion, value: presentation.fraction)
                    }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(ServiceCopy.drivenSinceChange)
                    .accessibilityValue(ServiceCopy.drivenOfInterval(since: since, interval: presentation.intervalKm))
                    if let status = ServiceCopy.status(for: presentation) {
                        Label {
                            Text(status.title)
                                .homeTextSwap(status.title)
                        } icon: {
                            Image(systemName: status.symbolName)
                                .foregroundStyle(presentation.isWarning ? Color.orange : Color.green)
                                .contentTransition(.symbolEffect(.replace))
                        }
                        .animation(motion, value: status.title)
                    }
                }
            }
            Section {
                Button(ServiceCopy.logOilChange, action: log)
            }
        }
        .animation(motion, value: presentation.kmSinceChange)
        .animation(motion, value: presentation.odometerKm)
    }

    private func value(_ km: Int?) -> some View {
        Text(km.map(Formatting.kilometres) ?? ServiceCopy.unknown)
            .rollingDigits(km)
    }
}

/// The Log oil change form. The odometer starts at the car's reading and the interval is optional.
struct LogOilChangeView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var draft = OilChangeDraft(odometerKm: nil)
    @State private var isSaving = false
    @State private var failure: String?
    @State private var failureCount = 0
    @FocusState private var focused: Field?

    /// Called after a successful save, just before the sheet dismisses. The presenter fires the saved haptic.
    var onSaved: () -> Void = {}

    private enum Field { case odometer, interval }

    private var currentInterval: Int { store.maintenance?.oilIntervalKm ?? Maintenance.defaultIntervalKm }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    LabeledContent(ServiceCopy.odometer) {
                        kilometreField(ServiceCopy.odometer, value: $draft.odometerKm, prompt: 0, field: .odometer)
                    }
                    LabeledContent(ServiceCopy.newInterval) {
                        kilometreField(ServiceCopy.newInterval, value: $draft.intervalKm, prompt: currentInterval, field: .interval)
                    }
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        if let failure { WarningFootnote(text: failure, tint: .red).transition(.lineAbove) }
                        Text(ServiceCopy.intervalFootnote(current: currentInterval))
                    }
                }
            }
            .animation(.sheet(reduceMotion: reduceMotion), value: failure)
            .navigationTitle(ServiceCopy.formTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(ServiceCopy.cancel, role: .cancel) { dismiss() }
                        .disabled(isSaving)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if isSaving {
                        ProgressView()
                    } else {
                        Button(ServiceCopy.save) { save() }
                            .disabled(!draft.isValid)
                    }
                }
                ToolbarItemGroup(placement: .keyboard) {
                    Spacer()
                    Button(ServiceCopy.keyboardDone) { focused = nil }
                }
            }
            .interactiveDismissDisabled(isSaving)
        }
        .scrollsUnderBar(at: .top)
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
        .onAppear { draft.odometerKm = store.odometerKm }
        .task {
            // Once the sheet is up. A field that gets the focus while the sheet opens has a keyboard without the Done bar.
            try? await Task.sleep(for: .milliseconds(600))
            if focused == nil { focused = .odometer }
        }
        .sensoryFeedback(.error, trigger: failureCount)
    }

    private func kilometreField(_ label: String, value: Binding<Int?>, prompt: Int, field: Field) -> some View {
        HStack(spacing: 4) {
            TextField(label, value: value, format: .number.grouping(.never), prompt: Text(prompt, format: .number.grouping(.never)))
                .keyboardType(.numberPad)
                .multilineTextAlignment(.trailing)
                .focused($focused, equals: field)
                .accessibilityLabel(ServiceCopy.spokenKilometreUnit)
            FieldUnit(symbol: ServiceCopy.kilometreSymbol)
        }
    }

    private func save() {
        isSaving = true
        failure = nil
        Task {
            let error = await store.logOilChange(draft)
            isSaving = false
            if let error {
                let message = error == .timeoutUnknown ? FuelCopy.changeUnconfirmed : error.message.sentences
                failure = message
                failureCount += 1
                announce(message)
            } else {
                onSaved()
                dismiss()
            }
        }
    }
}

#if DEBUG
// MARK: - Previews

private func previewService(_ maintenance: PreviewMaintenance) -> some View {
    ServiceView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked, maintenance: maintenance))
}

#Preview("Normal") { previewService(.normal) }
#Preview("Due soon") { previewService(.dueSoon) }
#Preview("Overdue") { previewService(.overdue) }
#Preview("Never logged") { previewService(.never) }
#Preview("Odometer unknown") { previewService(.odometerUnknown) }
#Preview("Overdue, dark") { previewService(.overdue).preferredColorScheme(.dark) }
#Preview("Due soon, largest accessibility size") { previewService(.dueSoon).dynamicTypeSize(.accessibility5) }
#Preview("Log oil change") {
    LogOilChangeView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked))
}
#Preview("Log oil change, largest accessibility size") {
    LogOilChangeView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked)).dynamicTypeSize(.accessibility5)
}
#endif
