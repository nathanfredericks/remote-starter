import AppIntents
import RemoteStarterKit
import SwiftUI
import WidgetKit

// The Lock Screen drawings, shared by the widgets and the app's debug gallery.
// Everything is drawn with `.primary` and opacity, never colour, so it reads the same in the vibrant,
// accented and full colour rendering modes.

extension EnvironmentValues {
    /// Set by the debug gallery only: `AccessoryWidgetBackground` is meant for the Lock Screen, so the gallery draws its own disc.
    @Entry var spotBackdrop = false
}

/// Clearly weaker than a current reading, but still readable on a bright wallpaper.
private let dimmedOpacity = 0.65

// MARK: - Round spot

/// A button, or a reading that opens the app.
struct CarSpotView: View {
    let spot: CarSpot
    let state: GlanceState
    let now: Date
    @Environment(\.spotBackdrop) private var spotBackdrop

    /// The disc goes behind the button, not in its label: iOS opens the app instead of running a plain button that has
    /// an `AccessoryWidgetBackground` in it.
    var body: some View {
        content.background {
            if spotBackdrop {
                Circle().fill(.primary.opacity(0.16))
            } else {
                AccessoryWidgetBackground().clipShape(.circle)
            }
        }
    }

    @ViewBuilder
    private var content: some View {
        let look = state.appearance(of: spot, at: now)
        // A dimmed button isn't one: a tap opens the app, which says why. Nor is one still sending, so a second tap
        // can't press Panic twice.
        if let command = look.command, !look.isDimmed, look.pressStatus != .sending {
            button(command, look: look)
                .accessibilityLabel(look.label)
                .accessibilityValue(look.spokenValue ?? "")
        } else {
            CarSpotFace(look: look)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(look.label)
                .accessibilityValue(look.spokenValue ?? "")
        }
    }

    @ViewBuilder
    private func button(_ command: VehicleCommand.Kind, look: SpotAppearance) -> some View {
        switch command {
        case .lock: face(GlanceLockIntent(), look: look)
        case .unlock: face(GlanceUnlockIntent(), look: look)
        case .start: face(GlanceStartIntent(), look: look)
        case .stop: face(GlanceStopIntent(), look: look)
        case .panicPress: face(GlancePanicIntent(), look: look)
        case .trunkRelease: face(GlanceTrunkIntent(), look: look)
        default: CarSpotFace(look: look)
        }
    }

    private func face(_ intent: some AppIntent, look: SpotAppearance) -> some View {
        Button(intent: intent) {
            CarSpotFace(look: look)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
    }
}

/// The drawing on the disc, sized from the diameter it is given: about 76 pt alone, 49 pt as one of three.
/// A button is one symbol in the middle. A reading is a number in the middle with one
/// thing under it that says what it is, and a ring round it when it has a full scale.
private struct CarSpotFace: View {
    let look: SpotAppearance
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiates

    /// With these settings a dimmed spot keeps its full strength and gets a dashed edge instead.
    private var outlinesDimmed: Bool { contrast == .increased || differentiates }

    var body: some View {
        GeometryReader { proxy in
            let diameter = proxy.size.width
            ZStack {
                content(diameter)
                    .opacity(look.isDimmed && !outlinesDimmed ? dimmedOpacity : 1)
                if look.isDimmed && outlinesDimmed {
                    Circle().strokeBorder(.primary, style: StrokeStyle(lineWidth: 1.5, dash: [3, 3]))
                }
            }
            .frame(width: diameter, height: diameter)
        }
        .aspectRatio(1, contentMode: .fit)
    }

    @ViewBuilder
    private func content(_ diameter: CGFloat) -> some View {
        if look.isOn {
            ringedSymbol(diameter)
        } else if let value = look.value {
            reading(value, diameter: diameter)
        } else {
            // A button, or a reading that is missing.
            symbol(diameter * 0.4)
        }
    }

    private func symbol(_ size: CGFloat) -> some View {
        Image(systemName: look.symbolName)
            .font(.system(size: size * opticalScale, weight: .semibold))
    }

    /// Symbols of one font size differ a lot in width. This evens them out, so the spots look like one set.
    private var opticalScale: CGFloat {
        switch look.symbolName {
        case "lock", "lock.fill", "thermometer.medium": 1.1
        case "speaker.wave.3.fill": 0.86
        case "car.side.rear.open.crop": 1.15
        case "stop.fill", "fuelpump.fill", "minus.plus.batteryblock.fill": 0.94
        default: 1
        }
    }

    /// A closed ring round the symbol, so "on" reads without colour. Not a solid disc with the symbol cut out: the
    /// wallpaper shows through the hole, and on a light one or with a tint the lock can't be seen.
    private func ringedSymbol(_ diameter: CGFloat) -> some View {
        ZStack {
            Circle().strokeBorder(.primary, lineWidth: diameter * 0.07)
            symbol(diameter * 0.4)
        }
        .widgetAccentable()
    }

