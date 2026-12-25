import SwiftUI

extension Animation {
    /// For a loading, empty, error or content screen that takes another's place in a sheet.
    static let sheetFade = Animation.easeInOut(duration: 0.2)

    /// The one animation for anything that moves, grows or changes in a sheet. Reduce Motion gets the short fade's timing.
    static func sheet(reduceMotion: Bool) -> Animation {
        reduceMotion ? .sheetFade : .smooth
    }
}

extension AnyTransition {
    /// For a line above other text. It fades in, and is gone before the text below moves into its place.
    static let lineAbove = AnyTransition.asymmetric(insertion: .opacity, removal: .identity)

    /// For a view that takes another's place: the old one fades out and then this one fades in.
    static let inPlace = AnyTransition.asymmetric(
        insertion: .opacity.animation(.sheetFade.delay(0.2)),
        removal: .opacity.animation(.sheetFade)
    )
}

extension View {
    /// For a chart, or words that would be drawn over each other. A new `value` is a new view: the old one fades out and then
    /// this one fades in, so no bar moves.
    /// The ZStack keeps that in one place, such as a list row, which stays the same row.
    func fadesInPlace(on value: some Hashable) -> some View {
        ZStack {
            self.id(value).transition(.inPlace)
        }
    }
}
