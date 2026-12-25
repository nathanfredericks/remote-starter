#if DEBUG
import RemoteStarterKit
import SwiftUI

/// A debug gallery of the widget states on one page. Opened with `-DebugOpenSheet lockScreen`.
/// Whole Lock Screens first, then every choice in every state, the controls, and Siri's cards.
/// Widgets have the sizes the Lock Screen gives them on this phone. The labels are for developers, so they aren't translated.
struct LockScreenGallery: View {
    @State private var now = Date.now
    @State private var sizes = AccessorySizes(screenWidth: 393)

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 32) {
                Text(verbatim: "Lock Screen")
                    .font(.largeTitle.bold())
                    .accessibilityAddTraits(.isHeader)
                section("Examples") {
                    ForEach(Example.all) { ExampleScreen(example: $0, sizes: sizes, now: now) }
                }
                ForEach(GlanceFixture.allCases) { fixture in
                    section(fixture.name) { StateCard(state: fixture.state(now: now), sizes: sizes, now: now) }
                }
                section("Every choice in the wide widget") {
                    SmallCircles(state: GlanceFixture.locked.state(now: now), sizes: sizes, now: now)
                    SmallCircles(state: GlanceFixture.offline.state(now: now), sizes: sizes, now: now)
                }
                section("After a tap") { AfterATap(sizes: sizes, now: now) }
                section("Always On") { alwaysOn }
                section("Controls") { ControlsCard() }
                section("Siri answers") {
                    ForEach(GlanceFixture.allCases) { fixture in
                        siriCard(fixture.name) { SiriStatusCard(state: fixture.state(now: now), now: now) }
                    }
                }
                section("Siri asks first") {
                    siriCard("Start") { SiriConfirmCard(question: .start(minutes: RunSettings.defaultMinutes)) }
                    siriCard("Unlock") { SiriConfirmCard(question: .unlock) }
                }
            }
            .padding(16)
        }
        .background(Color(.systemGroupedBackground))
        .onGeometryChange(for: CGFloat.self, of: \.size.width) { sizes = AccessorySizes(screenWidth: $0) }
    }

    private func section(_ title: String, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(verbatim: title)
                .font(.title2.bold())
                .accessibilityAddTraits(.isHeader)
            content()
        }
    }

    private var alwaysOn: some View {
        let state = GlanceFixture.running.state(now: now)
        return HStack(spacing: sizes.gap) {
            WideSpot(.threeSpots, CarSpot.defaultPanel, state: state, sizes: sizes, now: now)
            WideSpot(.statusAndSpot, [.lock], state: state, sizes: sizes, now: now)
        }
        .environment(\.isLuminanceReduced, true)
        .wallpaper(.off)
    }

    /// Siri's cards follow light and dark and the text size, on a plain surface like the one Siri gives them.
    private func siriCard(_ caption: String, @ViewBuilder content: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: caption)
                .font(.footnote)
                .foregroundStyle(.secondary)
            content()
                .background(Color(.secondarySystemGroupedBackground), in: .rect(cornerRadius: 28))
        }
    }
}

// MARK: - Sizes

/// The accessory widget sizes from the Human Interface Guidelines, by screen width.
private struct AccessorySizes: Equatable {
    var circle: CGFloat
    var wide: CGSize

    init(screenWidth: CGFloat) {
        switch screenWidth {
        case ..<390: (circle, wide) = (72, CGSize(width: 157, height: 72))
        case ..<428: (circle, wide) = (72, CGSize(width: 160, height: 72))
        default: (circle, wide) = (76, CGSize(width: 172, height: 76))
        }
    }

    /// Two circles and the gap between them are as wide as one wide widget.
    var gap: CGFloat { wide.width - 2 * circle }
}

private struct RoundSpot: View {
    let spot: CarSpot
    let state: GlanceState
    let sizes: AccessorySizes
    let now: Date

    var body: some View {
        CarSpotView(spot: spot, state: state, now: now)
            .frame(width: sizes.circle, height: sizes.circle)
    }
}

private struct WideSpot: View {
    let layout: CarPanelLayout
    let spots: [CarSpot]
    let state: GlanceState
    let sizes: AccessorySizes
    let now: Date

