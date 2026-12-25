import Foundation

/// How long a remote start runs. Applies to the next start.
public struct RunSettings: Sendable, Hashable, Codable {
    public static let minutesRange = 1...30
    public static let defaultMinutes = 15
    /// The longest a run lasts in all, counted from the start, however often it is extended.
    public static let maxMinutes = 30
    public static let extendStepMinutes = 5

    public var minutes: Int

    public init(minutes: Int = RunSettings.defaultMinutes) {
        self.minutes = Self.clamp(minutes)
    }

    public static func clamp(_ minutes: Int) -> Int {
        min(max(minutes, minutesRange.lowerBound), minutesRange.upperBound)
    }

    /// How many minutes an extension can still add to a run of `totalMinutes`.
    public static func extensionRoom(totalMinutes: Double) -> Double {
        max(0, Double(maxMinutes) - totalMinutes)
    }

    /// The whole minutes one press of the extend button adds: five, or what is left under the limit. 0 at the limit.
    public static func extendMinutes(totalMinutes: Double) -> Int {
        min(extendStepMinutes, Int(extensionRoom(totalMinutes: totalMinutes)))
    }

    /// The new total after asking for `minutes` more, never above the cap.
    public static func extendedTotal(totalMinutes: Double, adding minutes: Int) -> Double {
        min(totalMinutes + Double(max(minutes, 0)), Double(maxMinutes))
    }
}

/// When to remind the user to warm or cool the car, and where home is.
public struct ClimateReminderSettings: Sendable, Hashable, Codable {
    public static let heatRange = -40...20
    public static let acRange = 10...45
    public static let radiusRange = 50...1000

    public var enabled: Bool
    public var heatBelowC: Int
    public var acAboveC: Int
    public var notifyMildDays: Bool
    public var home: GPSPoint?
    public var homeRadiusM: Int

    public init(
        enabled: Bool = false, heatBelowC: Int = -5, acAboveC: Int = 25, notifyMildDays: Bool = false,
        home: GPSPoint? = nil, homeRadiusM: Int = 150
    ) {
        self.enabled = enabled
        let heat = min(max(heatBelowC, Self.heatRange.lowerBound), Self.heatRange.upperBound)
        let ac = min(max(acAboveC, Self.acRange.lowerBound), Self.acRange.upperBound)
        // The relay needs heat below A/C. When they meet or cross, A/C moves up to one above heat.
        self.heatBelowC = heat
        self.acAboveC = max(ac, heat + 1)
        self.notifyMildDays = notifyMildDays
        self.home = home
        self.homeRadiusM = min(max(homeRadiusM, Self.radiusRange.lowerBound), Self.radiusRange.upperBound)
    }

    public enum Need: Sendable, Hashable { case heat, cool, none }
}

/// What the app does when the user walks away from the car and it is unlocked. Needs Always location.
public enum WalkAwayAction: String, Sendable, Hashable, Codable, CaseIterable {
    case off
    case remind
    /// Locks the car, or says why it couldn't.
    case lock
}

/// Reminders about leaving the car unlocked.
public struct ReminderSettings: Sendable, Hashable, Codable {
    /// The "still unlocked after" choices, in minutes. nil is Off.
    public static let stillUnlockedChoices: [Int?] = [nil, 3, 5, 10]
    public static let defaultStillUnlockedMinutes = 5

    /// What to do when the user walks away from the car while it is unlocked.
    public var walkAway: WalkAwayAction
    /// True when walking away is watched at all.
    public var walkAwayUnlocked: Bool { walkAway != .off }
    /// The relay reminds when the car is still unlocked this long after parking. nil is Off.
    public var stillUnlockedAfterMinutes: Int?

    public init(walkAway: WalkAwayAction = .off, stillUnlockedAfterMinutes: Int? = ReminderSettings.defaultStillUnlockedMinutes) {
        self.walkAway = walkAway
        self.stillUnlockedAfterMinutes = Self.stillUnlockedChoices.contains(stillUnlockedAfterMinutes) ? stillUnlockedAfterMinutes : Self.defaultStillUnlockedMinutes
    }
}

/// Everything Settings edits that isn't the relay connection. Saved on the phone as JSON.
public struct AppSettings: Sendable, Hashable, Codable {
    public var run: RunSettings
    public var climate: ClimateReminderSettings
    /// nil until the user sets a price for places outside Nova Scotia.
    public var manualFuelPrice: ManualFuelPrice?
    public var reminders: ReminderSettings

    public init(
        run: RunSettings = RunSettings(), climate: ClimateReminderSettings = ClimateReminderSettings(),
        manualFuelPrice: ManualFuelPrice? = nil, reminders: ReminderSettings = ReminderSettings()
    ) {
        self.run = run
        self.climate = climate
        self.manualFuelPrice = manualFuelPrice
        self.reminders = reminders
    }

    public static let `default` = AppSettings()
}

/// A cabin reading from the car's sensor.
public struct CabinReading: Sendable, Hashable {
    public var temperatureC: Double
    public var observedAt: Date

    public init(temperatureC: Double, observedAt: Date) {
        self.temperatureC = temperatureC
        self.observedAt = observedAt
    }
}
