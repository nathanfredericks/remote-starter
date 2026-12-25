import CoreLocation
import RemoteStarterKit
import MapKit
import WeatherKit

/// The car's weather and street address in a normal launch: WeatherKit and MapKit, each behind the caching and
/// throttling in RemoteStarterKit's `CachingWeatherProvider` and `ThrottledGeocoder`. These closures are the only code that
/// touches the network, so tests use the RemoteStarterKit types with closures of their own.
enum LiveLocationDetails {
    /// Current conditions from Apple Weather. Needs the WeatherKit capability on the App ID; without it every call
    /// throws and Home shows no weather.
    nonisolated static func weatherProvider() -> CachingWeatherProvider {
        CachingWeatherProvider { coordinate in
            let service = WeatherService.shared
            let location = CLLocation(latitude: coordinate.latitude, longitude: coordinate.longitude)
            async let legalPageURL = Self.legalPageURL(service)
            let current = try await service.weather(for: location, including: .current)
            return WeatherReading(
                temperature: current.temperature,
                conditionName: current.condition.description,
                symbolName: current.symbolName,
                legalPageURL: await legalPageURL
            )
        }
    }

    nonisolated private static func legalPageURL(_ service: WeatherService) async -> URL? {
        try? await service.attribution.legalPageURL
    }

    /// The street line of the nearest address, from MapKit's reverse geocoding (`CLGeocoder` is deprecated from iOS 26).
    nonisolated static func geocoder() -> ThrottledGeocoder {
        ThrottledGeocoder { @MainActor coordinate in
            let location = CLLocation(latitude: coordinate.latitude, longitude: coordinate.longitude)
            guard let request = MKReverseGeocodingRequest(location: location) else { return nil }
            let item: MKMapItem?
            do {
                item = try await request.mapItems.first
            } catch MKError.placemarkNotFound {
                // An answer too: this spot has no address.
                return nil
            }
            guard let item else { return nil }
            return StreetAddress.short(
                multiLineAddress: item.addressRepresentations?.fullAddress(includingRegion: false, singleLine: false),
                shortAddress: item.address?.shortAddress,
                name: item.name
            )
        }
    }
}