    init(_ layout: CarPanelLayout, _ spots: [CarSpot], state: GlanceState, sizes: AccessorySizes, now: Date) {
        self.layout = layout
        self.spots = spots
        self.state = state
        self.sizes = sizes
        self.now = now
    }

    var body: some View {
        CarPanelView(layout: layout, spots: spots, state: state, now: now)
            .frame(width: sizes.wide.width, height: sizes.wide.height)
    }
}

// MARK: - Whole Lock Screens

private struct Example: Identifiable {
    enum Item: Hashable {
        case round(CarSpot)
        case wide(CarPanelLayout, [CarSpot])
    }

    let id: String
    let fixture: GlanceFixture
    let line: CarLine
    let items: [Item]
    let wallpaper: Wallpaper

    static let all = [
        Example(
            id: "Lock, Panic and Fuel together", fixture: .locked, line: .lockState,
            items: [.wide(.threeSpots, [.lock, .panic, .fuel]), .round(.start), .round(.battery)], wallpaper: .night
        ),
        Example(
            id: "Status with Stop, during a run", fixture: .running, line: .fuel,
            items: [.wide(.statusAndSpot, [.start]), .wide(.threeSpots, [.lock, .unlock, .trunk])], wallpaper: .day
        ),
        Example(
            id: "Status with Lock, unlocked", fixture: .unlocked, line: .range,
            items: [.round(.start), .round(.fuel), .wide(.statusAndSpot, [.lock])], wallpaper: .night
        ),
        Example(
            id: "Four readings", fixture: .lowFuel, line: .lockState,
            items: [.round(.fuel), .round(.range), .round(.battery), .round(.cabin)], wallpaper: .day
        ),
    ]
}

private struct ExampleScreen: View {
    let example: Example
    let sizes: AccessorySizes
    let now: Date

    var body: some View {
        let state = example.fixture.state(now: now)
        VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: example.id)
                .font(.footnote)
                .foregroundStyle(.secondary)
            VStack(spacing: 0) {
                HStack(spacing: 8) {
                    Text(now, format: .dateTime.weekday(.abbreviated).day())
                    CarLineView(line: example.line, state: state, now: now)
                }
                .font(.system(size: 19, weight: .semibold))
                .lineLimit(1)
                Text(now, format: .dateTime.hour(.defaultDigits(amPM: .omitted)).minute())
                    .font(.system(size: 92, weight: .semibold))
                    .lineLimit(1)
                    .minimumScaleFactor(0.5)
                HStack(spacing: sizes.gap) {
                    ForEach(Array(example.items.enumerated()), id: \.offset) { _, item in
                        switch item {
                        case .round(let spot): RoundSpot(spot: spot, state: state, sizes: sizes, now: now)
                        case .wide(let layout, let spots): WideSpot(layout, spots, state: state, sizes: sizes, now: now)
                        }
                    }
                }
            }
            .wallpaper(example.wallpaper)
        }
    }
}

// MARK: - Every choice

/// One state: the nine round spots, both wide layouts and the three lines, always in the same places.
private struct StateCard: View {
    let state: GlanceState
    let sizes: AccessorySizes
    let now: Date

    var body: some View {
        VStack(spacing: 20) {
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), alignment: .top), count: 3), spacing: 14) {
                ForEach(CarSpot.allCases) { spot in
                    VStack(spacing: 4) {
                        RoundSpot(spot: spot, state: state, sizes: sizes, now: now)
                        Text(verbatim: state.appearance(of: spot, at: now).label)
                            .captionStyle()
                    }
                }
            }
            HStack(spacing: sizes.gap) {
                WideSpot(.threeSpots, CarSpot.defaultPanel, state: state, sizes: sizes, now: now)
                WideSpot(.statusAndSpot, [.lock], state: state, sizes: sizes, now: now)
            }
            VStack(spacing: 6) {
                ForEach(CarLine.allCases, id: \.self) { line in
                    CarLineView(line: line, state: state, now: now)
                }
            }
            .font(.system(size: 19, weight: .semibold))
        }
        .wallpaper(.night)
    }
}

