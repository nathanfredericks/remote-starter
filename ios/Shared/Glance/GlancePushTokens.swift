import RemoteStarterKit
import WidgetKit

/// Tells the relay which widgets and Control Center buttons to reload when the car changes. The extension sends its tokens
/// when they change. The app sends them again each time it opens, because iOS may stop the extension before it is done.
nonisolated enum GlancePushTokens {
    @concurrent static func sendAll() async {
        if let info = await WidgetCenter.shared.currentPushInfo { await send([info.token], kind: .widgets) }
        if let controls = try? await ControlCenter.shared.currentControls() { await send(tokens(of: controls), kind: .controls) }
    }

    static func tokens(of controls: [ControlInfo]) -> [Data] { controls.compactMap { $0.pushInfo?.token } }

    /// A failure is not retried here: the app sends them all again.
    static func send(_ tokens: [Data], kind: PushTokenKind) async {
        guard !tokens.isEmpty, let configuration = SharedRelayAccess().load() else { return }
        let client = RelayGlanceClient(configuration: configuration)
        for token in Set(tokens) { try? await client.registerPushToken(token, kind: kind) }
    }
}
