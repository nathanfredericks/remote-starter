import WidgetKit

/// Having these is what makes iOS hand out push tokens for the widgets and controls.
struct CarWidgetPushHandler: WidgetPushHandler {
    func pushTokenDidChange(_ pushInfo: WidgetPushInfo, widgets: [WidgetInfo]) {
        let token = pushInfo.token
        Task { await GlancePushTokens.send([token], kind: .widgets) }
    }
}

struct CarControlPushHandler: ControlPushHandler {
    func pushTokensDidChange(controls: [ControlInfo]) {
        let tokens = GlancePushTokens.tokens(of: controls)
        Task { await GlancePushTokens.send(tokens, kind: .controls) }
    }
}