    private func reading(_ value: String, diameter: CGFloat) -> some View {
        ZStack {
            if let fraction = look.fraction {
                OpenRing(fraction: fraction, lineWidth: diameter * 0.085)
                    .widgetAccentable()
            }
            Text(value)
                .font(.system(size: diameter * 0.34, weight: .semibold, design: .rounded))
                .monospacedDigit()
                .contentTransition(.numericText())
                .lineLimit(1)
                .minimumScaleFactor(0.7)
                .frame(width: diameter * 0.7)
                .offset(y: diameter * -0.03)
            Group {
                if let unit = look.unit {
                    // Apple's smallest text size is 11 pt.
                    Text(unit).font(.system(size: max(11, diameter * 0.21), weight: .semibold, design: .rounded))
                } else {
                    symbol(diameter * 0.2)
                }
            }
            // In the ring's gap.
            .offset(y: diameter * 0.32)
        }
    }
}

/// Three quarters of a circle, open at the bottom. Drawn here because the system's gauge has one fixed size.
private struct OpenRing: View {
    let fraction: Double
    let lineWidth: CGFloat

    var body: some View {
        ZStack {
            arc(1).opacity(0.3)
            arc(fraction)
        }
        .rotationEffect(.degrees(135))
        .padding(lineWidth / 2)
    }

    private func arc(_ fraction: Double) -> some View {
        Circle()
            .trim(from: 0, to: 0.75 * fraction)
            .stroke(.primary, style: StrokeStyle(lineWidth: lineWidth, lineCap: .round))
    }
}

// MARK: - Wide

/// Three spots takes `spots` in order. Status and one spot shows the first.
struct CarPanelView: View {
    let layout: CarPanelLayout
    let spots: [CarSpot]
    let state: GlanceState
    let now: Date

    var body: some View {
        switch layout {
        case .threeSpots:
            HStack(spacing: 6) {
                // By position: the same spot can be chosen twice.
                ForEach(Array(spots.prefix(3).enumerated()), id: \.offset) { _, spot in
                    CarSpotView(spot: spot, state: state, now: now)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        case .statusAndSpot:
            HStack(spacing: 6) {
                CarStatusView(state: state, now: now)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let spot = spots.first {
                    CarSpotView(spot: spot, state: state, now: now)
                        .frame(width: 48, height: 48)
                }
            }
        }
    }
}

/// The headline, then the one thing worth knowing with it. Words only in the headline: it has about 105 pt, where a symbol
/// fits beside "Locked" but not beside "Unlocked" or "Door open".
private struct CarStatusView: View {
    let state: GlanceState
    let now: Date

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(state.headline(at: now).title)
                .font(.headline)
                .lineLimit(2)
                .allowsTightening(true)
                .minimumScaleFactor(0.8)
                .opacity(state.isFresh(at: now) ? 1 : dimmedOpacity)
                .widgetAccentable()
            detail
        }
        // Larger text doesn't fit in the widget's 72 pt.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .accessibilityElement(children: .combine)
    }

    /// The countdown during a run, the age of an old reading, otherwise fuel. Nothing before the first status.
    @ViewBuilder
    private var detail: some View {
        if let end = state.runEnd(at: now) {
            Text(timerInterval: now...end, countsDown: true, showsHours: false)
                .font(.title2.weight(.semibold))
                .monospacedDigit()
                .lineLimit(1)
                .accessibilityLabel(LiveActivityCopy.timeLeft)
                .accessibilityValue(Text(timerInterval: now...end, countsDown: true, showsHours: false))
        } else if let age = state.ageText(at: now) {
            Text(age)
                .font(.caption)
                .lineLimit(2)
                .minimumScaleFactor(0.8)
        } else if state.isLoaded {
            let fuel = state.line(.fuel, at: now)
            let look = state.appearance(of: .fuel, at: now)
            HStack(spacing: 4) {
                Image(systemName: fuel.symbolName)
                    .imageScale(.small)
                Text(fuel.title)
                    .contentTransition(.numericText())
            }
            .font(.subheadline)
            .lineLimit(1)
            .minimumScaleFactor(0.8)
            .opacity(look.isDimmed ? dimmedOpacity : 1)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(look.label)
            .accessibilityValue(look.spokenValue ?? "")
        }
    }
}

// MARK: - Line

/// The line above the clock. The system draws it, so it is one plain label.
struct CarLineView: View {
    let line: CarLine
    let state: GlanceState
    let now: Date

    var body: some View {
        let label = state.line(line, at: now)
        // "62%" alone doesn't say of what.
        Label(label.title, systemImage: label.symbolName)
            .accessibilityLabel(name ?? label.title)
            .accessibilityValue(name == nil ? "" : label.title)
    }

    private var name: String? {
        switch line {
        case .lockState: nil
        case .fuel: CarSpot.fuel.title
        case .range: CarSpot.range.title
        }
    }
}
