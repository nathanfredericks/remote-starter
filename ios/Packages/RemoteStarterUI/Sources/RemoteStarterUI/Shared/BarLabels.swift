import Charts
import SwiftUI

extension View {
    /// Words under a bar chart, each centred under its own bar, in place of the x axis. The axis starts a label at its value,
    /// even with a centred anchor, so it would stand beside its bar.
    func barLabels<Item: Hashable, X: Plottable>(
        _ items: [Item], at position: @escaping (Item) -> X, text: @escaping (Item) -> Text
    ) -> some View {
        modifier(BarLabels(items: items, position: position, text: text))
    }
}

private struct BarLabels<Item: Hashable, X: Plottable>: ViewModifier {
    let items: [Item]
    let position: (Item) -> X
    let text: (Item) -> Text
    /// The room under the bars, which grows with the words.
    @ScaledMetric(relativeTo: .caption) private var room: CGFloat = 22

    func body(content: Content) -> some View {
        content
            .chartXAxis(.hidden)
            .chartOverlay { proxy in
                GeometryReader { geometry in
                    if let frame = proxy.plotFrame {
                        let plot = geometry[frame]
                        ForEach(items, id: \.self) { item in
                            if let x = proxy.position(forX: position(item)) {
                                text(item)
                                    .foregroundStyle(.secondary)
                                    .fixedSize()
                                    .position(x: plot.minX + x, y: plot.maxY + room / 2 + 1)
                            }
                        }
                    }
                }
                .allowsHitTesting(false)
            }
            .padding(.bottom, room)
    }
}
