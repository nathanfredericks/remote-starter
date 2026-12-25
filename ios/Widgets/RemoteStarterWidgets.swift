import SwiftUI
import WidgetKit

@main
struct RemoteStarterWidgetsBundle: WidgetBundle {
    var body: some Widget {
        RunLiveActivity()
        CarSpotWidget()
        CarPanelWidget()
        CarLineWidget()
        CarLockControl()
        CarUnlockControl()
        CarStartControl()
        CarPanicControl()
        CarTrunkControl()
    }
}
