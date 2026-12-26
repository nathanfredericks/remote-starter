import Foundation

/// How one spot is drawn. Platform neutral, so tests can check it and the app and the widget draw the same thing.
public struct SpotAppearance: Sendable, Hashable {
    public var symbolName: String
    /// The reading in the shortest form that fits the circle, for example "62" or "-9°". nil for a button.
    public var value: String?
    /// The unit under the reading when the number alone doesn't say what it is.
    public var unit: String?
    /// 0 through 1 when the reading has a full scale, for the ring.
    public var fraction: Double?
    /// Drawn with a closed ring: Lock while the car is locked, Stop while the engine is on.
    public var isOn: Bool
    /// Drawn faded: an old or missing reading, or a button that can't work right now. A tap on such a button opens the
    /// app, which says why.
    public var isDimmed: Bool
    public var pressStatus: GlancePress.Status?
    public var command: VehicleCommand.Kind?
    public var label: String
    /// What VoiceOver says after the label.
    public var spokenValue: String?
}

extension GlanceState {
    /// The voltages at the two ends of the battery ring.
    static let batteryScale = 11.6...12.8

    public func appearance(of spot: CarSpot, at now: Date = .now) -> SpotAppearance {
        spot.isButton ? buttonAppearance(spot, at: now) : gaugeAppearance(spot, at: now)
    }

    private func buttonAppearance(_ spot: CarSpot, at now: Date) -> SpotAppearance {
        let kind = command(for: spot, at: now) ?? .lock
        let fresh = isFresh(at: now)
        var look = SpotAppearance(
            symbolName: kind.glanceSymbolName, value: nil, unit: nil, fraction: nil, isOn: false, isDimmed: isBlocked(kind, at: now),
            command: kind, label: kind.title, spokenValue: nil
        )
        switch kind {
        case .lock, .unlock:
            let isCurrent = reportedLockState == (kind == .lock ? .locked : .unlocked)
            // An old lock state is not claimed as current: the button stays plain and VoiceOver says how old it is.
            look.symbolName = kind.fobSymbolName(isCurrent: isCurrent && fresh)
            look.isOn = kind == .lock && isCurrent && fresh
            look.spokenValue = fresh ? lockLabel(at: now).title : GlanceCopy.oldReading(seenAt, now: now)
        case .stop:
            look.symbolName = "stop.fill"
            look.isOn = true
            look.label = LiveActivityCopy.stopEngine
        default:
            break
        }
        if look.isDimmed {
            look.spokenValue = look.spokenValue.map { "\($0). \(GlanceCopy.unavailable)" } ?? GlanceCopy.unavailable
        }
        if let status = pressStatus(of: kind, at: now) {
            look.pressStatus = status
            look.symbolName = status.symbolName
            look.isOn = false
            look.spokenValue = status.label
        }
        return look
    }

    private func gaugeAppearance(_ spot: CarSpot, at now: Date) -> SpotAppearance {
        var look = SpotAppearance(
            symbolName: spot.symbolName, value: nil, unit: nil, fraction: nil, isOn: false, isDimmed: !isFresh(at: now),
            command: nil, label: spot.title, spokenValue: nil
        )
        var spoken: String?
        switch spot {
        case .fuel:
            if let fuelPercent {
                look.value = "\(Int(fuelPercent.rounded()))"
                look.fraction = min(max(fuelPercent / 100, 0), 1)
                spoken = Formatting.percent(fuelPercent)
            }
        case .range:
            if let rangeKm {
                look.value = "\(rangeKm)"
                look.unit = GlanceCopy.kilometresUnit
                spoken = Formatting.kilometres(rangeKm)
            }
        case .battery:
            if let batteryVolts {
                look.value = batteryVolts.formatted(.number.precision(.fractionLength(1)))
                let scale = Self.batteryScale
                look.fraction = min(max((batteryVolts - scale.lowerBound) / (scale.upperBound - scale.lowerBound), 0), 1)
                spoken = Formatting.voltsSpoken(batteryVolts)
            }
        case .cabin:
            if let cabinC {
                look.value = "\(Int(cabinC.rounded()))°"
                spoken = Formatting.temperature(Measurement(value: cabinC, unit: UnitTemperature.celsius))
            }
        case .lock, .unlock, .start, .panic, .trunk:
            break
        }
        if look.value == nil { look.isDimmed = true }
        // VoiceOver can't see that an old reading is dimmed.
        look.spokenValue = spoken.map { isFresh(at: now) ? $0 : "\($0). \(GlanceCopy.oldReading(seenAt, now: now))" } ?? GlanceCopy.noReading
        return look
    }
}
