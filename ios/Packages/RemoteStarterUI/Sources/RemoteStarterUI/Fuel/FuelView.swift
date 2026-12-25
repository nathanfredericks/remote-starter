import RemoteStarterKit
import SwiftUI

enum FuelTab: String, CaseIterable, Identifiable {
    case tank, costs, zones
    var id: String { rawValue }
    var title: String { self == .tank ? String(localized: "Tank") : self == .costs ? ZonesCopy.costs : ZonesCopy.zones }
}

struct FuelView: View {
    @Environment(\.vehicleStore.fuel) private var fuel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.debugLaunch) private var debugLaunch
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var tab: FuelTab
    @State private var mode: FillUpsMode
    @State private var path: [UUID]
    @State private var editing: RefuelSheetID?
    @State private var adding = false
    @State private var savedCount = 0
    /// The relay's number for the fill-up whose form opens on top.
    private let refuelToEdit: UInt64?

    init(debug: DebugLaunch.Sheet? = nil, editing refuelToEdit: UInt64? = nil) {
        self.refuelToEdit = refuelToEdit
        _tab = State(initialValue: debug == .fuelZones ? .zones : debug == .fuelFillUpMap ? .costs : .tank)
        _mode = State(initialValue: debug == .fuelFillUpMap ? .map : .list)
        _path = State(initialValue: [])
        _editing = State(initialValue: nil)
    }

    /// A list inside another view gets 8 points beside the camera in landscape, not the 16 of a list of its own. The rest
    /// keeps its cards in line with the tabs.
    private var listMargin: CGFloat { verticalSizeClass == .compact ? 8 : 0 }

    var body: some View {
        NavigationStack(path: $path) {
            // One view around the tabs, so the picker below stays the same picker when the tab changes.
            ZStack {
                switch tab {
                case .tank:
                    TankTab(onFillUpDeleted: { savedCount += 1 })
                        .safeAreaPadding(.horizontal, listMargin)
                case .costs:
                    FuelCostsTab(mode: $mode, series: debugLaunch.sheet == .fuelFillUpMap ? .fillUps : .totalUsed)
                        .safeAreaPadding(.horizontal, listMargin)
                case .zones: FuelZonesTab()
                }
            }
            .safeAreaBar(edge: .top) {
                Picker(FuelCopy.section, selection: $tab) {
                    ForEach(FuelTab.allCases) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented)
                // The switch is see-through, and a row passing behind it would run into its words.
                .background(Color(.systemGroupedBackground), in: .capsule)
                .padding(.horizontal, 16)
                .padding(.bottom, 8)
            }
            .navigationTitle(FuelCopy.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                SheetCloseButton { dismiss() }
                if tab != .zones {
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Add fill-up", systemImage: "plus") { adding = true }
                    }
                }
            }
            .navigationDestination(for: UUID.self) { id in FillUpDetailView(refuelID: id, onDeleted: { savedCount += 1 }) }
        }
        .scrollsUnderBar(at: .top)
        .sheet(isPresented: $adding) { RefuelEditView(refuelID: nil) { savedCount += 1 } }
        .sheet(item: $editing) { item in RefuelEditView(refuelID: item.id) { savedCount += 1 } }
        .sensoryFeedback(.success, trigger: savedCount)
        .task {
            await fuel.load()
            guard let latest = fuel.refuels.max(by: { $0.date < $1.date }) else { return }
            switch debugLaunch.sheet {
            case .fuelFillUpDetail: path = [latest.id]
            case .refuelEdit: editing = RefuelSheetID(id: latest.id)
            default: break
            }
        }
        // As soon as the fill-up is in the list. The load above goes on to look up gas stations, which can take a while.
        .task(id: requestedRefuel) { if let id = requestedRefuel { editing = RefuelSheetID(id: id) } }
    }

    private var requestedRefuel: UUID? {
        guard let refuelToEdit else { return nil }
        return fuel.refuels.first { $0.relayID == refuelToEdit }?.id
    }
}

/// Wraps a fill-up id so a sheet can be presented for it.
struct RefuelSheetID: Identifiable, Hashable {
    let id: UUID
}
