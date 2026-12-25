import RemoteStarterKit
import SwiftUI

// The three fields that connect the app to the car, the same in setup and in Settings. Focus, the submit label and what
// Return does differ between the two, so the screen decides those.

struct RelayAddressField: View {
    @Binding var text: String
    let onReturn: () -> Void

    var body: some View {
        WrappingField(title: SettingsCopy.relayAddress, prompt: SettingsCopy.relayAddressPrompt, text: $text, onReturn: onReturn)
            .keyboardType(.URL)
            .textContentType(.URL)
            // Any larger, iOS breaks a name such as example.com with a hyphen, which looks like a part of the address.
            .dynamicTypeSize(...DynamicTypeSize.accessibility2)
    }
}

struct TokenField: View {
    @Binding var text: String
    let onReturn: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        SecureField(SettingsCopy.token, text: $text, prompt: Text(SettingsCopy.tokenPrompt).font(.body))
            // A secure field can't wrap, so at accessibility sizes its dots stay at a fixed size and all show. The label above
            // and the prompt still scale.
            .font(typeSize.isAccessibilitySize ? .system(size: 20) : nil)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .namedAlone(SettingsCopy.token)
            .onSubmit(onReturn)
    }
}

struct DeviceIDField: View {
    @Binding var text: String
    let onReturn: () -> Void

    var body: some View {
        WrappingField(title: SettingsCopy.deviceID, prompt: SettingsCopy.deviceIDPrompt, text: $text, onReturn: onReturn)
            .font(.body.monospaced())
            .keyboardType(.asciiCapable)
    }
}

private extension View {
    /// Beside a field, the row's title is part of what VoiceOver says. Over it, at accessibility sizes, it isn't, so there the
    /// field says it.
    func namedAlone(_ title: String) -> some View { modifier(NamedAlone(title: title)) }
}

private struct NamedAlone: ViewModifier {
    let title: String
    @Environment(\.dynamicTypeSize) private var typeSize

    func body(content: Content) -> some View {
        content.accessibilityLabel(title, isEnabled: typeSize.isAccessibilitySize)
    }
}

/// A one-line value that wraps onto more lines at accessibility sizes instead of cutting off.
private struct WrappingField: View {
    let title: String
    let prompt: String
    @Binding var text: String
    let onReturn: () -> Void
    /// What the field holds while it has a new line in it. A field that can wrap takes Return as a new line and never
    /// submits, so the new line is taken out again and counts as Return. `text` never sees it.
    @State private var returned: String?
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        TextField(title, text: typed, prompt: Text(prompt), axis: typeSize.isAccessibilitySize ? .vertical : .horizontal)
            .lineLimit(1...6)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .namedAlone(title)
            .onSubmit(onReturn)
            .onChange(of: returned) { _, new in
                guard let new else { return }
                returned = nil
                text = new.filter { !$0.isNewline }
                onReturn()
            }
    }

    private var typed: Binding<String> {
        Binding(get: { returned ?? text }, set: { new in
            if new.contains(where: \.isNewline) { returned = new } else { text = new }
        })
    }
}
