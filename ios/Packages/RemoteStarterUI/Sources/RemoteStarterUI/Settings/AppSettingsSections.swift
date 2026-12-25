import CoreLocation
import RemoteStarterKit
import MapKit
import SwiftUI

/// The Settings sections that live in `AppSettings`: remote run, climate reminder, fuel price and reminders.
/// Each change is saved straight away, except the fuel price, which is saved once typing is finished.
struct AppSettingsSections: View {
    /// What the price field holds and isn't saved yet. The outer nil means nothing was typed, the inner one an empty field.
    @Binding var typedPrice: Double??
    let savePrice: () -> Void
    @Environment(\.vehicleStore) private var store
    @Environment(\.locationAccess) private var locationAccess
    @Environment(\.openURL) private var openURL
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var priceFocused: Bool

    private var settings: Binding<AppSettings> {
        Binding(get: { store.appSettings }, set: { store.saveSettings($0) })
    }

    var body: some View {
        runSection
        climateSection
        fuelPriceSection
        remindersSection
    }

    // MARK: Remote run

    private var runSection: some View {
        Section {
            ValueStepper(title: RunCopy.runTime, value: Formatting.minutes(settings.wrappedValue.run.minutes), binding: settings.run.minutes, range: RunSettings.minutesRange)
        } header: {
            Text(RunCopy.section).id("run")
        } footer: {
            Text(RunCopy.footnote)
        }
    }

    // MARK: Climate reminder

    /// The switch adds or removes the rows below it. `settings` writes through a closure, so the animation goes around the
    /// write here: one set on the binding could get lost on the way.
    private var climateEnabled: Binding<Bool> {
        Binding(
            get: { settings.wrappedValue.climate.enabled },
            set: { enabled in
                withAnimation(.sheet(reduceMotion: reduceMotion)) { settings.wrappedValue.climate.enabled = enabled }
            }
        )
    }

    /// The relay sends the reminder only near home.
    private var lacksHome: Bool {
        settings.wrappedValue.climate.enabled && settings.wrappedValue.climate.home == nil
    }

    private var climateSection: some View {
        Section {
            Toggle(ClimateCopy.toggle, isOn: climateEnabled)
            if settings.wrappedValue.climate.enabled {
                ValueStepper(title: ClimateCopy.heatBelow, value: degrees(settings.wrappedValue.climate.heatBelowC), binding: settings.climate.heatBelowC, range: ClimateReminderSettings.heatRange.lowerBound...min(ClimateReminderSettings.heatRange.upperBound, settings.wrappedValue.climate.acAboveC - 1))
                ValueStepper(title: ClimateCopy.acAbove, value: degrees(settings.wrappedValue.climate.acAboveC), binding: settings.climate.acAboveC, range: max(ClimateReminderSettings.acRange.lowerBound, settings.wrappedValue.climate.heatBelowC + 1)...ClimateReminderSettings.acRange.upperBound)
                Toggle(ClimateCopy.mildDays, isOn: settings.climate.notifyMildDays)
                NavigationLink {
                    HomePickerView(climate: settings.climate)
                } label: {
                    LabeledContent(ClimateCopy.home, value: settings.wrappedValue.climate.home == nil ? ClimateCopy.homeNotSet : ClimateCopy.homeSet)
                }
            }
        } header: {
            Text(ClimateCopy.section).id("climate")
        } footer: {
            VStack(alignment: .leading, spacing: 8) {
                Text(ClimateCopy.footnote)
                if lacksHome { WarningFootnote(text: ClimateCopy.homeNeeded) }
            }
        }
    }

    private func degrees(_ value: Int) -> String {
        Formatting.temperature(Measurement(value: Double(value), unit: UnitTemperature.celsius))
    }

    // MARK: Fuel price

    /// The price in the field: what is being typed, otherwise the saved one.
    private var shownPrice: Double? { typedPrice ?? settings.wrappedValue.manualFuelPrice?.centsPerLitre }

