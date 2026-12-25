import RemoteStarterKit
import SwiftUI

/// The outcome of a connection test: a tinted symbol beside the message and its hint.
struct ConnectionResultRow: View {
    let state: ConnectionTestState
    let message: Message

    var body: some View {
        Label {
            VStack(alignment: .leading, spacing: 2) {
                Text(message.title)
                if let detail = message.detail {
                    Text(detail)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
            }
        } icon: {
            Image(systemName: state.symbolName).foregroundStyle(state == .ok ? Color.green : Color.red)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Previews

#Preview("Connection OK") {
    ConnectionResultRow(state: .ok, message: ConnectionTestState.ok.message!).padding()
}
#Preview("Connection unreachable") {
    ConnectionResultRow(state: .unreachable, message: ConnectionTestState.unreachable.message!).padding()
}
#Preview("Connection 401") {
    ConnectionResultRow(state: .unauthorized, message: ConnectionTestState.unauthorized.message!).padding()
}
#Preview("Connection 404") {
    ConnectionResultRow(state: .deviceNotFound, message: ConnectionTestState.deviceNotFound.message!).padding()
}
