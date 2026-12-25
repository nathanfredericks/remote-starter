import Foundation

extension ActivityCopy {
    /// The empty state's description.
    public static var emptyDescription: String { tr("Locks, unlocks and starts will show up here.") }
}

extension ServiceCopy {
    public static var loadFailed: String { tr("Couldn’t load service details") }
    public static var retry: String { tr("Retry") }
    /// The toolbar confirmation in the log form.
    public static var save: String { tr("Save") }
    public static var keyboardDone: String { tr("Done") }

    /// The unit shown beside a kilometre field, from the measurement symbol.
    public static var kilometreSymbol: String { UnitLength.kilometers.symbol }

    /// A field's unit in words. The row's own label comes before it, so VoiceOver says "Odometer, in kilometres".
    public static var spokenKilometreUnit: String { tr("in kilometres") }

    /// The gauge's spoken value, for example "7,313 of 8,000 kilometres".
    public static func drivenOfInterval(since: Int, interval: Int) -> String {
        let total = Measurement(value: Double(interval), unit: UnitLength.kilometers)
            .formatted(.measurement(width: .wide, usage: .asProvided, numberFormatStyle: .number.precision(.fractionLength(0))))
        return tr("\(since.formatted()) of \(total)")
    }

    /// "Until next change" row text: the distance left, or the overdue state.
    public static func untilNextText(for presentation: MaintenancePresentation) -> String? {
        guard let until = presentation.kmUntilNext else { return nil }
        if until < 0 { return overdue(by: -until).title }
        if until == 0 { return dueNow.title }
        return Formatting.kilometres(until)
    }

    /// The same value with the warning status spoken first.
    public static func untilNextSpoken(for presentation: MaintenancePresentation) -> String? {
        guard let text = untilNextText(for: presentation) else { return nil }
        if presentation.status == .dueSoon { return tr("Due soon, \(text)") }
        return text
    }

    /// The warning symbol beside "Until next change", or nil when on schedule.
    public static func untilNextSymbol(for presentation: MaintenancePresentation) -> String? {
        guard presentation.isWarning else { return nil }
        return presentation.status == .dueSoon ? dueSoon.symbolName : dueNow.symbolName
    }
}
