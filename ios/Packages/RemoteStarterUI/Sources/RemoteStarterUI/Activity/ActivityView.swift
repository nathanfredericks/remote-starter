import RemoteStarterKit
import SwiftUI

/// The Activity sheet: the log grouped by day, newest first.
struct ActivityView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            content
                .navigationTitle(HomeCopy.activity)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar { SheetCloseButton { dismiss() } }
        }
        .scrollsUnderBar(at: .top)
    }

    @ViewBuilder
    private var content: some View {
        let sections = store.activitySections()
        let hasGap = store.snapshot?.historyGap == true
        if sections.isEmpty {
            ContentUnavailableView {
                Label(ActivityCopy.emptyTitle, systemImage: "clock.arrow.trianglehead.counterclockwise.rotate.90")
            } description: {
                VStack(spacing: 8) {
                    Text(ActivityCopy.emptyDescription)
                    if hasGap { Text(ActivityCopy.historyGap) }
                }
            }
        } else {
            List {
                ForEach(sections) { section in
                    Section {
                        ForEach(section.entries) { entry in
                            ActivityRow(entry: entry)
                        }
                    } header: {
                        Text(section.title)
                    } footer: {
                        // The history gap note goes under the oldest day, where the events are missing.
                        if hasGap, section.id == sections.last?.id { Text(ActivityCopy.historyGap) }
                    }
                }
            }
        }
    }
}

/// One log row: a symbol, the title with its detail beneath, and the time.
struct ActivityRow: View {
    let entry: ActivityEntry
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .headline) private var symbolWidth = 28.0

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Image(systemName: entry.symbolName)
                .foregroundStyle(entry.kind.isWarning ? Color.orange : Color.secondary)
                .frame(width: symbolWidth)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(entry.title)
                    .font(.headline)
                if let detail = entry.detail {
                    Text(detail)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                if dynamicTypeSize.isAccessibilitySize { time }
            }
            if !dynamicTypeSize.isAccessibilitySize {
                Spacer(minLength: 8)
                time
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(entry.kind.isWarning ? HomeCopy.warning(entry.title) : entry.title)
        .accessibilityValue(spokenValue)
    }

    /// Detail first, then the time, so VoiceOver reads label, value, time.
    private var spokenValue: String {
        let time = entry.date.formatted(date: .omitted, time: .shortened)
        return [entry.detail, time].compactMap { $0 }.joined(separator: ", ")
    }

    private var time: some View {
        Text(entry.date, style: .time)
            .font(.caption)
            .foregroundStyle(.secondary)
    }
}

#if DEBUG
// MARK: - Previews

#Preview("Filled") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked))
}

#Preview("Empty") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.parkedLocked, activity: []))
}

#Preview("History gap") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.historyGap))
}

#Preview("Empty with history gap") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.historyGap, activity: []))
}

#Preview("Dark") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.historyGap)).preferredColorScheme(.dark)
}

#Preview("Largest accessibility size") {
    ActivityView().environment(\.vehicleStore, PreviewStore.make(.historyGap)).dynamicTypeSize(.accessibility5)
}
#endif
