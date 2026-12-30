import Foundation
import Testing
@testable import RemoteStarterKit

struct NotificationContentTests {
    private func content(_ alert: AlertEvent, snapshot: Snapshot? = nil) -> NotificationContent {
        NotificationContentBuilder.content(for: alert, snapshot: snapshot, vehicleID: "a1b2c3d4e5f60718")
    }

    @Test func ordinaryFaultsAreNotTimeSensitive() {
        let ordinary: [AlertEvent] = [
            .fault(.unauthorizedBrakeAbort), .fault(.crankFailedNoRpm), .fault(.midRunStall),
            .fault(.lowFuelCutoff), .lowBatteryWarning(volts: 12.1),
        ]
        for alert in ordinary { #expect(content(alert).level == .active, "\(alert)") }
    }

    @Test func nothingIsCritical() {
        let levels = NotificationLevel.allCases.map(\.rawValue)
        #expect(levels == ["passive", "active", "timeSensitive"])
    }

    @Test func lockoutAndHibernatingAreTimeSensitiveButAWarningIsNot() {
        var warning = PreviewFixtures.baseSnapshot()
        warning.lowBatteryWarning = true
        var locked = warning
        locked.vehicleState = .lowBatteryLockout
        locked.startLockout = true
        var sleeping = warning
        sleeping.vehicleState = .hibernating
        let titles = [
            content(.lowBatteryWarning(volts: 12.1), snapshot: warning),
            content(.lowBatteryWarning(volts: 11.8), snapshot: locked),
            content(.lowBatteryWarning(volts: 11.55), snapshot: sleeping),
        ]
        #expect(titles.map(\.title) == ["Battery low", "Start locked", "Car hibernating"])
        #expect(titles.map(\.level) == [.active, .timeSensitive, .timeSensitive])
        #expect(titles[0].body == "The battery is at 12.1 V. Start the car to charge it. Make sure it’s out in the open first.")
    }

    @Test func activeAndPassiveAlerts() {
        #expect(content(.remoteStartExpired).level == .active)
        #expect(content(.warmupReady(coolantC: 55)).level == .active)
        #expect(content(.otaCompleted(version: FirmwareVersion(1, 3, 0))).level == .active)
        #expect(content(.fault(.otaVerifyFailed)).level == .active)
        #expect(content(.fault(.otaRolledBack)).level == .active)
        #expect(content(.fault(.expanderBusFault)).level == .passive)
        #expect(content(.fault(.canBusFault)).level == .passive)
    }

    @Test func everyAlertHasShortTitleAndSentenceBody() {
        let alerts: [AlertEvent] = FaultCode.allCases.map { .fault($0) } + [
            .lowBatteryWarning(volts: 12.1), .remoteStartExpired, .otaCompleted(version: FirmwareVersion(1, 3, 0)),
            .warmupReady(coolantC: 55),
        ]
        for alert in alerts {
            let built = content(alert)
            #expect(!built.title.isEmpty && built.title.count <= 28, "\(built.title)")
            #expect(built.body.hasSuffix("."), "\(built.body)")
            for token in CopyTests.banned {
                #expect(!built.title.contains(token) && !built.body.contains(token), "\(built.body)")
            }
        }
    }

    @Test func copyForKeyAlerts() {
        #expect(content(.fault(.crankFailedNoRpm)).title == "Car didn’t start")
        #expect(content(.fault(.crankFailedNoRpm)).body == "The car tried to start, but the engine didn’t run.")
        #expect(content(.fault(.unauthorizedBrakeAbort)).body == "The brake was pressed.")
        #expect(content(.remoteStartExpired).body == "The engine turned off when the run time was up.")
        #expect(content(.remoteStartExpired).title == "Run ended")
    }

    @Test func threadIsPerVehicle() {
        #expect(content(.fault(.expanderBusFault)).threadIdentifier == "vehicle.a1b2c3d4e5f60718")
        let other = NotificationContentBuilder.content(for: .fault(.expanderBusFault), vehicleID: "0000000000000001")
        #expect(other.threadIdentifier != content(.fault(.expanderBusFault)).threadIdentifier)
    }

    @Test func categoriesOfferUsefulActions() {
        // Tapping a notification already opens the app, so these have no buttons.
        for alert in [AlertEvent.fault(.crankFailedNoRpm), .fault(.midRunStall), .remoteStartExpired, .fault(.expanderBusFault), .lowBatteryWarning(volts: 12.1)] {
            #expect(content(alert).category.actions.isEmpty, "\(alert)")
        }
        #expect(content(.fault(.expanderBusFault)).categoryIdentifier == "rstart.category.activity")
    }

    @Test func eachKindHasOneStableIdentifier() {
        let first = content(.fault(.midRunStall)).identifier
        #expect(first == content(.fault(.midRunStall)).identifier)
        #expect(first != content(.fault(.crankFailedNoRpm)).identifier)
    }

    @Test func runEndedAndFailedStartAreCoveredByTheLiveActivity() {
        for alert in [AlertEvent.remoteStartExpired, .fault(.crankFailedNoRpm), .fault(.midRunStall)] {
            #expect(content(alert).coveredByLiveActivity, "\(alert)")
        }
        #expect(!content(.fault(.lowFuelCutoff)).coveredByLiveActivity)
    }
}
