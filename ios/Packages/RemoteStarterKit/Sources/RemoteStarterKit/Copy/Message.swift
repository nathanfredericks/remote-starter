import Foundation

/// Looks a string up in RemoteStarterKit's String Catalog (Canadian English).
/// Every user-facing string in RemoteStarterKit goes through this so `Localizable.xcstrings` stays the single source.
func tr(_ value: String.LocalizationValue) -> String {
    String(localized: value, bundle: .module)
}

/// User-facing text. Parts are separate properties and are never joined with separators.
/// Views show `title` as the headline, `detail` on its own line beneath, then `footnote` as a caption.
public struct Message: Sendable, Hashable {
    public var title: String
    public var detail: String?
    public var footnote: String?

    public init(_ title: String, detail: String? = nil, footnote: String? = nil) {
        self.title = title
        self.detail = detail
        self.footnote = footnote
    }

    /// The title and the detail as one text, for a message whose parts are whole sentences: a notification's body, or Siri.
    public var sentences: String { detail.map { "\(title) \($0)" } ?? title }
}

/// A short phrase with its own SF Symbol, shown as a `Label`.
public struct SymbolLabel: Sendable, Hashable {
    public var title: String
    public var symbolName: String

    public init(_ title: String, symbolName: String) {
        self.title = title
        self.symbolName = symbolName
    }
}

/// Number and date formatting shared by copy and views, locale aware and metric.
public enum Formatting {
    /// The locale the numbers in notification copy are formatted for: the phone's own. Tests that compare with the relay's
    /// pushes, which are formatted as in English (Canada), set it to en_CA.
    @TaskLocal static var locale: Locale = .autoupdatingCurrent

    /// For example "12.6 V".
    public static func volts(_ value: Double) -> String {
        Measurement(value: value, unit: UnitElectricPotentialDifference.volts)
            .formatted(.measurement(width: .abbreviated, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(1))).locale(locale))
    }

    /// A Canadian dollar amount, for example "$59.10".
    public static func currency(_ value: Decimal) -> String {
        value.formatted(.currency(code: "CAD").locale(Locale(identifier: "en_CA")))
    }

    /// For example "12 minutes ago". Only for things that have happened, so never less than a second ago: the formatter
    /// calls anything closer "in 0 seconds".
    public static func relative(_ date: Date, to now: Date = .now) -> String {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .full
        return formatter.localizedString(for: min(date, now.addingTimeInterval(-1)), relativeTo: now)
    }
}
