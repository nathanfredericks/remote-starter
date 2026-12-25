import RemoteStarterKit
import MapKit
import SwiftUI

struct FillUpDetailView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var confirmingRemoval = false
    @State private var removing = false
    @State private var removalFailed = false
    /// Why, under the alert that says so.
    @State private var failureReason = ""
    /// The relay gave no clear answer, so it may have deleted it.
    @State private var mayBeRemoved = false
    let refuelID: UUID
    /// Called after a delete succeeds. This screen is closing then, so the Fuel sheet plays the success haptic.
    let onDeleted: () -> Void
    @Environment(\.vehicleStore.fuel) private var fuel
    @State private var editing = false
    @State private var savedCount = 0
    /// Shown while this page closes. The list loses a deleted fill-up before that.
    @State private var lastListed: FillUp?

    private struct FillUp: Equatable {
        let refuel: Refuel
        /// The tank after it.
        let balance: FuelHistoryEntry?
    }

    private var listed: FillUp? {
        fuel.refuels.first { $0.id == refuelID }.map { refuel in
            FillUp(refuel: refuel, balance: fuel.history.first { $0.kind == .refuel && $0.relayID == refuel.relayID })
        }
    }

    private var refuel: Refuel? { (listed ?? lastListed)?.refuel }

    /// The fill-up was deleted, so there is nothing left to show here. An open alert or form comes first.
    private var isGone: Bool {
        listed == nil && lastListed != nil && !confirmingRemoval && !removalFailed && !editing
    }

    var body: some View {
        List {
            if let refuel {
                Section {
                    VStack(spacing: 4) {
                        Text(Formatting.currency(refuel.displayedCostCAD))
                            .font(.largeTitle.bold()).monospacedDigit()
                        if refuel.actualTotalCAD == nil { Text(FuelCopy.estimated).foregroundStyle(.secondary) }
                    }
                    .frame(maxWidth: .infinity)
                    .accessibilityElement(children: .combine)
                    .listRowBackground(Color.clear)
                }
                if refuel.location != nil {
                    Section {
                        Map(initialPosition: refuel.location.map { .camera(MapCamera(centerCoordinate: $0.coordinate.clCoordinate, distance: 1500)) } ?? .automatic) {
                            if let point = refuel.location {
                                Marker(refuel.displayedPlace ?? ZonesCopy.fillUpDetails, systemImage: "fuelpump.fill", coordinate: point.coordinate.clCoordinate)
                                    .tint(.gray)
                            }
                        }
                        .frame(height: 220)
                        .clipShape(.rect(cornerRadius: 22))
                        .accessibilityElement(children: .ignore)
                        .accessibilityLabel(refuel.displayedPlace.map { ZonesCopy.fillUpMapStation($0) } ?? ZonesCopy.fillUpsMapLabel)
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                    }
                }
                facts(refuel)
                if let balance = (listed ?? lastListed)?.balance { PurchaseBalance(entry: balance) }
                Section {
                    // One row, so the list draws no separator between the buttons.
                    VStack(spacing: 12) {
                        Button { editing = true } label: {
                            Label("Edit fill-up", systemImage: "pencil").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                        Button { Task { await openInMaps(refuel) } } label: {
                            Label(ZonesCopy.openInMaps, systemImage: "map.fill").frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.bordered)
                        .disabled(refuel.location == nil)
                        .accessibilityHint(refuel.location == nil ? TripsCopy.openInMapsUnavailable : "")
                    }
                    // A list row hides button icons by default.
                    .labelStyle(.titleAndIcon)
                } footer: {
                    if refuel.location == nil { Text(TripsCopy.openInMapsUnavailable) }
                }
                .controlSize(.large)
                .listRowBackground(Color.clear)
                Section {
                    Button("Delete fill-up", role: .destructive) { confirmingRemoval = true }
                        // An alert, not a confirmation dialog: the dialog is a popover with no Cancel, and this can't be undone.
                        .alert("Delete this fill-up?", isPresented: $confirmingRemoval) {
                            Button("Delete fill-up", role: .destructive) {
                                removing = true
                                Task {
                                    switch await fuel.deleteRefuel(id: refuelID) {
                                    case .done:
                                        // The list no longer has it, which closes this page.
                                        onDeleted()
                                        return
                                    case .failed(let error): failureReason = error.message.sentences
                                    case .unconfirmed:
                                        mayBeRemoved = true
                                        failureReason = FuelCopy.checkConnection
                                    }
                                    removing = false
                                    removalFailed = true
                                }
                            }
                            Button(FuelCopy.cancel, role: .cancel) {}
                        } message: {
                            Text("This cannot be undone. Your tank balance and later fuel costs will be recalculated.")
                        }
                }
            }
        }
        .disabled(removing)
        .onChange(of: listed, initial: true) { if let listed { lastListed = listed } }
        .onChange(of: isGone) { if isGone { dismiss() } }
        .alert(mayBeRemoved ? FuelCopy.deleteUnconfirmed : FuelCopy.deleteFailed, isPresented: $removalFailed) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(failureReason)
        }
        .sensoryFeedback(.error, trigger: removalFailed) { _, new in new }
        .navigationTitle(refuel?.date.formatted(.dateTime.month().day()) ?? ZonesCopy.fillUpDetails)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button(FuelCopy.edit) { editing = true }.disabled(refuel == nil || removing)
            }
        }
        .sheet(isPresented: $editing) { RefuelEditView(refuelID: refuelID) { savedCount += 1 } }
        .sensoryFeedback(.success, trigger: savedCount)
    }

    private func facts(_ refuel: Refuel) -> some View {
        Section {
            LabeledContent(ZonesCopy.station, value: refuel.displayedPlace ?? TripsCopy.unknownPlace)
            LabeledContent(ZonesCopy.date, value: refuel.date.formatted(.dateTime.weekday(.wide).month().day().hour().minute()))
            LabeledContent(ZonesCopy.litresLabel, value: refuel.displayedVolumeText)
            LabeledContent(ZonesCopy.perLitre, value: Formatting.centsPerLitre(refuel.displayedCentsPerLitre))
            LabeledContent(TripsCopy.priceZone, value: refuel.priceZone.displayName)
            if refuel.pctAfter > refuel.pctBefore {
                LabeledContent(FuelCopy.tankBefore, value: Formatting.percent(refuel.pctBefore))
                LabeledContent(FuelCopy.tankAfter, value: Formatting.percent(refuel.pctAfter))
            }
        } footer: {
            if refuel.isEstimated { Text("Automatically estimated from the fuel gauge and local price. You can correct either amount.") }
        }
        .monospacedDigit()
    }

    /// Opens the station by its Maps identifier when the fill-up has one, and the coordinate otherwise.
    private func openInMaps(_ refuel: Refuel) async {
        if let raw = refuel.stationID, let identifier = MKMapItem.Identifier(rawValue: raw),
           let item = try? await MKMapItemRequest(mapItemIdentifier: identifier).mapItem {
            item.openInMaps()
            return
        }
        guard let point = refuel.location else { return }
        let item = MKMapItem(location: CLLocation(latitude: point.lat, longitude: point.lon), address: nil)
        item.name = refuel.displayedPlace ?? ZonesCopy.fillUpDetails
        item.openInMaps()
    }
}

private struct PurchaseBalance: View {
    let entry: FuelHistoryEntry

    var body: some View {
        Section("Tank") {
            if let after = entry.balanceCAD {
                if let change = entry.deltaCAD {
                    LabeledContent("Value before", value: Formatting.currency(after - change))
                }
                LabeledContent("Value after", value: Formatting.currency(after))
            }
            LabeledContent("Average paid after fill-up", value: Formatting.unitPrice(entry.averageCentsPerLitre))
        }
    }
}
