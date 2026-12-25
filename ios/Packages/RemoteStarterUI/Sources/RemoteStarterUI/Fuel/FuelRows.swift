import RemoteStarterKit
import SwiftUI

extension Formatting {
    static func fuelUse(_ litres: Double?) -> String {
        guard let litres else { return String(localized: "Unavailable") }
        return Measurement(value: litres, unit: UnitVolume.liters)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided,
                                    numberFormatStyle: .number.precision(.fractionLength(2))))
    }

    static func unitPrice(_ cents: Double?) -> String {
        guard let cents else { return String(localized: "Unknown") }
        let price = (cents / 100).formatted(.currency(code: "CAD").precision(.fractionLength(3)))
        return String(localized: "\(price)/L")
    }
}

/// How long something took. VoiceOver says the units as words.
struct DurationText: View {
    let seconds: TimeInterval

    var body: some View {
        let text = Formatting.duration(seconds)
        Text(text)
            // On the text itself. On the view, a row would read the visible text after it.
            .accessibilityLabel(Formatting.durationSpoken(seconds))
            .rollingDigits(text)
    }
}

struct FuelEventRow: View {
    let title: LocalizedStringKey
    let date: Date
    let litres: Double?
    let cost: Decimal?
    var adjustment = false
    var duration: TimeInterval?
    /// A remote start in its first minute, before the car has said how much fuel it used.
    var isMeasuring = false
    @Environment(\.dynamicTypeSize) private var size

    var body: some View {
        let costText = isMeasuring ? String(localized: "Pending") : Formatting.currency(cost)
        let litresText = isMeasuring ? String(localized: "Measuring") : Formatting.fuelUse(litres)
        let layout = size.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 12))
        layout {
            VStack(alignment: .leading, spacing: 3) {
                if adjustment {
                    Label(title, systemImage: "slider.horizontal.3")
                        .labelStyle(StackedLabelStyle())
                        .labelStyle(.titleAndIcon)
                } else {
                    Text(title)
                }
                Text(date, format: .dateTime.month().day().year().hour().minute())
                    .foregroundStyle(.secondary).font(.subheadline)
                if let duration { DurationText(seconds: duration).font(.subheadline) }
            }
            if !size.isAccessibilitySize { Spacer(minLength: 0) }
            VStack(alignment: size.isAccessibilitySize ? .leading : .trailing, spacing: 3) {
                Text(costText).fontWeight(.semibold).homeTextSwap(costText)
                Text(litresText)
                    // On the text itself, like the duration.
                    .accessibilityLabel(litres == nil && !isMeasuring ? String(localized: "Fuel use unavailable") : litresText)
                    .font(.subheadline)
                    .homeTextSwap(litresText)
            }
            .monospacedDigit()
        }
        .accessibilityElement(children: .combine)
    }
}

struct FuelRetry: View {
    /// nil when only fuel data is missing.
    var message: String?
    @Environment(\.vehicleStore) private var store
    @State private var refreshing = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            WarningFootnote(text: message ?? store.connection.setupAdvice ?? String(localized: "Some fuel data is missing or out of date."))
                .font(.subheadline)
            Button(FuelCopy.retry) {
                refreshing = true
                Task {
                    await store.fuel.load()
                    refreshing = false
                }
            }
            .disabled(refreshing)
        }
    }
}
