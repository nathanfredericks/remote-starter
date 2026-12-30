#if canImport(UserNotifications)
import Foundation
import Testing
import UserNotifications
@testable import RemoteStarterKit

/// The delegate's tap method in the form iOS calls, with a completion handler. A test can't create a notification center
/// or a response, so plain objects stand in for them.
@objc private protocol TapReceiver {
    @objc(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:)
    func receive(center: NSObject, response: NSObject, completion: @escaping @Sendable () -> Void)
}

/// Stands in for the response, and for the notification, request and content iOS nests in it.
private final class TapResponse: NSObject {
    @objc let actionIdentifier: String
    @objc let userInfo: [AnyHashable: Any]
    @objc let date = Date(timeIntervalSince1970: 1_800_000_000)
    @objc var notification: TapResponse { self }
    @objc var request: TapResponse { self }
    @objc var content: TapResponse { self }

    init(_ actionIdentifier: String, userInfo: [AnyHashable: Any]) {
        self.actionIdentifier = actionIdentifier
        self.userInfo = userInfo
    }
}

@Suite(.timeLimit(.minutes(1)))
struct NotificationTapTests {
    /// Sends a tap the way iOS does. Returns whether the delegate answered on the main thread.
    private func tap(
        _ actionIdentifier: String, userInfo: [AnyHashable: Any] = [:], on delegate: NotificationCenterDelegate
    ) async -> Bool {
        await withCheckedContinuation { answered in
            unsafeBitCast(delegate, to: (any TapReceiver).self)
                .receive(center: NSObject(), response: TapResponse(actionIdentifier, userInfo: userInfo)) {
                    answered.resume(returning: Thread.isMainThread)
                }
        }
    }

    @Test func aTapOnTheNotificationIsAnsweredOnTheMainThread() async {
        let delegate = NotificationCenterDelegate(onAction: { action, _, _ in Issue.record("no button was tapped, got \(action)") })
        #expect(await tap(UNNotificationDefaultActionIdentifier, on: delegate))
    }

    @Test func aButtonRunsAndIsThenAnsweredOnTheMainThread() async {
        await confirmation { ran in
            let delegate = NotificationCenterDelegate(onAction: { action, refuelID, startUntil in
                #expect(action == .lock)
                #expect(refuelID == nil)
                #expect(startUntil == Date(timeIntervalSince1970: 1_800_000_000 + 24 * 3600))
                ran()
            })
            #expect(await tap(NotificationActionKind.lock.rawValue, on: delegate))
        }
    }

    /// From the relay's push and from the app's own notification.
    @Test("Start Car on a last notice counts for an hour", arguments: [(12.1, 1), (12.2, 24)] as [(Double, Double)])
    func startCarCountsForAsLongAsTheAlertSays(_ volts: Double, _ hours: Double) async throws {
        let push = try JSONSerialization.jsonObject(
            with: Data(#"{"alert":{"type":"LowBatteryWarning","vbat_mv":\#(Int(volts * 1000))}}"#.utf8)
        ) as! [AnyHashable: Any]
        let content = NotificationContentBuilder.content(for: .lowBatteryWarning(volts: volts))
        for userInfo in [push, UserNotificationPoster.unContent(content).userInfo] {
            await confirmation { ran in
                let delegate = NotificationCenterDelegate(onAction: { action, _, startUntil in
                    #expect(action == .start)
                    #expect(startUntil == Date(timeIntervalSince1970: 1_800_000_000 + hours * 3600))
                    ran()
                })
                #expect(await tap(NotificationActionKind.start.rawValue, userInfo: userInfo, on: delegate))
            }
        }
    }

    @Test func editFillUpNamesTheFillUpInTheRelaysPush() async throws {
        let push = #"{"aps":{"category":"rstart.category.refuelDetected"},"alert":{"type":"RefuelDetected","refuel_id":7}}"#
        let userInfo = try #require(JSONSerialization.jsonObject(with: Data(push.utf8)) as? [String: Any])
        await confirmation { ran in
            let delegate = NotificationCenterDelegate(onAction: { action, refuelID, _ in
                #expect(action == .editRefuel)
                #expect(refuelID == 7)
                ran()
            })
            _ = await tap(NotificationActionKind.editRefuel.rawValue, userInfo: userInfo, on: delegate)
        }
    }

    /// Without its own words, iOS shows only "Notification" on a locked iPhone.
    @Test func everyCategorySaysWhatItIsWhilePreviewsAreHidden() {
        let categories = UserNotificationPoster.categories()
        #expect(categories.count == NotificationCategoryKind.allCases.count)
        for category in categories {
            #expect(category.hiddenPreviewsBodyPlaceholder == NotificationCategoryKind(rawValue: category.identifier)?.hiddenPreview)
            #expect(!category.hiddenPreviewsBodyPlaceholder.isEmpty, "\(category.identifier)")
        }
        #expect(NotificationCategoryKind.walkAwayUnlocked.hiddenPreview == "Reminder")
        #expect(NotificationCategoryKind.batteryLow.hiddenPreview == "Reminder")
    }
}
#endif
