import AppIntents
import RemoteStarterKit
import SwiftUI
import WidgetKit

// The Lock Screen widgets.

// MARK: - Choices
// The raw values are saved in people's widget settings, so they are written out: never change one, only add.

enum CarSpotChoice: String, AppEnum {
    case lock = "lock"
    case unlock = "unlock"
    case start = "start"
    case panic = "panic"
    case trunk = "trunk"
    case fuel = "fuel"
    case range = "range"
    case battery = "battery"
    case cabin = "cabin"

    var spot: CarSpot {
        switch self {
        case .lock: .lock
        case .unlock: .unlock
        case .start: .start
        case .panic: .panic
        case .trunk: .trunk
        case .fuel: .fuel
        case .range: .range
        case .battery: .battery
        case .cabin: .cabin
        }
    }

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Button or reading"
    static let caseDisplayRepresentations: [CarSpotChoice: DisplayRepresentation] = [
        .lock: DisplayRepresentation(title: "Lock", image: .init(systemName: "lock.fill")),
        .unlock: DisplayRepresentation(title: "Unlock", image: .init(systemName: "lock.open.fill")),
        .start: DisplayRepresentation(title: "Start", image: .init(systemName: "power")),
        .panic: DisplayRepresentation(title: "Panic", image: .init(systemName: "speaker.wave.3.fill")),
        .trunk: DisplayRepresentation(title: "Trunk", image: .init(systemName: "car.side.rear.open.crop")),
        .fuel: DisplayRepresentation(title: "Fuel", image: .init(systemName: "fuelpump.fill")),
        .range: DisplayRepresentation(title: "Range", image: .init(systemName: "gauge.with.dots.needle.33percent")),
        .battery: DisplayRepresentation(title: "Battery", image: .init(systemName: "minus.plus.batteryblock.fill")),
        .cabin: DisplayRepresentation(title: "Cabin temperature", image: .init(systemName: "thermometer.medium")),
    ]
}

enum CarPanelLayoutChoice: String, AppEnum {
    case threeSpots = "threeSpots"
    case statusAndSpot = "statusAndSpot"

    var layout: CarPanelLayout {
        switch self {
        case .threeSpots: .threeSpots
        case .statusAndSpot: .statusAndSpot
        }
    }

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Layout"
    static let caseDisplayRepresentations: [CarPanelLayoutChoice: DisplayRepresentation] = [
        .threeSpots: "Three circles",
        .statusAndSpot: "Status and one circle",
    ]
}

enum CarLineChoice: String, AppEnum {
    case lockState = "lockState"
    case fuel = "fuel"
    case range = "range"

    var line: CarLine {
        switch self {
        case .lockState: .lockState
        case .fuel: .fuel
        case .range: .range
        }
    }

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Reading"
    static let caseDisplayRepresentations: [CarLineChoice: DisplayRepresentation] = [
        .lockState: DisplayRepresentation(title: "Lock state", image: .init(systemName: "lock.fill")),
        .fuel: DisplayRepresentation(title: "Fuel", image: .init(systemName: "fuelpump.fill")),
        .range: DisplayRepresentation(title: "Range", image: .init(systemName: "gauge.with.dots.needle.33percent")),
    ]
}

// MARK: - Widget settings
// The property names are saved with the settings too.

struct CarSpotWidgetIntent: WidgetConfigurationIntent {
    static let title: LocalizedStringResource = "Button or reading"
    static let description = IntentDescription("Control your car or check one reading.")

    @Parameter(title: "Shows", default: .fuel)
    var spot: CarSpotChoice
}

struct CarPanelWidgetIntent: WidgetConfigurationIntent {
    static let title: LocalizedStringResource = "Buttons and status"
    static let description = IntentDescription("Control your car and check its status.")

    @Parameter(title: "Layout", default: .threeSpots)
    var layout: CarPanelLayoutChoice

    @Parameter(title: "Left", default: .lock)
    var first: CarSpotChoice

    @Parameter(title: "Middle", default: .start)
    var second: CarSpotChoice

    @Parameter(title: "Right", default: .fuel)
    var third: CarSpotChoice

    /// The circle beside the status.
    @Parameter(title: "Button or reading", default: .lock)
    var beside: CarSpotChoice

    /// Only the settings the chosen layout uses.
    static var parameterSummary: some ParameterSummary {
        When(\.$layout, .equalTo, CarPanelLayoutChoice.threeSpots) {
            Summary {
                \.$layout
                \.$first
                \.$second
                \.$third
            }
        } otherwise: {
            Summary {
                \.$layout
                \.$beside
            }
        }
    }

    /// The spots the chosen layout shows.
    var spots: [CarSpot] {
        switch layout {
        case .threeSpots: [first.spot, second.spot, third.spot]
        case .statusAndSpot: [beside.spot]
        }
    }
}

struct CarLineWidgetIntent: WidgetConfigurationIntent {
    static let title: LocalizedStringResource = "Reading above the clock"
    static let description = IntentDescription("Lock state, fuel or range.")

    @Parameter(title: "Shows", default: .lockState)
    var line: CarLineChoice
}

// MARK: - Timeline

/// Where the widgets get the car's state.
enum CarStateSource {
    static func current() async -> GlanceState { await GlanceReader().current() }

    /// For the widget gallery.
    static var sample: GlanceState {
        GlanceState(lockState: .locked, fuelPercent: 62, rangeKm: 410, batteryVolts: 12.6, cabinC: -9.5, doors: [], seenAt: .now, isOnline: true)
    }
}