    private var fuelPriceSection: some View {
        Section {
            LabeledField(title: FuelPriceCopy.manual) {
                HStack(spacing: 4) {
                    TextField(
                        FuelPriceCopy.manual,
                        value: Binding(
                            get: { shownPrice },
                            set: { typed in
                                // Runs on every key, and half a number isn't a price yet. Without focus, typing is finished.
                                typedPrice = .some(typed)
                                if !priceFocused { savePrice() }
                            }
                        ),
                        format: .number.precision(.fractionLength(0...1)),
                        prompt: Text(FuelPriceCopy.notSet)
                    )
                    .keyboardType(.decimalPad)
                    // Sized to its text so the long label isn't truncated.
                    .fixedSize()
                    .focused($priceFocused)
                    .onChange(of: priceFocused) { _, focused in if !focused { savePrice() } }
                    // Beside the field, the row's title is already part of what VoiceOver says. Over it, at accessibility sizes, it isn't.
                    .accessibilityLabel(typeSize.isAccessibilitySize ? SettingsCopy.fuelPriceFieldLabel(FuelPriceCopy.manual) : SettingsCopy.fuelPriceSpokenUnit)
                    // The empty field says None, which has no unit.
                    if shownPrice != nil { FieldUnit(symbol: SettingsCopy.fuelPriceUnit) }
                }
            }
            // The field is only as wide as its number, so a tap anywhere in the row edits it.
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(.rect)
            .onTapGesture { priceFocused = true }
            // On the one row with the field. A modifier on a Section or Group is repeated for each row, and so is its Done.
            .toolbar {
                ToolbarItemGroup(placement: .keyboard) {
                    Spacer()
                    if priceFocused { Button(ClimateCopy.done) { priceFocused = false } }
                }
            }
            if store.fuel.prices.isEmpty {
                Text(store.emptyFuelPrices).foregroundStyle(.secondary)
            } else {
                ForEach(store.fuel.prices.sorted { $0.zone.number < $1.zone.number }) { price in
                    LabeledContent(price.zone.displayName, value: Formatting.centsPerLitre(price.centsPerLitre))
                }
            }
        } header: {
            Text(FuelPriceCopy.section).id("fuel")
        } footer: {
            VStack(alignment: .leading, spacing: 4) {
                Text(FuelPriceCopy.manualFootnote)
                if let date = store.fuel.prices.first?.effectiveDate { Text(FuelPriceCopy.effective(date)) }
            }
        }
        .task { if store.fuel.prices.isEmpty { await store.fuel.load() } }
    }

    // MARK: Reminders

    /// Reminding or locking needs Always location, so choosing either asks for it. The choice can also add or remove a row.
    private var walkAway: Binding<WalkAwayAction> {
        Binding(
            get: { settings.wrappedValue.reminders.walkAway },
            set: { action in
                withAnimation(.sheet(reduceMotion: reduceMotion)) { settings.wrappedValue.reminders.walkAway = action }
                if action != .off { locationAccess?.requestAlways() }
            }
        )
    }

    /// Walking away is watched, but without Always location the app can't tell when that happens.
    private var lacksAlwaysLocation: Bool {
        settings.wrappedValue.reminders.walkAwayUnlocked && locationAccess?.isAlways == false
    }

    private var remindersSection: some View {
        Section {
            Picker(ReminderCopy.walkAway, selection: walkAway) {
                ForEach(WalkAwayAction.allCases, id: \.self) { action in
                    Text(ReminderCopy.walkAwayChoice(action)).tag(action)
                }
            }
            // The row under it slides in. The chosen words would only grow into their new width, cut off until then.
            .animation(nil, value: settings.wrappedValue.reminders.walkAway)
            // A row of its own, under the choice it holds back, so it is a full-size button.
            if lacksAlwaysLocation {
                Button(ReminderCopy.alwaysLocationNeeded) {
                    if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                }
            }
            Picker(ReminderCopy.stillUnlocked, selection: settings.reminders.stillUnlockedAfterMinutes) {
                ForEach(ReminderSettings.stillUnlockedChoices, id: \.self) { choice in
                    Text(choice.map { Formatting.minutes($0) } ?? ReminderCopy.off).tag(choice)
                }
            }
        } header: {
            Text(ReminderCopy.section).id("reminders")
        } footer: {
            // What Lock it does, whatever is chosen, because a footer that changes height lets the sections below jump over it.
            // Then what walking away needs: a warning when it is missing.
            VStack(alignment: .leading, spacing: 8) {
                Text(ReminderCopy.autoLockFootnote)
                Group {
                    if lacksAlwaysLocation {
                        WarningFootnote(text: ReminderCopy.walkAwayFootnote)
                    } else {
                        Text(ReminderCopy.walkAwayFootnote)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .fadesInPlace(on: lacksAlwaysLocation)
            }
        }
    }
}

/// A stepper whose label carries the value, so the value isn't drawn twice and VoiceOver hears it once as the stepper's value.
private struct ValueStepper: View {
    let title: String
    let value: String
    let binding: Binding<Int>
    let range: ClosedRange<Int>

    var body: some View {
        Stepper(value: binding, in: range) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(value)
                    .font(.subheadline)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .rollingDigits(value, .numericText(value: Double(binding.wrappedValue)))
                    .accessibilityHidden(true)
            }
        }
        .accessibilityValue(value)
    }
}

