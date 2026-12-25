import SwiftUI

extension Animation {
    /// The one animation for every state change on Home.
    static func home(reduceMotion: Bool) -> Animation {
        reduceMotion ? .easeInOut(duration: 0.2) : .smooth(duration: 0.35)
    }
}

extension AnyTransition {
    /// For a view that takes another's place on Home. Never a plain fade: on the glass it shows both views at full strength
    /// until the old one goes. Reduce Motion rules out blurs too, so there the change is immediate.
    static func homeSwap(reduceMotion: Bool) -> AnyTransition {
        reduceMotion ? .identity : AnyTransition(.blurReplace)
    }
}

extension View {
    /// Replaces the whole text when the words change, so two strings never overlap mid-change.
    /// Digits are left out of the key, so a changing number rolls in place instead of swapping the whole text.
    ///
    /// The id is set here on the view itself, not in a modifier. A modifier's content is a stand-in for the live view, so the
    /// old words would turn into the new ones, cut off at the old width, before they blur away.
    func homeTextSwap(_ text: String, countsDown: Bool = false) -> some View {
        rollingDigits(text, .numericText(countsDown: countsDown))
            .id(text.filter { !$0.isNumber })
            .modifier(HomeSwapTransition())
    }
}

private struct HomeSwapTransition: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.transition(.homeSwap(reduceMotion: reduceMotion))
    }
}
