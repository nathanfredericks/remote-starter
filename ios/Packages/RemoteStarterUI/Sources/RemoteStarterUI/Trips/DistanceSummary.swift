import RemoteStarterKit
import SwiftUI

/// For a Label with the road symbol. A List centres a Label's symbol in a slot of fixed width, and the road is wider than that,
/// so it stood out to the left of the text and the bars.
struct RoadLabelStyle: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            configuration.icon.accessibilityHidden(true)
            configuration.title
        }
    }
}

struct DistanceSummary: View {
    let monthTotal: DistanceBucket
    let yearTotal: DistanceBucket
    let days: [DistanceBucket]

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label { Text("Distance driven") } icon: { Image(systemName: "road.lanes").foregroundStyle(.blue) }
                .labelStyle(StackedLabelStyle())
                .labelStyle(RoadLabelStyle())
                .font(.headline)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 22) {
                    month.fixedSize(horizontal: true, vertical: false)
                    Spacer(minLength: 0)
                    year.fixedSize(horizontal: true, vertical: false)
                }
                VStack(alignment: .leading, spacing: 10) {
                    month
                    year
                }
            }
            sparkBars
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, 4)
        .alignmentGuide(.listRowSeparatorLeading) { _ in 0 }
        .accessibilityElement(children: .combine)
    }

    private var month: some View {
        total("This month", value: monthTotal.display())
    }

    private var year: some View {
        total("This year", value: yearTotal.display())
    }

    private func total(_ title: LocalizedStringKey, value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title)
                .font(.subheadline)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.title2.bold())
                .monospacedDigit()
                .foregroundStyle(.primary)
                // Otherwise a List row cuts a long total and loses its unit, instead of wrapping it.
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var sparkBars: some View {
        let peak = days.filter { !$0.isFuture }.map(\.km).max() ?? 0
        return HStack(alignment: .bottom, spacing: 1) {
            ForEach(days) { day in
                let active = !day.isFuture && day.km > 0
                let fraction = active && peak > 0 ? day.km / peak : 0
                RoundedRectangle(cornerRadius: 3)
                    .fill(Color.blue.opacity(day.isFuture ? 0.14 : active ? 1 : 0.35))
                    // No wider than this in landscape, where a bar would be a block. The bars still share the whole row.
                    .frame(maxWidth: 12)
                    .frame(height: active ? max(4, 34 * CGFloat(fraction)) : 2)
                    .frame(maxWidth: .infinity)
            }
        }
        .frame(height: 34, alignment: .bottom)
        .accessibilityHidden(true)
    }
}

