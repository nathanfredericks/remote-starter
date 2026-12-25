import RemoteStarterKit
import SwiftUI

struct DistanceScreen: View {
    @Environment(\.timeZone) private var timeZone
    @Environment(\.dynamicTypeSize) private var typeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    private var motion: Animation { .sheet(reduceMotion: reduceMotion) }
    private var calendar: Calendar {
        var cal = DistancePeriod.calendar
        cal.timeZone = timeZone
        return cal
    }
    let history: [DistanceSample]
    let now: Date
    let staleSince: Date?
    @State private var yearly = false
    @State private var date: Date
    @State private var selection: Date?
    @State private var accuracy = false

    init(history: [DistanceSample], now: Date, staleSince: Date?) {
        self.history = history
        self.now = now
        self.staleSince = staleSince
        _date = State(initialValue: now)
    }

    var body: some View {
        let period = DistancePeriod(history, date: date, yearly: yearly, now: staleSince ?? now, timeZone: timeZone)
        ScrollViewReader { scroll in
            List {
                Section {
                    Picker(FuelCopy.period, selection: $yearly) {
                        Text("Month").tag(false)
                        Text("Year").tag(true)
                    }.pickerStyle(.segmented).id("top")
                }.listRowInsets(EdgeInsets()).listRowBackground(Color.clear)
                Section {
                    VStack(alignment: .leading, spacing: 12) {
                        // Between the arrows, a large "September" would break inside the word.
                        if typeSize.isAccessibilitySize { title(period) }
                        HStack {
                            arrow(period.previous, back: true)
                            Spacer()
                            if !typeSize.isAccessibilitySize {
                                title(period)
                                Spacer()
                            }
                            arrow(period.next, back: false)
                        }.buttonStyle(.borderless)
                        if !period.total.samples.isEmpty { headline(period).transition(.inPlace) }
                        Group {
                            if period.total.samples.isEmpty {
                                ContentUnavailableView("No trips recorded", systemImage: "road.lanes")
                            } else {
                                DistanceBars(buckets: period.buckets, yearly: yearly, selection: $selection)
                                    .frame(height: typeSize.isAccessibilitySize ? 245 : 175)
                            }
                        }
                        // Each period is a chart of its own, because its bars aren't the other periods' bars.
                        .fadesInPlace(on: period.interval)
                    }.padding(.bottom, 8)
                        // Otherwise the line below starts at the selected day's words.
                        .alignmentGuide(.listRowSeparatorLeading) { _ in 0 }
                        .animation(motion, value: selection)
                    if let note = period.total.qualityText {
                        Button { accuracy = true } label: {
                            Label(note, systemImage: period.total.incomplete ? "exclamationmark.triangle" : "info.circle")
                        }
                    }
                } footer: {
                    if let staleSince { DistanceStaleLabel(date: staleSince) }
                    if let first = period.trackingStart { Text("First recorded trip on \(first.formatted(date: .abbreviated, time: .omitted))") }
                }
                if !period.total.samples.isEmpty {
                    // Each period has sections of its own, which fade. In shared ones, December's row would become December 1's.
                    ForEach([period.interval], id: \.self) { _ in
                        statistics(period)
                        Section(yearly ? "Monthly distance" : "Daily distance") {
                            ForEach(period.buckets.reversed().filter { $0.selectable }) { bucket in
                                breakdown(bucket, scroll: scroll)
                            }
                        }
                    }
                }
            }
            // On the list, because a new period also adds and removes rows. Everything then changes together.
            .animation(motion, value: period.interval)
            .environment(\.calendar, calendar)
            .navigationTitle("Distance")
            .navigationBarTitleDisplayMode(.inline)
            .onChange(of: now) { old, new in
                if !calendar.isDate(old, equalTo: new, toGranularity: .month), calendar.isDate(date, equalTo: old, toGranularity: .month) {
                    date = new
                    selection = nil
                }
            }
            .onChange(of: yearly) {
                selection = nil
            }
            .sheet(isPresented: $accuracy) { DistanceAccuracy(samples: period.total.samples) }
        }
    }

    private func title(_ period: DistancePeriod) -> some View {
        Text(period.interval.start, format: periodFormat).font(.headline).fadesInPlace(on: period.interval)
    }

    private var periodFormat: Date.FormatStyle {
        var format: Date.FormatStyle = yearly ? .dateTime.year() : .dateTime.month(.wide).year()
        format.calendar = calendar
        format.timeZone = timeZone
        return format
    }

    private func arrow(_ target: Date?, back: Bool) -> some View {
        Button {
            if let target {
                let cal = calendar
                let month = cal.component(.month, from: date)
                let destination = yearly ? cal.date(byAdding: .month, value: month - 1, to: target) ?? target : target
                date = min(staleSince ?? now, max(history.map(\.start).min() ?? target, destination))
                selection = nil
                announce(target.formatted(periodFormat))
            }
        } label: {
            Image(systemName: back ? "chevron.left" : "chevron.right").frame(width: 44, height: 44)
        }
        .disabled(target == nil)
        .accessibilityLabel(back ? (yearly ? "Previous year" : "Previous month") : (yearly ? "Next year" : "Next month"))
    }

