import CoreImage.CIFilterBuiltins
import RemoteStarterKit
import SwiftUI

extension View {
    /// For a scroll view under a bar with a title or controls. The edge is soft, but at accessibility sizes the letters are too
    /// large to fade out in time and would show through the bar's own words, so there the bar gets a solid edge.
    func scrollsUnderBar(at edge: Edge.Set) -> some View {
        modifier(BarEdge(edge: edge))
    }
}

private struct BarEdge: ViewModifier {
    let edge: Edge.Set
    @Environment(\.dynamicTypeSize) private var typeSize

    func body(content: Content) -> some View {
        content.scrollEdgeEffectStyle(typeSize.isAccessibilitySize ? .hard : .soft, for: edge)
    }
}

/// The symbol above the words at accessibility sizes. Beside them it leaves too little room, and a long word is broken.
struct StackedLabelStyle: LabelStyle {
    @Environment(\.dynamicTypeSize) private var typeSize

    func makeBody(configuration: Configuration) -> some View {
        if typeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 4) {
                configuration.icon.accessibilityHidden(true)
                configuration.title
            }
        } else {
            Label(configuration)
        }
    }
}

/// The standard close button for a sheet, in the trailing slot, where it renders as the neutral glass X (the confirmation slot makes it prominent blue).
struct SheetCloseButton: ToolbarContent {
    let action: () -> Void

    var body: some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            Button(role: .close, action: action)
        }
    }
}

/// A Label with a grey symbol, for rows whose icon is only a label.
struct GreyLabel: View {
    let title: String
    let symbolName: String

    var body: some View {
        Label { Text(title) } icon: { Image(systemName: symbolName).foregroundStyle(.secondary) }
    }
}

/// Speaks `text` through VoiceOver. Used for results that arrive on their own, such as a check finishing.
@MainActor
func announce(_ text: String) {
    AccessibilityNotification.Announcement(text).post()
}

/// A label with a field. Beside each other normally; at accessibility sizes the label sits over the field, so nothing truncates.
struct LabeledField<Field: View>: View {
    let title: String
    @ViewBuilder let field: Field
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        if typeSize.isAccessibilitySize {
            VStack(alignment: .leading, spacing: 4) {
                Text(title)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                field.multilineTextAlignment(.leading)
            }
        } else {
            LabeledContent(title) { field.multilineTextAlignment(.trailing) }
        }
    }
}

/// The unit beside a number field. It stays in view while the field is empty, so the field's prompt is an example number without a unit.
/// A field whose prompt is a word leaves it out until there is a number.
/// VoiceOver skips it, so the field's own label has to say the unit.
struct FieldUnit: View {
    let symbol: String

    var body: some View {
        Text(symbol)
            .foregroundStyle(.secondary)
            .accessibilityHidden(true)
    }
}

/// A footnote with a warning symbol. The colour stays on the symbol. The words are black or white, also in a form's footer,
/// where the primary style would be the footer's grey.
struct WarningFootnote: View {
    let text: String
    var tint: Color = .orange

    var body: some View {
        Label {
            Text(text).foregroundStyle(Color.primary)
        } icon: {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(tint)
        }
    }
}

/// How a result row is tinted. Blue stays for actions, so results use green, orange and red.
enum ResultTint {
    case success, warning, failure, neutral

    var color: Color {
        switch self {
        case .success: .green
        case .warning: .orange
        case .failure: .red
        case .neutral: .secondary
        }
    }
}

/// The public key as one wrapping block of hex, with Copy and Share. Used by Settings and onboarding.
/// The text itself can't be selected, because a copy of it would have the spaces between its groups.
struct PublicKeyBlock: View {
    let hex: String
    @State private var copied = false

    var body: some View {
        Text(SigningKeyFormat.grouped(hex))
            .font(.body.monospaced())
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(SettingsCopy.publicKey)
            .accessibilityValue(hex.map(String.init).joined(separator: " "))
        Button {
            UIPasteboard.general.string = hex
            copied = true
            announce(SettingsCopy.copied)
            Task {
                try? await Task.sleep(for: .seconds(2))
                copied = false
            }
        } label: {
            Label(copied ? SettingsCopy.copied : SettingsCopy.copy, systemImage: copied ? "checkmark" : "doc.on.doc")
                .contentTransition(.opacity)
                .animation(.sheetFade, value: copied)
        }
        .sensoryFeedback(.success, trigger: copied) { _, new in new }
        ShareLink(item: hex) {
            Label(SettingsCopy.share, systemImage: "square.and.arrow.up")
        }
    }
}

/// A QR code of `text`, drawn crisp: the generator's pixels are scaled up with no smoothing.
struct QRCodeView: View {
    let text: String

    var body: some View {
        if let image = Self.render(text) {
            Image(uiImage: image)
                .interpolation(.none)
                .resizable()
                .scaledToFit()
                .accessibilityLabel(OnboardingCopy.qrLabel)
        }
    }

    private static let context = CIContext()

    static func render(_ text: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let output = filter.outputImage else { return nil }
        // Scale by a whole number so every module is a block of whole pixels.
        let scaled = output.transformed(by: CGAffineTransform(scaleX: 12, y: 12))
        guard let cgImage = context.createCGImage(scaled, from: scaled.extent) else { return nil }
        return UIImage(cgImage: cgImage)
    }
}
