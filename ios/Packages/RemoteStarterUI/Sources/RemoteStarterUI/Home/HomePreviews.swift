#if DEBUG
import RemoteStarterKit
import SwiftUI

private func previewHome(_ fixture: PreviewFixture) -> some View {
    HomeView().environment(\.vehicleStore, PreviewStore.make(fixture))
}

#Preview("Parked, locked") { previewHome(.parkedLocked) }
#Preview("Parked, unlocked") { previewHome(.parkedUnlocked) }
#Preview("Locking") { previewHome(.locking) }
#Preview("Done, locked") { previewHome(.doneLocked) }
#Preview("Timeout, unknown") { previewHome(.timeoutUnknown) }
#Preview("Starting") { previewHome(.starting) }
#Preview("Running") { previewHome(.running) }
#Preview("Running, warm") { previewHome(.runningWarm) }
#Preview("Towed") { previewHome(.towed) }
#Preview("Driving, hidden") { previewHome(.drivingHidden) }
#Preview("Fuel too low") { previewHome(.fuelTooLow) }
#Preview("Low battery lockout") { previewHome(.lowBatteryLockout) }
#Preview("Cooldown") { previewHome(.cooldown) }
#Preview("Stale garage fix") { previewHome(.staleGarageFix) }
#Preview("Unknown location") { previewHome(.unknownLocation) }
#Preview("Offline") { previewHome(.offline) }
#Preview("Unreachable") { previewHome(.unreachable) }
#Preview("Refusal") { previewHome(.refusal(.brakePressed)) }
#Preview("Fault") { previewHome(.fault(.crankFailedNoRpm)) }

#Preview("Parked, dark") {
    previewHome(.parkedLocked).preferredColorScheme(.dark)
}

#Preview("Landscape, wide", traits: .landscapeLeft) { previewHome(.running) }

#Preview("Largest accessibility size") {
    previewHome(.parkedLocked).dynamicTypeSize(.accessibility5)
}
#endif