    private func headline(_ period: DistancePeriod) -> some View {
        let selected = period.buckets.first { $0.start == selection }
        let value = selected ?? period.total
        return VStack(alignment: .leading, spacing: 4) {
            Text(value.display()).font(.largeTitle.bold()).monospacedDigit().rollingDigits(value.display())
            Text(value.countText).foregroundStyle(.secondary).rollingDigits(value.countText)
            ZStack(alignment: .topLeading) {
                // Every period and every selection has room for this line, so the chart below stays where it is.
                Text(verbatim: " ").accessibilityHidden(true)
                if let comparison = period.comparison {
                    Text(comparison).foregroundStyle(.secondary)
                        .opacity(selected == nil ? 1 : 0)
                        .animation(.sheetFade.delay(selected == nil ? 0.2 : 0), value: selected == nil)
                        .fadesInPlace(on: period.interval)
                        .transition(.inPlace)
                }
                if selected != nil {
                    clearSelection(value.start.formatted(yearly ? .dateTime.month(monthWidth) : .dateTime.month(monthWidth).day()))
                        .transition(.inPlace)
                }
            }
            .font(.subheadline)
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    /// Short at accessibility sizes, where a long name would take a second line and move the chart.
    private var monthWidth: Date.FormatStyle.Symbol.Month { typeSize.isAccessibilitySize ? .abbreviated : .wide }

    /// The selected day or month, with a cross. A tap goes back to the whole period.
    private func clearSelection(_ title: String) -> some View {
        Button { selection = nil } label: {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: "xmark.circle.fill").accessibilityHidden(true)
                // At once under the finger, because a fade draws two dates over each other.
                Text(title).contentTransition(.identity)
            }
            // A full-size touch area that takes no more room.
            .padding(.vertical, 13)
            .contentShape(.rect)
            .padding(.vertical, -13)
        }
        .buttonStyle(.borderless)
        .accessibilityHint("Clear selection")
    }

    private func statistics(_ period: DistancePeriod) -> some View {
        let total = period.total
        let days = total.daysDriven
        let longest = total.longestKm
        let months = period.buckets.filter(\.selectable)
        let divisor = yearly ? months.count : total.measured.count
        return Section {
            if divisor > 0 && !total.incomplete {
                LabeledContent(yearly ? "Average per month" : "Average per trip", value: Formatting.distanceKm(total.km / Double(divisor), isTotal: yearly))
            }
            LabeledContent("Days driven", value: days.formatted())
            if let longest { LabeledContent(total.incomplete ? "Longest complete trip" : "Longest trip", value: Formatting.distanceKm(longest)) }
        }.monospacedDigit()
    }

    @ViewBuilder private func breakdown(_ bucket: DistanceBucket, scroll: ScrollViewProxy) -> some View {
        let title = bucket.start.formatted(yearly ? .dateTime.month(.wide) : .dateTime.month(.wide).day())
        let row = LabeledContent(title) { Text(bucket.display()).foregroundStyle(Color.secondary) }.monospacedDigit()
        if bucket.samples.isEmpty {
            row.foregroundStyle(.secondary)
        } else {
            let label = VStack(alignment: .leading) {
                row
                if bucket.incomplete { Text("Incomplete").font(.caption) }
            }
            if yearly {
                Button {
                    date = bucket.start
                    yearly = false
                    selection = nil
                    scroll.scrollTo("top", anchor: .top)
                } label: {
                    HStack(spacing: 12) {
                        label
                        // Drawn like the arrow of the rows that open a day.
                        Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(Color(.tertiaryLabel))
                    }
                    // Its own colour instead of the plain button style, which reacts only on the texts and not on the whole row.
                    .foregroundStyle(Color.primary)
                }
            } else {
                NavigationLink {
                    DistanceDay(bucket: bucket).navigationTitle(title)
                } label: { label }
            }
        }
    }
}

extension DistanceQuality {
    /// The name over its trips in the accuracy sheet.
    var title: String {
        switch self {
        case .odometer: "Odometer"
        case .estimated: "Estimated"
        case .incomplete: "Incomplete"
        case .unavailable: "Unavailable"
        case .legacy: "Older trips"
        }
    }

    /// For one trip, on its own screen, and for several, in the accuracy sheet.
    var measurementExplanation: String {
        switch self {
        case .odometer: "Measured using the vehicle’s odometer."
        case .estimated: "Estimated from speed and driving time."
        case .incomplete: "Some readings were missing. Only the recorded distance is included."
        case .unavailable: "No usable readings. Excluded from totals."
        case .legacy: "There’s no record of how the distance was measured."
        }
    }
}

private struct DistanceAccuracy: View {
    let samples: [DistanceSample]
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            List {
                ForEach([DistanceQuality.odometer, .estimated, .incomplete, .unavailable, .legacy], id: \.rawValue) { quality in
                    let count = samples.filter { $0.quality == quality }.count
                    if count > 0 {
                        Section {
                            LabeledContent(quality.title, value: count == 1 ? "1 trip" : "\(count) trips")
                        } footer: { Text(quality.measurementExplanation) }
                    }
                }
            }
            .navigationTitle("Distance accuracy")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { SheetCloseButton { dismiss() } }
        }
        .scrollsUnderBar(at: .top)
        .presentationDetents([.medium, .large])
    }
}

