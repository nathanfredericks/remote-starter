import SwiftUI

extension View {
    /// Digits roll to the new number whenever `value` changes. Under Reduce Motion they change at once.
    /// It brings its own animation, because a clock ticks and readings arrive outside every other one.
    func rollingDigits(_ value: some Equatable, _ transition: ContentTransition = .numericText()) -> some View {
        modifier(RollingDigits(value: value, transition: transition))
    }
}

private struct RollingDigits<Value: Equatable>: ViewModifier {
    let value: Value
    let transition: ContentTransition
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        if reduceMotion {
            // No animation of its own here, or a number that changes while its card jumps would slide after it.
            content.contentTransition(.identity)
        } else {
            content
                .contentTransition(transition)
                .animation(.home(reduceMotion: false), value: value)
        }
    }
}
