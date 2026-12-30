#if DEBUG
import Foundation

/// A condition read from the store. Scenarios wait for it or expect it.
public struct ScenarioCondition: Sendable {
    public var description: String
    let test: @MainActor @Sendable (VehicleStore) -> Bool

    public init(_ description: String, test: @escaping @MainActor @Sendable (VehicleStore) -> Bool) {
        self.description = description
        self.test = test
    }

    @MainActor
    func evaluate(_ store: VehicleStore) -> Bool { test(store) }
}

/// Something that happens outside the app: the key, the brake, the road, the network, the battery.
public enum ExternalEvent: Sendable {
    case keyTakeover
    case brake(withKey: Bool)
    case botchedTakeover
    case stall
    case driveAway
    case park(at: Coordinate)
    case gpsLost
    case connectionLost
    case connectionRestored
    case alert(AlertEvent)
    case battery(volts: Double)
    /// The hour after the last notice is over, and the module switches off.
    case hibernation
    case keyStartRecovery
    case historyGap(Bool)
    case doors(DoorSet?)
    case fuel(percent: Double)
    /// The user leaves the circle around the parked car.
    case walkAway
    // Scripting of the next results.
    case timeoutUnknown(Bool)
    case refusal(RefusalReason?)
    case fault(FaultCode?)
    case crank(MockVehicleService.CrankBehaviour)
    case ota(MockVehicleService.OtaBehaviour)
}

/// One step of a scenario script.
public enum ScenarioStep: Sendable {
    /// Waits for virtual seconds. The player's time scale divides the real time.
    case wait(Double)
    /// Waits until the condition holds, for at most `timeout` virtual seconds.
    case waitUntil(ScenarioCondition, timeout: Double)
    /// The user taps a control. Runs through the store: Face ID, in-flight states and haptics.
    case userCommand(VehicleCommand)
    /// The user taps something on Home, such as Try Again or the button that adds run time.
    case userAction(HomeAction)
    /// The user installs a firmware image from the Firmware screen.
    case installFirmware(FirmwareManifest)
    case external(ExternalEvent)
    /// Records a failure when the condition does not hold shortly after this step.
    case expect(ScenarioCondition)
    /// Shows a caption in the player.
    case annotate(String)
}

public struct Scenario: Identifiable, Sendable {
    public var id: Int { number }
    public let number: Int
    public let title: String
    public let summary: String
    public let steps: [ScenarioStep]

    public init(number: Int, title: String, summary: String, steps: [ScenarioStep]) {
        self.number = number
        self.title = title
        self.summary = summary
        self.steps = steps
    }
}

extension Scenario: Equatable {
    public static func == (lhs: Scenario, rhs: Scenario) -> Bool { lhs.number == rhs.number }
}
#endif
