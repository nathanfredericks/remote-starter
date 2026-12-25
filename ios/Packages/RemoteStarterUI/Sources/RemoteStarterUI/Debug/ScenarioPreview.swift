#if DEBUG
import RemoteStarterKit
import SwiftUI

/// Builds a self contained player for previews.
@MainActor
enum ScenarioPreview {
    static func player() -> ScenarioPlayer {
        let service = MockVehicleService(initial: PreviewFixtures.baseSnapshot())
        let store = VehicleStore(
            service: service,
            authenticator: MockAuthenticator(),
            weather: MockWeatherProvider(),
            geocoder: MockGeocoder(),
            walkingTime: MockWalkingTimeProvider(),
            liveActivity: RecordingLiveActivityController(),
            notifications: RecordingNotificationPoster(),
            activityLog: InMemoryActivityLog(),
            stations: MockGasStationLookup(),
            holdBackgroundTime: MockBackgroundTime.hold
        )
        store.start()
        return ScenarioPlayer(service: service, store: store, timeScale: 10)
    }
}
#endif
