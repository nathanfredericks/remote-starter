#if canImport(UserNotifications)
import Foundation
@preconcurrency import UserNotifications
#if canImport(ActivityKit) && os(iOS)
import ActivityKit
#endif

/// Shows banners while the app is open and passes button taps on to the app.
public final class NotificationCenterDelegate: NSObject, @MainActor UNUserNotificationCenterDelegate, Sendable {
    private let onAction: @Sendable (NotificationActionKind, _ refuelID: UInt64?, _ startUntil: Date) async -> Void
    private let liveActivityIsShowing: @Sendable () -> Bool

    public init(
        onAction: @escaping @Sendable (NotificationActionKind, _ refuelID: UInt64?, _ startUntil: Date) async -> Void,
        liveActivityIsShowing: @escaping @Sendable () -> Bool = { false }
    ) {
        self.onAction = onAction
        self.liveActivityIsShowing = liveActivityIsShowing
    }

    /// Called only while the app is open. A notification that repeats one already delivered (the relay's push for an alert
    /// the app already posted, or the other walk-away reminder) only updates the list: no second banner or sound. So does
    /// the relay's push for news the run's Live Activity is showing, which the app itself doesn't post while it is up.
    public func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        let request = notification.request
        if Self.isCoveredPush(
            identifier: request.identifier, isRemote: request.trigger is UNPushNotificationTrigger,
            liveActivityIsShowing: liveActivityIsShowing()
        ) {
            return Self.presentationOptions(listOnly: true)
        }
        let new = NotificationStamp(notification)
        let isRepeat = await center.deliveredNotifications().contains {
            NotificationContentBuilder.isRepeat(new, of: NotificationStamp($0))
        }
        return Self.presentationOptions(listOnly: isRepeat)
    }

    /// True for a relay push about news the showing Live Activity already gives: the run ended, a stall, a failed start.
    static func isCoveredPush(identifier: String, isRemote: Bool, liveActivityIsShowing: Bool) -> Bool {
        isRemote && liveActivityIsShowing && NotificationContentBuilder.isCoveredByLiveActivity(identifier: identifier)
    }

    static func presentationOptions(listOnly: Bool) -> UNNotificationPresentationOptions {
        listOnly ? [.list] : [.banner, .list, .sound]
    }

    /// On the main actor so that iOS gets its answer on the main thread. Other apps report a crash when it comes from
    /// another one.
    @MainActor public func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard let action = NotificationActionKind(rawValue: response.actionIdentifier) else { return }
        let notification = response.notification
        let alert = notification.request.content.userInfo["alert"] as? [String: Any]
        let volts = (alert?["vbat_mv"] as? Int).map { Double($0) / 1000 }
        let startUntil = notification.date.addingTimeInterval(NotificationContentBuilder.startOfferLifetime(volts: volts))
        // The relay's push about a fill-up carries its number.
        await onAction(action, alert?["refuel_id"] as? UInt64, startUntil)
    }
}

/// Posts alerts as local notifications through `UNUserNotificationCenter`. The relay also pushes alerts by APNs with the
/// same wording, category, thread and identifier, so the push and the local notification for one alert are one
/// notification; whichever comes second is not shown again.
public final class UserNotificationPoster: NotificationPoster {
    private let center: UNUserNotificationCenter
    private let vehicleIDProvider: @Sendable () -> String
    private let delegate: NotificationCenterDelegate
    private let liveActivityIsShowing: @Sendable () -> Bool

    /// - Parameters:
    ///   - vehicleID: The current device ID, read on every post, so a device ID set or changed after launch is used.
    ///     Names the notification thread. An empty answer means no device ID yet.
    ///   - onAction: Called when the user taps one of the notification's buttons, with the relay's number for the fill-up
    ///     the notification is about, if it is about one, and until when Start Car on it may start the car.
    ///   - liveActivityIsShowing: Whether the run's Live Activity is up (default: asks ActivityKit). Notices it covers are
    ///     neither posted nor bannered.
    public init(
        vehicleID: @escaping @Sendable () -> String = { NotificationContentBuilder.defaultVehicleID },
        center: UNUserNotificationCenter = .current(),
        onAction: @escaping @Sendable (NotificationActionKind, _ refuelID: UInt64?, _ startUntil: Date) async -> Void = { _, _, _ in },
        liveActivityIsShowing: (@Sendable () -> Bool)? = nil
    ) {
        self.center = center
        vehicleIDProvider = vehicleID
        let liveActivityIsShowing = liveActivityIsShowing ?? { Self.liveActivityIsShowing }
        self.liveActivityIsShowing = liveActivityIsShowing
        delegate = NotificationCenterDelegate(onAction: onAction, liveActivityIsShowing: liveActivityIsShowing)
    }

