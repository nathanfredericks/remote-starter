#if DEBUG
import RemoteStarterKit
import SwiftUI

/// DEBUG-only scenario list. Home presents it from a DEBUG toolbar item.
/// Tapping a scenario starts it and dismisses the sheet, so the user watches Home.
public struct DebugScenariosView: View {
    @Environment(\.scenarioPlayer) private var player
    @Environment(\.dismiss) private var dismiss

    public init() {}

    public var body: some View {
        NavigationStack {
            Group {
                if let player {
                    ScenarioList(player: player, dismiss: { dismiss() })
                } else {
                    ContentUnavailableView(
                        "No Scenario Player",
                        systemImage: "play.slash",
                        description: Text("The app did not provide a scenario player.")
                    )
                }
            }
            .navigationTitle("Scenarios")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .scrollEdgeEffectStyle(.soft, for: .top)
    }
}

private struct ScenarioList: View {
    @Bindable var player: ScenarioPlayer
    let dismiss: () -> Void

    var body: some View {
        List {
            Section("Speed") {
                Picker("Speed", selection: $player.timeScale) {
                    ForEach(ScenarioPlayer.timeScales, id: \.self) { scale in
                        Text("\(Int(scale))×").tag(scale)
                    }
                }
                .pickerStyle(.segmented)
            }
            Section("Scenarios") {
                ForEach(player.scenarios) { scenario in
                    Button {
                        player.play(scenario)
                        dismiss()
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Scenario \(scenario.number)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            Text(scenario.title)
                                .font(.headline)
                                .foregroundStyle(.primary)
                            Text(scenario.summary)
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            }
        }
    }
}

#Preview("Scenarios") {
    DebugScenariosView()
        .environment(\.scenarioPlayer, ScenarioPreview.player())
}

#Preview("No player") {
    DebugScenariosView()
}
#endif
