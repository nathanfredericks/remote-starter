import RemoteStarterKit
import SwiftUI

struct RefuelEditView: View {
    let refuelID: UUID?
    @State private var purchaseDate = Date.now
    @State private var requestID = UUID()
    @State private var saving = false
    /// Called after a save or a go-back-to-estimate succeeds, so the presenter can give the success haptic as the sheet closes.
    var onSaved: () -> Void = {}
    @Environment(\.vehicleStore.fuel) private var fuel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var draft = RefuelEditDraft()
    @State private var loaded = false
    @State private var failure: String?
    @State private var failures = 0
    /// The relay gave no clear answer, so it may have the save. It stays true, because a later failure doesn't rule that out.
    @State private var mayBeSaved = false
    /// The invalid fields that say so. "0" may become "0.50", so they wait until typing pauses or the field is left.
    @State private var flagged: Set<Field> = []
    @FocusState private var focus: Field?

    private enum Field { case litres, total }

    private var refuel: Refuel? { fuel.refuels.first { $0.id == refuelID } }
    /// The fields whose number can't be saved.
    private var invalid: Set<Field> {
        var fields: Set<Field> = []
        if !draft.litresText.isEmpty && !draft.litresIsValid { fields.insert(.litres) }
        if !draft.totalText.isEmpty && !draft.totalIsValid { fields.insert(.total) }
        return fields
    }
    private var litresInvalid: Bool { flagged.contains(.litres) }
    private var totalInvalid: Bool { flagged.contains(.total) }
    /// The total's unit in words. VoiceOver says the row's own label first: "Total paid, Canadian Dollar".
    private var spokenTotalUnit: String { Locale.current.localizedString(forCurrencyCode: "CAD") ?? "CAD" }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    if refuelID == nil {
                        DatePicker("Purchased", selection: $purchaseDate, in: ...Date.now)
                            .disabled(saving)
                    }
                    LabeledContent(FuelCopy.amountPaid) {
                        HStack(spacing: 0) {
                            FieldUnit(symbol: "$")
                            numberField(
                                .total, label: FuelCopy.amountPaid, text: $draft.totalText,
                                prompt: Text(refuel?.estimatedCostCAD ?? 0, format: .number.precision(.fractionLength(2))),
                                hint: totalInvalid ? FuelCopy.amountInvalid : ""
                            )
                        }
                    }
                    // At accessibility sizes the row is only as wide as its words.
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
                    .onTapGesture { focus = .total }
                    LabeledContent(FuelCopy.litres) {
                        HStack(spacing: 4) {
                            numberField(
                                .litres, label: FuelCopy.litres, text: $draft.litresText,
                                prompt: Text(refuel?.estimatedLitres ?? 0, format: .number.precision(.fractionLength(1))),
                                hint: litresInvalid ? FuelCopy.litresInvalid : ""
                            )
                            FieldUnit(symbol: UnitVolume.liters.symbol)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
                    .onTapGesture { focus = .litres }
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        Group {
                            if litresInvalid { WarningFootnote(text: FuelCopy.litresInvalid, tint: .red) }
                            if totalInvalid { WarningFootnote(text: FuelCopy.amountInvalid, tint: .red) }
                            if let failure { WarningFootnote(text: failure, tint: .red) }
                        }
                        .transition(.lineAbove)
                        Text("Enter the amount paid, litres, or both. Missing details are estimated when possible.")
                    }
                }
                // With other values the relay would take it for another fill-up, and could then have both.
                .disabled(refuelID == nil && mayBeSaved)
                if let refuelID, let refuel, !refuel.isEstimated, refuel.pctAfter > refuel.pctBefore {
                    Section {
                        Button(FuelCopy.useEstimate) {
                            Task {
                                guard !saving else { return }
                                saving = true
                                failure = nil
                                finish(await fuel.clearRefuelReceipt(id: refuelID))
                            }
                        }
                        .disabled(saving)
                    }
                }
            }
            .animation(.sheet(reduceMotion: reduceMotion), value: failure)
            .animation(.sheet(reduceMotion: reduceMotion), value: flagged)
            .interactiveDismissDisabled(saving)
            .navigationTitle(refuelID == nil ? String(localized: "Add fill-up") : String(localized: "Edit fill-up"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button(FuelCopy.cancel) { dismiss() }.disabled(saving) }
                ToolbarItem(placement: .confirmationAction) {
                    if saving {
                        ProgressView()
                    } else {
                        Button(FuelCopy.save) {
                            Task {
                                guard !saving else { return }
                                saving = true
                                failure = nil
                                if let refuelID {
                                    finish(await fuel.updateRefuel(id: refuelID, draft: draft))
                                } else {
                                    finish(await fuel.addRefuel(date: purchaseDate, draft: draft, requestID: requestID))
                                }
                            }
                        }
                        .disabled(!draft.isValid)
                    }
                }
                ToolbarItemGroup(placement: .keyboard) {
                    Spacer()
                    Button(ServiceCopy.keyboardDone) { focus = nil }
                }
            }
            .onAppear {
                guard !loaded, let refuel else { return }
                loaded = true
                draft = refuel.isEstimated ? RefuelEditDraft() : RefuelEditDraft(refuel: refuel)
            }
            .task {
                // Once the sheet is up. A field that gets the focus while the sheet opens has a keyboard without the Done bar.
                try? await Task.sleep(for: .milliseconds(600))
                if focus == nil { focus = .total }
            }
            .task(id: draft) {
                flagged.formIntersection(invalid)
                try? await Task.sleep(for: .seconds(1))
                if !Task.isCancelled { flagged = invalid }
            }
            .onChange(of: focus) { flagged = invalid }
            .onChange(of: draft) { requestID = UUID() }
            .onChange(of: purchaseDate) { requestID = UUID() }
            .onChange(of: litresInvalid) { _, invalid in if invalid { announce(FuelCopy.litresInvalid) } }
            .onChange(of: totalInvalid) { _, invalid in if invalid { announce(FuelCopy.amountInvalid) } }
            .sensoryFeedback(.error, trigger: failures)
        }
        .scrollsUnderBar(at: .top)
        // At accessibility sizes half the screen holds only the date.
        .presentationDetents(typeSize.isAccessibilitySize ? [.large] : [.medium, .large])
        .presentationBackground(Color(.systemGroupedBackground))
    }

    /// A field as wide as its number, so the unit stays against it, on whichever side the row puts them. Sized to its own
    /// text, the field would stay as wide as its prompt. A tap anywhere in its row edits it.
    ///
    /// While it saves, the number stands there as plain text. The field keeps the focus behind it, because without it the
    /// keyboard would go away and the sheet would drop to half height just before it closes.
    private func numberField(_ field: Field, label: String, text: Binding<String>, prompt: Text, hint: String) -> some View {
        (text.wrappedValue.isEmpty ? prompt.foregroundStyle(Color(.placeholderText)) : Text(text.wrappedValue))
            .lineLimit(1)
            .opacity(saving ? 1 : 0)
            .overlay {
                TextField(label, text: typed(text), prompt: prompt)
                    .keyboardType(.decimalPad)
                    .multilineTextAlignment(.trailing)
                    .focused($focus, equals: field)
                    .accessibilityLabel(spokenTotalUnit, isEnabled: field == .total)
                    .accessibilityHint(hint)
                    // Room for the cursor, to the left of the number.
                    .padding(.leading, -20)
                    .opacity(saving ? 0 : 1)
            }
    }

    /// Text that typing can't change while it saves.
    private func typed(_ text: Binding<String>) -> Binding<String> {
        Binding(get: { text.wrappedValue }, set: { if !saving { text.wrappedValue = $0 } })
    }

    /// The form stays busy until the sheet is gone, unless the change failed.
    private func finish(_ change: RefuelChange) {
        let isNew = refuelID == nil
        let message: String
        switch change {
        case .done:
            dismiss()
            onSaved()
            return
        case .failed(let error) where !mayBeSaved:
            message = FuelCopy.saveFailed(error, isNew: isNew)
        case .failed, .unconfirmed:
            mayBeSaved = true
            message = isNew ? FuelCopy.saveUnconfirmed : FuelCopy.changeUnconfirmed
        }
        saving = false
        focus = nil
        failure = message
        failures += 1
        announce(message)
    }
}