struct CarEntry<Configuration: WidgetConfigurationIntent>: TimelineEntry {
    let date: Date
    let state: GlanceState
    let configuration: Configuration
}

struct CarProvider<Configuration: WidgetConfigurationIntent>: AppIntentTimelineProvider {
    /// iOS hides the words and symbols of a placeholder but not the rings, so it can't show a sample car.
    func placeholder(in context: Context) -> CarEntry<Configuration> {
        CarEntry(date: .now, state: .unknown, configuration: Configuration())
    }

    func snapshot(for configuration: Configuration, in context: Context) async -> CarEntry<Configuration> {
        let state = context.isPreview ? CarStateSource.sample : await CarStateSource.current()
        return CarEntry(date: .now, state: state, configuration: configuration)
    }

    func timeline(for configuration: Configuration, in context: Context) async -> Timeline<CarEntry<Configuration>> {
        let state = await CarStateSource.current()
        let now = Date.now
        let entries = CarTimeline.dates(for: state, from: now).map { CarEntry(date: $0, state: state, configuration: configuration) }
        return Timeline(entries: entries, policy: .after(CarTimeline.reload(for: state, from: now)))
    }
}

// MARK: - Widgets
// No content margins: the circles are drawn to the edge of the space the Lock Screen gives them.

struct CarSpotWidget: Widget {
    var body: some WidgetConfiguration {
        AppIntentConfiguration(kind: "CarSpotWidget", intent: CarSpotWidgetIntent.self, provider: CarProvider()) { entry in
            CarSpotView(spot: entry.configuration.spot.spot, state: entry.state, now: entry.date)
                .containerBackground(for: .widget) { Color.clear }
        }
        .configurationDisplayName("Button or reading")
        .description("Control your car or check one reading.")
        .contentMarginsDisabled()
        .pushHandler(CarWidgetPushHandler.self)
        .supportedFamilies([.accessoryCircular])
    }
}

struct CarPanelWidget: Widget {
    var body: some WidgetConfiguration {
        AppIntentConfiguration(kind: "CarPanelWidget", intent: CarPanelWidgetIntent.self, provider: CarProvider()) { entry in
            CarPanelView(layout: entry.configuration.layout.layout, spots: entry.configuration.spots, state: entry.state, now: entry.date)
                .containerBackground(for: .widget) { Color.clear }
        }
        .configurationDisplayName("Buttons and status")
        .description("Control your car and check its status.")
        .contentMarginsDisabled()
        .pushHandler(CarWidgetPushHandler.self)
        .supportedFamilies([.accessoryRectangular])
    }
}

struct CarLineWidget: Widget {
    var body: some WidgetConfiguration {
        AppIntentConfiguration(kind: "CarLineWidget", intent: CarLineWidgetIntent.self, provider: CarProvider()) { entry in
            CarLineView(line: entry.configuration.line.line, state: entry.state, now: entry.date)
                .containerBackground(for: .widget) { Color.clear }
        }
        .configurationDisplayName("Reading above the clock")
        .description("See the lock state, fuel or range above the clock.")
        .pushHandler(CarWidgetPushHandler.self)
        .supportedFamilies([.accessoryInline])
    }
}

#if DEBUG
// MARK: - Previews

private func sample<Configuration: WidgetConfigurationIntent>(_ fixture: GlanceFixture, _ configuration: Configuration) -> CarEntry<Configuration> {
    let now = Date.now
    return CarEntry(date: now, state: fixture.state(now: now), configuration: configuration)
}

private func spotSettings(_ spot: CarSpotChoice) -> CarSpotWidgetIntent {
    let intent = CarSpotWidgetIntent()
    intent.spot = spot
    return intent
}

private func panelSettings(_ layout: CarPanelLayoutChoice) -> CarPanelWidgetIntent {
    let intent = CarPanelWidgetIntent()
    intent.layout = layout
    return intent
}

#Preview("Fuel", as: .accessoryCircular) {
    CarSpotWidget()
} timeline: {
    sample(.locked, spotSettings(.fuel))
    sample(.lowFuel, spotSettings(.fuel))
    sample(.offline, spotSettings(.fuel))
    sample(.neverLoaded, spotSettings(.fuel))
}

#Preview("Lock", as: .accessoryCircular) {
    CarSpotWidget()
} timeline: {
    sample(.locked, spotSettings(.lock))
    sample(.unlocked, spotSettings(.lock))
    sample(.offline, spotSettings(.lock))
}

#Preview("Three circles", as: .accessoryRectangular) {
    CarPanelWidget()
} timeline: {
    sample(.locked, panelSettings(.threeSpots))
    sample(.running, panelSettings(.threeSpots))
    sample(.offline, panelSettings(.threeSpots))
    sample(.neverLoaded, panelSettings(.threeSpots))
}

#Preview("Status and one circle", as: .accessoryRectangular) {
    CarPanelWidget()
} timeline: {
    sample(.locked, panelSettings(.statusAndSpot))
    sample(.running, panelSettings(.statusAndSpot))
    sample(.doorOpen, panelSettings(.statusAndSpot))
    sample(.offline, panelSettings(.statusAndSpot))
    sample(.neverLoaded, panelSettings(.statusAndSpot))
}

#Preview("Line", as: .accessoryInline) {
    CarLineWidget()
} timeline: {
    sample(.locked, CarLineWidgetIntent())
    sample(.unlocked, CarLineWidgetIntent())
    sample(.offline, CarLineWidgetIntent())
}
#endif