/// All nine at the size they have as one of three.
private struct SmallCircles: View {
    let state: GlanceState
    let sizes: AccessorySizes
    let now: Date

    var body: some View {
        let spots = CarSpot.allCases
        VStack(spacing: 8) {
            HStack(spacing: sizes.gap) {
                WideSpot(.threeSpots, Array(spots[0..<3]), state: state, sizes: sizes, now: now)
                WideSpot(.threeSpots, Array(spots[3..<6]), state: state, sizes: sizes, now: now)
            }
            WideSpot(.threeSpots, Array(spots[6..<9]), state: state, sizes: sizes, now: now)
        }
        .wallpaper(.day)
    }
}

/// Panic, Lock and Start in each look a press can have.
private struct AfterATap: View {
    let sizes: AccessorySizes
    let now: Date

    var body: some View {
        VStack(spacing: 14) {
            ForEach(GlancePress.Status.allCases, id: \.self) { status in
                HStack(spacing: 20) {
                    ForEach([CarSpot.panic, .lock, .start]) { spot in
                        RoundSpot(spot: spot, state: state(spot, status), sizes: sizes, now: now)
                    }
                    Text(verbatim: status.label)
                        .captionStyle()
                        .frame(width: 70, alignment: .leading)
                }
            }
        }
        .wallpaper(.night)
    }

    private func state(_ spot: CarSpot, _ status: GlancePress.Status) -> GlanceState {
        var state = GlanceFixture.unlocked.state(now: now)
        state.press = spot.command.map { GlancePress(kind: $0, status: status, at: now) }
        return state
    }
}

/// The five controls as they look in a Lock Screen corner. The system draws the real ones.
private struct ControlsCard: View {
    private static let kinds: [VehicleCommand.Kind] = [.lock, .unlock, .start, .panicPress, .trunkRelease]

    var body: some View {
        HStack(alignment: .top, spacing: 0) {
            ForEach(Self.kinds, id: \.self) { kind in
                VStack(spacing: 6) {
                    Image(systemName: kind.glanceSymbolName)
                        .font(.system(size: 20, weight: .medium))
                        .frame(width: 50, height: 50)
                        .glassEffect(.regular, in: .circle)
                        .accessibilityHidden(true)
                    Text(verbatim: kind.title)
                        .captionStyle()
                }
                .frame(maxWidth: .infinity)
            }
        }
        .wallpaper(.night)
    }
}

// MARK: - Pieces

private enum Wallpaper {
    case night, day
    /// The black screen of Always On.
    case off

    var colors: [Color] {
        switch self {
        case .night: [Color(red: 0.16, green: 0.2, blue: 0.42), Color(red: 0.05, green: 0.05, blue: 0.12)]
        case .day: [Color(red: 0.36, green: 0.6, blue: 0.82), Color(red: 0.86, green: 0.56, blue: 0.42)]
        case .off: [.black, .black]
        }
    }
}

extension View {
    /// A piece of Lock Screen: its drawings are always light on the wallpaper, whatever the app's appearance.
    fileprivate func wallpaper(_ wallpaper: Wallpaper) -> some View {
        padding(.vertical, 20)
            .frame(maxWidth: .infinity)
            .foregroundStyle(.white)
            .background(LinearGradient(colors: wallpaper.colors, startPoint: .top, endPoint: .bottom), in: .rect(cornerRadius: 28))
            .environment(\.colorScheme, .dark)
            .environment(\.spotBackdrop, true)
    }

    fileprivate func captionStyle() -> some View {
        font(.caption2)
            .foregroundStyle(.white.opacity(0.7))
            .lineLimit(2)
            .multilineTextAlignment(.center)
            .dynamicTypeSize(...DynamicTypeSize.xxLarge)
    }
}

extension GlanceFixture {
    fileprivate var name: String {
        switch self {
        case .locked: "Locked"
        case .unlocked: "Unlocked"
        case .running: "Running"
        case .doorOpen: "Door open"
        case .lowFuel: "Low fuel"
        case .offline: "Offline for three hours"
        case .neverLoaded: "Before the first status"
        }
    }
}

#Preview {
    LockScreenGallery()
}
#endif
