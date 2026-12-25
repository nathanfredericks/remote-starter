import RemoteStarterKit
import SwiftUI

/// Siri's answer about the car. The title is always the lock state, because that is the question people ask. What else is
/// going on follows, then the time left in a run, fuel, range and battery. An old answer is grey throughout, with its age.
struct SiriStatusCard: View {
    let state: GlanceState
    var now: Date = .now
    @Environment(\.dynamicTypeSize) private var typeSize

    /// Grey for an old answer.
    private var tone: HierarchicalShapeStyle { state.isFresh(at: now) ? .primary : .secondary }
    /// Stacked over its value at accessibility sizes, a name goes grey so the value stands out.
    private var nameTone: HierarchicalShapeStyle { typeSize.isAccessibilitySize ? .secondary : tone }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 4) {
                title
                activity
                openDoors
            }
            .foregroundStyle(tone)
            // Before the first status there is nothing to list, only "No reading" three times.
            if state.isLoaded {
                VStack(alignment: .leading, spacing: 10) {
                    timeLeft
                    gauge(.fuel, value: state.fuelPercent.map(Formatting.percent), isLow: isFuelLow)
                    // A card is cut off at 400 pt, so large text keeps what matters most.
                    if !typeSize.isAccessibilitySize { gauge(.range, value: state.rangeKm.map(Formatting.kilometres)) }
                    if !typeSize.isAccessibilitySize || state.batteryIsLow {
                        gauge(.battery, value: state.batteryVolts.map(Formatting.volts), isLow: state.batteryIsLow)
                    }
                }
                .font(.title3)
            }
        }
        .siriCard()
    }

    // MARK: Lock state, and what else is going on

    private var title: some View {
        let label = state.isLoaded ? state.lockLabel(at: now) : state.headline(at: now)
        return VStack(alignment: .leading, spacing: 4) {
            Label(label.title, systemImage: label.symbolName)
                .font(.title.bold())
            if let age = state.ageText(at: now) {
                // The warning that the rest is old, so it isn't grey itself.
                Label(age, systemImage: "clock.arrow.circlepath")
                    .foregroundStyle(Color.primary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }

    /// Starting, Running or Driving.
    @ViewBuilder
    private var activity: some View {
        if state.isEngineActive(at: now) || state.vehicleState.isDriving {
            let label = state.headline(at: now)
            Label(label.title, systemImage: label.symbolName)
        }
    }

    /// A locked car with a door open isn't secure, so each open door is named under the lock state.
    @ViewBuilder
    private var openDoors: some View {
        if let doors = state.doors {
            ForEach(doors.openDoors, id: \.self) { door in
                let text = VitalsCopy.openMessage(for: door)
                Group {
                    if typeSize.isAccessibilitySize {
                        // The label style drops symbols at these sizes, and this one is a warning.
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            WarningSymbol()
                            Text(text)
                        }
                    } else {
                        Label { Text(text) } icon: { WarningSymbol() }
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(HomeCopy.warning(text))
            }
        }
    }

    // MARK: Rows

    @ViewBuilder
    private var timeLeft: some View {
        if let end = state.runEnd(at: now) {
            LabeledContent {
                Text(timerInterval: now...end, countsDown: true, showsHours: false)
                    .monospacedDigit()
                    .foregroundStyle(tone)
            } label: {
                Label(LiveActivityCopy.timeLeft, systemImage: "timer")
                    .foregroundStyle(nameTone)
            }
            .labeledContentStyle(SiriRowStyle())
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(LiveActivityCopy.timeLeft)
            // Whole minutes, so VoiceOver doesn't read a ticking clock.
            .accessibilityValue(HomeCopy.spokenMinutes(end.timeIntervalSince(now)))
        }
    }

    /// The same limit as the status card on Home.
    private var isFuelLow: Bool { state.fuelPercent.map(HomePresentation.isFuelLow) ?? false }

    /// `value` carries its unit. It is nil when there is no reading, and the appearance then says so.
    /// A low reading gets a warning symbol and a heavier weight, so it doesn't rely on colour.
    private func gauge(_ spot: CarSpot, value: String?, isLow: Bool = false) -> some View {
        let look = state.appearance(of: spot, at: now)
        let spoken = look.spokenValue ?? ""
        return LabeledContent {
            HStack(spacing: 6) {
                if isLow { WarningSymbol() }
                Text(value ?? spoken)
            }
            .fontWeight(isLow ? .semibold : .regular)
            .foregroundStyle(look.isDimmed ? .secondary : .primary)
        } label: {
            Label(look.label, systemImage: look.symbolName)
                .foregroundStyle(nameTone)
        }
        .labeledContentStyle(SiriRowStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(isLow ? HomeCopy.warning(look.label) : look.label)
        .accessibilityValue(spoken)
    }
}

/// What Siri shows before it starts or unlocks. The system draws the buttons, so nothing here looks like one: in this app a
/// symbol in a circle is a button.
struct SiriConfirmCard: View {
    nonisolated enum Question {
        case start(minutes: Int), unlock
    }

    let question: Question

    var body: some View {
        let card = content
        Label {
            VStack(alignment: .leading, spacing: 4) {
                Text(card.title)
                    .font(.title.bold())
                Text(card.detail)
                    .font(.title3)
                    .foregroundStyle(.secondary)
            }
        } icon: {
            Image(systemName: card.symbolName)
                .font(.title.bold())
        }
        .accessibilityElement(children: .combine)
        .siriCard()
    }

    private var content: (symbolName: String, title: String, detail: String) {
        switch question {
        case .start(let minutes): (VehicleCommand.Kind.start.symbolName, SiriCopy.startQuestion, SiriCopy.startDetail(minutes: minutes))
        case .unlock: (VehicleCommand.Kind.unlock.symbolName, SiriCopy.unlockQuestion, SiriCopy.unlockDetail)
        }
    }
}

// MARK: - Shared pieces

extension View {
    /// The full width and margins of a Siri card. Siri draws the background.
    fileprivate func siriCard() -> some View {
        labelStyle(SiriLabelStyle())
            .dynamicTypeSize(...DynamicTypeSize.accessibility2)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding()
    }
}

/// Orange sits on the symbol only, as on Home.
private struct WarningSymbol: View {
    var body: some View {
        Image(systemName: "exclamationmark.triangle.fill")
            .foregroundStyle(.orange)
    }
}

/// Every symbol in one column, so the words line up under the title. At accessibility sizes the symbols go and the words
/// get the whole width; otherwise "Unlocked" breaks in the middle.
private struct SiriLabelStyle: LabelStyle {
    @Environment(\.dynamicTypeSize) private var typeSize
    @ScaledMetric(relativeTo: .title) private var iconWidth = 32.0

    func makeBody(configuration: Configuration) -> some View {
        if typeSize.isAccessibilitySize {
            configuration.title
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                configuration.icon
                    .frame(width: iconWidth)
                configuration.title
            }
        }
    }
}

/// Name and value side by side, stacked at accessibility sizes so neither is squeezed.
private struct SiriRowStyle: LabeledContentStyle {
    @Environment(\.dynamicTypeSize) private var typeSize

    func makeBody(configuration: Configuration) -> some View {
        let isStacked = typeSize.isAccessibilitySize
        let layout = isStacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
        layout {
            configuration.label
                .frame(maxWidth: .infinity, alignment: .leading)
            configuration.content
                // A countdown takes all the width it is offered, so its digits need telling which side to sit on.
                .multilineTextAlignment(isStacked ? .leading : .trailing)
        }
    }
}

#if DEBUG
#Preview("Locked") { SiriStatusCard(state: GlanceFixture.locked.state()) }
#Preview("Unlocked") { SiriStatusCard(state: GlanceFixture.unlocked.state()) }
#Preview("Running") { SiriStatusCard(state: GlanceFixture.running.state()) }
#Preview("Door open") { SiriStatusCard(state: GlanceFixture.doorOpen.state()) }
#Preview("Low fuel") { SiriStatusCard(state: GlanceFixture.lowFuel.state()) }
#Preview("Offline") { SiriStatusCard(state: GlanceFixture.offline.state()) }
#Preview("Never loaded") { SiriStatusCard(state: GlanceFixture.neverLoaded.state()) }
#Preview("Largest text") { ScrollView { SiriStatusCard(state: GlanceFixture.lowFuel.state()) }.dynamicTypeSize(.accessibility5) }
#Preview("Start") { SiriConfirmCard(question: .start(minutes: 15)) }
#Preview("Unlock") { SiriConfirmCard(question: .unlock) }
#endif
