#if DEBUG
import RemoteStarterKit
import SwiftUI

extension EnvironmentValues {
    /// The scenario player. The app creates it with its `MockVehicleService` and `VehicleStore` and injects it.
    /// nil in previews that do not play scenarios.
    @Entry public var scenarioPlayer: ScenarioPlayer?
}
#endif
