import RemoteStarterKit
import SwiftUI

/// The toolbar's More menu: Activity, Trips, Fuel, Service and Settings, plus the Apple Weather attribution.
struct HomeMoreMenu: View {
    let weather: WeatherSnapshot?
    let open: (HomeSheet) -> Void
    #if DEBUG
    /// nil against the real relay, where there is nothing to play, so the Scenarios item is hidden.
    @Environment(\.scenarioPlayer) private var scenarioPlayer
    #endif

    var body: some View {
        Menu {
            Button { open(.activity) } label: {
                Label(HomeCopy.activity, systemImage: "clock.arrow.trianglehead.counterclockwise.rotate.90")
            }
            Button { open(.trips) } label: {
                Label(MoreMenuCopy.trips, systemImage: "road.lanes")
            }
            Button { open(.fuel) } label: {
                Label(MoreMenuCopy.fuel, systemImage: "fuelpump")
            }
            Button { open(.service) } label: {
                Label(ServiceCopy.title, systemImage: "wrench.and.screwdriver")
            }
            Button { open(.settings) } label: {
                Label(HomeCopy.settings, systemImage: "gearshape")
            }
            #if DEBUG
            if scenarioPlayer != nil {
                Button { open(.scenarios) } label: {
                    Label(HomeCopy.scenarios, systemImage: "play.circle")
                }
            }
            #endif
            if let attribution = weather?.attribution {
                Section {
                    if let url = attribution.legalPageURL {
                        Link(destination: url) { Label(attribution.serviceName, systemImage: "apple.logo") }
                    } else {
                        Label(attribution.serviceName, systemImage: "apple.logo")
                    }
                }
            }
        } label: {
            Image(systemName: "ellipsis")
                .font(.title3)
                .foregroundStyle(.primary)
                .frame(width: 44, height: 44)
                .contentShape(.circle)
        }
        .glassEffect(.regular.interactive(), in: .circle)
        // A Menu takes the accent colour from its tint, so this is what keeps the glyph primary.
        .tint(.primary)
        .accessibilityLabel("More")
        .accessibilityShowsLargeContentViewer { Label("More", systemImage: "ellipsis") }
    }
}

/// The condition symbol and temperature, in a glass pill. Tapping it opens the outside and cabin readings.
struct WeatherPill: View {
    let weather: WeatherSnapshot
    let cabin: CabinReading?
    @Environment(\.debugLaunch) private var debugLaunch
    @State private var showsDetail = false

    var body: some View {
        Button { showsDetail = true } label: {
            HStack(spacing: 8) {
                Image(systemName: weather.symbolName)
                    .symbolRenderingMode(.multicolor)
                // Rolls by the text, because a new reading can round to the same number.
                Text(Formatting.temperature(weather.temperature))
                    .rollingDigits(Formatting.temperature(weather.temperature))
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(.primary)
            .padding(.horizontal, 16)
            .frame(minHeight: 44)
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .capsule)
        .glassEffectTransition(.materialize)
        .popover(isPresented: $showsDetail, arrowEdge: .top) {
            WeatherDetailView(weather: weather, cabin: cabin)
                .presentationCompactAdaptation(.popover)
        }
        .task { if debugLaunch.showsWeatherDetail { showsDetail = true } }
        .accessibilityShowsLargeContentViewer {
            Label(Formatting.temperature(weather.temperature), systemImage: weather.symbolName)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel(HomeCopy.weather)
        .accessibilityValue("\(weather.conditionName) \(Formatting.temperature(weather.temperature))")
    }
}

/// Outside temperature and cabin temperature.
struct WeatherDetailView: View {
    let weather: WeatherSnapshot?
    let cabin: CabinReading?
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // At the largest text size the word "temperature" alone is about 300 points wide.
        let width: CGFloat = dynamicTypeSize.isAccessibilitySize ? 340 : 280
        // Large text can make the readings taller than the screen. Only then do they scroll.
        ViewThatFits(in: .vertical) {
            readings
            ScrollView { readings }
        }
        .frame(minWidth: 240, idealWidth: width, maxWidth: width)
    }

    @ViewBuilder
    private var readings: some View {
        let detail = WeatherDetail.make(weather: weather, cabin: cabin, now: .now)
        VStack(alignment: .leading, spacing: 12) {
            ForEach(detail.rows) { row in
                let value = Text(row.value)
                    .foregroundStyle(row.isUnknown ? .secondary : .primary)
                    .monospacedDigit()
                if dynamicTypeSize.isAccessibilitySize {
                    // Outside a form a row doesn't stack on its own.
                    VStack(alignment: .leading, spacing: 4) {
                        Text(row.title)
                        value
                    }
                    .accessibilityElement(children: .combine)
                } else {
                    LabeledContent(row.title) { value }
                }
            }
            if let footnote = detail.footnote {
                Text(footnote)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
            // WeatherKit's terms want the Apple Weather mark and its legal link on any screen that shows the weather.
            if let attribution = weather?.attribution, let url = attribution.legalPageURL {
                // The glyph sits tight against the name, the way the Apple Weather mark is drawn.
                Link(destination: url) {
                    HStack(spacing: 1) {
                        Image(systemName: "apple.logo")
                            .accessibilityHidden(true)
                        Text(attribution.serviceName)
                    }
                    // A full-size touch area that takes no more room.
                    .padding(.vertical, 13)
                    .contentShape(.rect)
                    .padding(.vertical, -13)
                }
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(16)
    }
}

/// A Maps-style vertical glass capsule: the map style menu over Show car.
struct MapControls: View {
    @Binding var style: HomeMapStyle
    let canShowCar: Bool
    let showCar: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            Menu {
                Picker("Map style", selection: $style) {
                    ForEach(HomeMapStyle.allCases) { style in
                        Label(style.title, systemImage: style.symbolName).tag(style)
                    }
                }
            } label: {
                Image(systemName: style.symbolName)
                    .contentTransition(.symbolEffect(.replace))
                    .animation(.home(reduceMotion: reduceMotion), value: style)
                    .font(.title3)
                    .foregroundStyle(.primary)
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .tint(.primary)
            .accessibilityLabel("Map style")
            .accessibilityValue(style.title)
            .accessibilityShowsLargeContentViewer { Label("Map style", systemImage: style.symbolName) }
            Divider()
                .padding(.horizontal, 10)
            Button(action: showCar) {
                Image(systemName: "car.fill")
                    .font(.title3)
                    .foregroundStyle(.primary)
                    .frame(width: 44, height: 44)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .disabled(!canShowCar)
            .accessibilityLabel("Show car")
            .accessibilityValue(canShowCar ? "" : LocationCopy.unavailable.title)
            .accessibilityShowsLargeContentViewer { Label("Show car", systemImage: "car.fill") }
        }
        .frame(width: 44)
        .glassEffect(.regular, in: .capsule)
    }
}
