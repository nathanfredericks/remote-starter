#if DEBUG
import RemoteStarterKit
import SwiftUI

/// The compact controls shown while a scenario plays. Place it with `.safeAreaBar(edge: .top)`, which draws the bar background.
/// It shows nothing when no scenario is playing or the environment has no player.
public struct ScenarioPlayerBar: View {
    @Environment(\.scenarioPlayer) private var player

    public init() {}

    public var body: some View {
        if let player, let scenario = player.current {
            Bar(player: player, scenario: scenario)
        }
    }
}

private struct Bar: View {
    @Bindable var player: ScenarioPlayer
    let scenario: Scenario

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Scenario \(scenario.number)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(scenario.title)
                    .font(.headline)
                if let caption = player.caption {
                    Text(caption)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                if let failure = player.failures.last {
                    Text(failure)
                        .font(.footnote)
                        .foregroundStyle(.red)
                }
            }
            ProgressView(value: player.progress)
            HStack {
                switch player.state {
                case .paused:
                    Button("Resume", systemImage: "play.fill") { player.resume() }
                case .finished:
                    Button("Restart", systemImage: "arrow.counterclockwise") { player.restart() }
                default:
                    Button("Pause", systemImage: "pause.fill") { player.pause() }
                }
                Button("Stop", systemImage: "stop.fill", role: .destructive) { player.stop() }
                Spacer()
                Picker("Speed", selection: $player.timeScale) {
                    ForEach(ScenarioPlayer.timeScales, id: \.self) { scale in
                        Text("\(Int(scale))×").tag(scale)
                    }
                }
                .pickerStyle(.menu)
            }
            .labelStyle(.iconOnly)
            .buttonStyle(.bordered)
        }
        .padding()
    }
}

#Preview("Playing") {
    let player = ScenarioPreview.player()
    Color.clear
        .safeAreaBar(edge: .bottom) { ScenarioPlayerBar() }
        .environment(\.scenarioPlayer, player)
        .onAppear { player.play(Scenarios.all[3]) }
}

#Preview("Idle") {
    Color.clear
        .safeAreaBar(edge: .bottom) { ScenarioPlayerBar() }
        .environment(\.scenarioPlayer, ScenarioPreview.player())
}
#endif