/// Where home is, as a pin on a map and a radius drawn as a circle.
struct HomePickerView: View {
    @Binding var climate: ClimateReminderSettings
    @Environment(\.vehicleStore) private var store
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var position = MapCameraPosition.automatic
    @ScaledMetric(relativeTo: .body) private var mapHeight = 300.0
    @Environment(\.dynamicTypeSize) private var typeSize

    private static let radiusStep = 50.0

    private var home: CLLocationCoordinate2D? { climate.home?.coordinate.clCoordinate }
    private var carSpot: Coordinate? { store.snapshot?.location.fix?.coordinate }

    /// How much of the map is in view, in metres: the whole circle with some room around it.
    private var span: CLLocationDistance { max(1500, CLLocationDistance(climate.homeRadiusM) * 2.6) }

    private func camera(on center: CLLocationCoordinate2D) -> MapCameraPosition {
        .region(MKCoordinateRegion(center: center, latitudinalMeters: span, longitudinalMeters: span))
    }

    var body: some View {
        Form {
            Section {
                MapReader { proxy in
                    Map(position: $position) {
                        if let home {
                            MapCircle(center: home, radius: CLLocationDistance(climate.homeRadiusM))
                                .foregroundStyle(.blue.opacity(0.18))
                                .stroke(.blue, lineWidth: 2)
                            Marker(ClimateCopy.pinLabel, systemImage: "house.fill", coordinate: home).tint(.blue)
                        }
                    }
                    .onTapGesture { point in
                        guard let coordinate = proxy.convert(point, from: .local) else { return }
                        climate.home = GPSPoint(lat: coordinate.latitude, lon: coordinate.longitude)
                    }
                }
                // At accessibility sizes the map stays short so Radius is on screen and there is room to scroll beside it.
                .frame(height: typeSize.isAccessibilitySize ? 180 : mapHeight)
                .accessibilityHint(ClimateCopy.dragHint)
                .listRowInsets(EdgeInsets())
            }
            Section {
                VStack(alignment: .leading, spacing: 8) {
                    LabeledContent(ClimateCopy.radius) {
                        Text(Formatting.metres(climate.homeRadiusM))
                            .rollingDigits(climate.homeRadiusM, .numericText(value: Double(climate.homeRadiusM)))
                    }
                    .accessibilityHidden(true)
                    Slider(
                        value: Binding(get: { Double(climate.homeRadiusM) }, set: { climate.homeRadiusM = Int($0.rounded()) }),
                        in: Double(ClimateReminderSettings.radiusRange.lowerBound)...Double(ClimateReminderSettings.radiusRange.upperBound),
                        step: Self.radiusStep
                    )
                    .accessibilityLabel(ClimateCopy.radius)
                    .accessibilityValue(Formatting.metres(climate.homeRadiusM))
                }
                if let carSpot {
                    Button(ClimateCopy.useCarSpot) {
                        climate.home = GPSPoint(carSpot)
                        // The car can be parked outside the part of the map in view.
                        withAnimation(reduceMotion ? nil : .smooth) { position = camera(on: carSpot.clCoordinate) }
                    }
                }
            } footer: {
                Text(climate.home == nil ? ClimateCopy.setHomeFootnote : ClimateCopy.homeFootnote)
            }
        }
        .onChange(of: span) {
            guard let home else { return }
            withAnimation(reduceMotion ? nil : .smooth) { position = camera(on: home) }
        }
        .sensoryFeedback(.selection, trigger: climate.home)
        .navigationTitle(ClimateCopy.home)
        .navigationBarTitleDisplayMode(.inline)
        .task {
            if let start = home ?? carSpot?.clCoordinate { position = camera(on: start) }
        }
    }
}
