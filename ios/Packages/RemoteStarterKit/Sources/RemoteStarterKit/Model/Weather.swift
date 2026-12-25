import Foundation

public struct WeatherAttribution: Sendable, Hashable {
    public var serviceName: String
    public var legalPageURL: URL?

    public init(serviceName: String, legalPageURL: URL?) {
        self.serviceName = serviceName
        self.legalPageURL = legalPageURL
    }
}

public struct WeatherSnapshot: Sendable, Hashable {
    public var temperature: Measurement<UnitTemperature>
    public var conditionName: String
    public var symbolName: String
    public var attribution: WeatherAttribution

    public init(temperature: Measurement<UnitTemperature>, conditionName: String, symbolName: String, attribution: WeatherAttribution) {
        self.temperature = temperature
        self.conditionName = conditionName
        self.symbolName = symbolName
        self.attribution = attribution
    }
}
