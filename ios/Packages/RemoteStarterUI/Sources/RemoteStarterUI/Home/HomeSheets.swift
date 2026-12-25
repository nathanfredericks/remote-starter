import RemoteStarterKit
import SwiftUI

enum HomeSheet: Identifiable, Hashable {
    case activity, service, settings, trips, fuel
    /// Fuel, with the form of this fill-up on top. The number is the relay's.
    case fillUpForm(UInt64)
    #if DEBUG
    case scenarios
    #endif

    var id: Self { self }
}

extension HomeSheet {
    /// The sheet a DEBUG launch argument asks for, and whether Settings opens on the Firmware screen.
    init?(debug: DebugLaunch.Sheet?) {
        switch debug {
        case .activity: self = .activity
        case .service: self = .service
        case .settings, .firmware, .settingsRun, .settingsClimate, .settingsFuel, .settingsReminders: self = .settings
        case .trips, .tripDetail: self = .trips
        case .fuel, .fuelFillUpMap, .fuelFillUpDetail, .fuelZones, .refuelEdit: self = .fuel
        case .lockScreen, nil: return nil
        }
    }
}
