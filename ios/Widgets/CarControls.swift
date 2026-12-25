import AppIntents
import RemoteStarterKit
import SwiftUI
import WidgetKit

// Buttons for the Lock Screen corners, Control Center and the Action button.
// Buttons, not a lock toggle: the lock state can lag, and a toggle on an old state would send the wrong command.

/// What a control says until the car answers. Only the larger Control Center sizes show words.
@ViewBuilder
private func sendingLabel(_ isActive: Bool) -> some View {
    if isActive { Text(GlancePress.Status.sending.label) }
}

struct CarLockControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "\(AppID.bundle).control.lock") {
            ControlWidgetButton(action: GlanceLockIntent()) {
                Label(VehicleCommand.Kind.lock.title, systemImage: VehicleCommand.Kind.lock.symbolName)
            } actionLabel: {
                sendingLabel($0)
            }
        }
        .pushHandler(CarControlPushHandler.self)
        .displayName("Lock")
        .description("Locks the car.")
    }
}

struct CarUnlockControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "\(AppID.bundle).control.unlock") {
            ControlWidgetButton(action: GlanceUnlockIntent()) {
                Label(VehicleCommand.Kind.unlock.title, systemImage: VehicleCommand.Kind.unlock.symbolName)
            } actionLabel: {
                sendingLabel($0)
            }
        }
        .pushHandler(CarControlPushHandler.self)
        .displayName("Unlock")
        .description("Unlocks the car.")
    }
}

/// Shows Starting while the car cranks and Running during a run. It doesn't turn into Stop, as the widget's button does: Stop works on a locked phone and
/// Start needs Face ID, and a control has one action. A press during a run changes nothing.
struct CarStartControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "\(AppID.bundle).control.start", provider: Provider()) { run in
            ControlWidgetButton(action: GlanceStartIntent()) {
                Label(
                    run?.title ?? VehicleCommand.Kind.start.title,
                    systemImage: run?.symbolName ?? VehicleCommand.Kind.start.symbolName
                )
            } actionLabel: {
                sendingLabel($0)
            }
        }
        .pushHandler(CarControlPushHandler.self)
        .displayName("Start")
        .description("Starts the engine.")
    }

    private struct Provider: ControlValueProvider {
        var previewValue: SymbolLabel? { nil }
        func currentValue() async throws -> SymbolLabel? { await CarStateSource.current().runLabel() }
    }
}

struct CarPanicControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "\(AppID.bundle).control.panic") {
            ControlWidgetButton(action: GlancePanicIntent()) {
                Label(VehicleCommand.Kind.panicPress.title, systemImage: VehicleCommand.Kind.panicPress.symbolName)
                    // After "Hold to". The name isn't a verb, as Lock, Unlock and Start are.
                    .controlWidgetActionHint("Press Panic")
            } actionLabel: {
                sendingLabel($0)
            }
        }
        .pushHandler(CarControlPushHandler.self)
        .displayName("Panic")
        .description("Sets off the car’s alarm. Press again to stop it.")
    }
}

struct CarTrunkControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "\(AppID.bundle).control.trunk") {
            ControlWidgetButton(action: GlanceTrunkIntent()) {
                Label(VehicleCommand.Kind.trunkRelease.title, systemImage: VehicleCommand.Kind.trunkRelease.glanceSymbolName)
                    .controlWidgetActionHint("Open the Trunk")
            } actionLabel: {
                sendingLabel($0)
            }
        }
        .pushHandler(CarControlPushHandler.self)
        .displayName("Trunk")
        .description("Opens the trunk.")
    }
}
