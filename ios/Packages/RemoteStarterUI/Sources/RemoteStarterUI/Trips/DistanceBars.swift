import RemoteStarterKit
import Charts
import SwiftUI

struct DistanceBars: View {
    @Environment(\.dynamicTypeSize) private var typeSize
    let buckets: [DistanceBucket]
    let yearly: Bool
    @Binding var selection: Date?
    /// Where the bars are, without the labels of the axis, to find the one under a tap.
    @State private var plotFrame = CGRect.zero

    private var selectedIndex: Int? {
        guard let selection else { return nil }
        return buckets.firstIndex {
            $0.selectable && DistancePeriod.calendar.isDate($0.start, equalTo: selection,
                                                    toGranularity: yearly ? .month : .day)
        }
    }

    // Equal-width slots keep taps aligned with bars across unequal month lengths.
    private var position: Binding<Double?> {
        Binding {
            selectedIndex.map { Double($0) }
        } set: { position in
            // nil means that the finger lifted. The bar stays selected until its cross is tapped.
            guard let position else { return }
            let index = Int(position.rounded())
            guard buckets.indices.contains(index), buckets[index].selectable else { return }
            selection = buckets[index].start
        }
    }

    var body: some View {
        let selected = selectedIndex
        let step = typeSize.isAccessibilitySize ? (yearly ? 3 : 10) : (yearly ? 1 : 5)
        // Days count from 1, so the labels read 5, 10, 15. Months count from January.
        let ticks = buckets.indices.filter { (yearly ? $0 : $0 + 1).isMultiple(of: step) }
        Chart {
            ForEach(Array(buckets.enumerated()), id: \.element.id) { index, bucket in
                if bucket.selectable {
                    BarMark(
                        x: .value(yearly ? "Month" : "Day", Double(index)),
                        y: .value("Kilometres", bucket.km),
                        width: .fixed(yearly ? 14 : 6)
                    )
                    .cornerRadius(3)
                    .foregroundStyle(.blue)
                    .opacity(selected == nil || selected == index ? 1 : 0.35)
                    .accessibilityLabel(dateLabel(bucket))
                    .accessibilityValue(distanceLabel(bucket))
                }
            }
            if let selected {
                PointMark(
                    x: .value("Selection", Double(selected)),
                    y: .value("Kilometres", buckets[selected].km)
                )
                .symbol {
                    Circle().fill(.blue).frame(width: 9, height: 9)
                        .overlay(Circle().stroke(.background, lineWidth: 2))
                }
            }
        }
        .chartXScale(domain: -0.5...(Double(max(1, buckets.count)) - 0.5))
        .chartYScale(domain: 0...max(1, (buckets.map(\.km).max() ?? 0) * 1.1))
        .chartXSelection(value: position)
        // On its own the chart selects only after a hold or a sideways drag. A tap is in the way of neither, nor of scrolling.
        .contentShape(.rect)
        .simultaneousGesture(SpatialTapGesture().onEnded { tap in
            guard plotFrame.contains(tap.location) else { return }
            let fraction = Double((tap.location.x - plotFrame.minX) / plotFrame.width)
            position.wrappedValue = fraction * Double(buckets.count) - 0.5
        })
        .sensoryFeedback(.selection, trigger: selection) { _, new in new != nil }
        .chartOverlay { proxy in
            GeometryReader { geometry in
                if let frame = proxy.plotFrame {
                    Color.clear.onChange(of: geometry[frame], initial: true) { _, plot in plotFrame = plot }
                }
            }.allowsHitTesting(false)
        }
        .chartYAxis {
            AxisMarks(values: .automatic(desiredCount: 4)) { tick in
                AxisGridLine()
                AxisValueLabel {
                    if let value = tick.as(Double.self) {
                        Text("\(value, format: .number) km")
                    }
                }
            }
        }
        .barLabels(ticks, at: Double.init) {
            Text(buckets[$0].start, format: yearly ? .dateTime.month(.narrow) : .dateTime.day()).font(.caption2)
        }
        // Larger, the last day would run into the lowest distance. The words above the chart say both at full size.
        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(yearly ? "Monthly distance" : "Daily distance")
        .accessibilityValue(selected.map {
            let bucket = buckets[$0]
            return "\(dateLabel(bucket)), \(distanceLabel(bucket))"
        } ?? "No selection")
        .accessibilityAdjustableAction { direction in
            let available = buckets.indices.filter { buckets[$0].selectable }
            let next: Int?
            switch direction {
            case .increment:
                next = available.first { $0 > (selected ?? -1) }
            case .decrement:
                next = available.last { $0 < (selected ?? buckets.count) }
            @unknown default:
                return
            }
            if let next { selection = buckets[next].start }
        }
    }

    private func dateLabel(_ bucket: DistanceBucket) -> String {
        bucket.start.formatted(yearly ? .dateTime.month(.wide).year() : .dateTime.month(.wide).day())
    }

    private func distanceLabel(_ bucket: DistanceBucket) -> String {
        guard bucket.samples.isEmpty || !bucket.measured.isEmpty else { return "Unavailable" }
        return [bucket.kmText + " kilometres", bucket.qualityText].compactMap { $0 }.joined(separator: ", ")
    }
}