    /// A fixed device ID.
    public convenience init(
        vehicleID: String,
        center: UNUserNotificationCenter = .current(),
        onAction: @escaping @Sendable (NotificationActionKind, _ refuelID: UInt64?, _ startUntil: Date) async -> Void = { _, _, _ in },
        liveActivityIsShowing: (@Sendable () -> Bool)? = nil
    ) {
        self.init(vehicleID: { vehicleID }, center: center, onAction: onAction, liveActivityIsShowing: liveActivityIsShowing)
    }

    /// The device ID to build identifiers from, now. The relay writes device IDs in lower case, and its pushes carry
    /// identifiers built from it.
    var vehicleID: String {
        let id = vehicleIDProvider().trimmingCharacters(in: .whitespacesAndNewlines)
        return (id.isEmpty ? NotificationContentBuilder.defaultVehicleID : id).lowercased()
    }

    /// Registers the action categories and takes over as the center's delegate. Call once at launch.
    @MainActor public func install() {
        center.delegate = delegate
        center.setNotificationCategories(Self.categories())
    }

    /// Asks for permission without waiting for the answer to matter. Used by DEBUG launch arguments.
    public func requestAuthorization() async {
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
    }

    public func post(alert: AlertEvent, snapshot: Snapshot) async {
        // The relay sends its own push for a parking or a fill-up, and these only feed the activity log.
        guard NotificationContentBuilder.notifies(alert) else { return }
        let content = NotificationContentBuilder.content(for: alert, snapshot: snapshot, vehicleID: vehicleID)
        await post(content)
    }

    public func post(notification: AppNotification) async {
        await post(NotificationContentBuilder.content(for: notification, vehicleID: vehicleID))
    }

    public func removeWalkAwayReminder(before date: Date) async {
        let reminders = await center.deliveredNotifications().filter {
            $0.request.content.categoryIdentifier == NotificationCategoryKind.walkAwayUnlocked.rawValue && $0.date < date
        }
        center.removeDeliveredNotifications(withIdentifiers: reminders.map(\.request.identifier))
    }

    /// True while the run's Live Activity is on the Lock Screen, including its final state, which stays up for a while.
    static var liveActivityIsShowing: Bool {
        #if canImport(ActivityKit) && os(iOS)
        Activity<RunActivityAttributes>.activities.contains { $0.activityState != .dismissed }
        #else
        false
        #endif
    }

    /// Posts built content right away. The identifier is the same for each kind of notification, so a repeat replaces
    /// the one already showing. Notices the Live Activity already shows are skipped while it is up, and so is news the
    /// relay's push already delivered.
    public func post(_ content: NotificationContent, after delay: TimeInterval? = nil) async {
        if content.coveredByLiveActivity, liveActivityIsShowing() { return }
        if delay == nil {
            let new = NotificationStamp(identifier: content.identifier, title: content.title, body: content.body, date: Date())
            let delivered = await center.deliveredNotifications()
            if delivered.contains(where: { NotificationContentBuilder.isRepeat(new, of: NotificationStamp($0)) }) { return }
        }
        let request = UNNotificationRequest(
            identifier: content.identifier, content: Self.unContent(content),
            trigger: delay.map { UNTimeIntervalNotificationTrigger(timeInterval: max($0, 1), repeats: false) }
        )
        try? await center.add(request)
    }

    static func unContent(_ content: NotificationContent) -> UNMutableNotificationContent {
        let result = UNMutableNotificationContent()
        result.title = content.title
        result.body = content.body
        result.threadIdentifier = content.threadIdentifier
        result.categoryIdentifier = content.categoryIdentifier
        result.interruptionLevel = Self.interruptionLevel(content.level)
        result.sound = content.level == .passive ? nil : .default
        // Where the relay's push has it too.
        if let volts = content.batteryVolts { result.userInfo = ["alert": ["vbat_mv": Int((volts * 1000).rounded())]] }
        return result
    }

    static func interruptionLevel(_ level: NotificationLevel) -> UNNotificationInterruptionLevel {
        switch level {
        case .passive: .passive
        case .active: .active
        case .timeSensitive: .timeSensitive
        }
    }

    /// Buttons that run in the background never open the app.
    static func options(for action: NotificationActionKind) -> UNNotificationActionOptions {
        var options: UNNotificationActionOptions = []
        if !action.runsInBackground { options.insert(.foreground) }
        return options
    }

    static func categories() -> Set<UNNotificationCategory> {
        Set(NotificationCategoryKind.allCases.map { kind in
            UNNotificationCategory(
                identifier: kind.rawValue,
                actions: kind.actions.map { action in
                    UNNotificationAction(
                        identifier: action.rawValue, title: action.title,
                        options: Self.options(for: action),
                        icon: UNNotificationActionIcon(systemImageName: action.symbolName)
                    )
                },
                intentIdentifiers: [], hiddenPreviewsBodyPlaceholder: kind.hiddenPreview, options: []
            )
        })
    }
}

extension NotificationStamp {
    init(_ notification: UNNotification) {
        let content = notification.request.content
        self.init(identifier: notification.request.identifier, title: content.title, body: content.body, date: notification.date)
    }
}
#endif
