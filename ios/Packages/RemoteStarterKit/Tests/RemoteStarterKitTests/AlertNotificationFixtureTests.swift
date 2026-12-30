import Foundation
import Testing
@testable import RemoteStarterKit

#if canImport(UserNotifications)
import UserNotifications
#endif

/// `crates/relay-server/tests/fixtures/alert_notifications.json`: the notification for every car alert. The relay's
/// `tests/notification_fixture.rs` checks its APNs pushes against the same file, so a push and the app's local
/// notification for one alert read the same and share one identifier.
private let fixtureURL = URL(filePath: #filePath)
    .deletingLastPathComponent() // RemoteStarterKitTests
    .deletingLastPathComponent() // Tests
    .deletingLastPathComponent() // RemoteStarterKit
    .deletingLastPathComponent() // Packages
    .deletingLastPathComponent() // ios
    .deletingLastPathComponent() // repository root
    .appending(path: "crates/relay-server/tests/fixtures/alert_notifications.json")

private func fixture() throws -> [String: Any] {
    let data = try Data(contentsOf: fixtureURL)
    return try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
}

/// The fixture's alert, in the WebSocket `alert` object's shape.
private func alert(_ json: [String: Any]) throws -> AlertEvent {
    func int(_ key: String) throws -> Int { try #require(json[key] as? Int, "\(key) in \(json)") }
    switch json["kind"] as? String {
    case "fault": return .fault(try #require(FaultCode(rawValue: json["fault"] as? String ?? "")))
    case "low_battery_warning": return .lowBatteryWarning(volts: Double(try int("vbat_mv")) / 1000)
    case "remote_start_expired": return .remoteStartExpired
    case "ota_completed": return .otaCompleted(version: FirmwareVersion(wireValue: UInt32(try int("firmware_version"))))
    case "warmup_ready": return .warmupReady(coolantC: try int("coolant_c"))
    case "parked": return .parked
    case "refuel_detected": return .refuelDetected
    default: throw FixtureError.unknown("\(json)")
    }
}

private func snapshot(_ json: [String: Any]) throws -> Snapshot {
    var snapshot = PreviewFixtures.baseSnapshot()
    switch json["state"] as? String {
    case "parked": snapshot.vehicleState = .parked
    case "low_battery_lockout": snapshot.vehicleState = .lowBatteryLockout
    case "hibernating": snapshot.vehicleState = .hibernating
    case "fault_cooldown": snapshot.vehicleState = .faultCooldown(endsAt: Date().addingTimeInterval(60))
    default: throw FixtureError.unknown("\(json)")
    }
    snapshot.startLockout = json["start_lockout"] as? Bool ?? false
    snapshot.fuel = (json["fuel_pct_x2"] as? Int).map { FuelReading(percent: Double($0) / 2, observedAt: Date()) }
    snapshot.needsRepair = json["needs_repair"] as? Bool ?? false
    return snapshot
}

private enum FixtureError: Error { case unknown(String) }

/// The relay formats numbers as in English (Canada), so the comparison does too, whatever the machine's region.
private let relayLocale = Locale(identifier: "en_CA")

/// The fixture's alert kinds, one per `AlertEvent` case the relay can send.
private enum WireKind: String, CaseIterable {
    case fault, lowBatteryWarning = "low_battery_warning", remoteStartExpired = "remote_start_expired"
    case otaCompleted = "ota_completed", warmupReady = "warmup_ready"
    case parked, refuelDetected = "refuel_detected"

    /// No default: a new `AlertEvent` case does not compile until it is named here, and then
    /// `theFixtureCoversEveryAlertKind` fails until the fixture has a case for it.
    init?(_ event: AlertEvent) {
        switch event {
        case .fault: self = .fault
        case .lowBatteryWarning: self = .lowBatteryWarning
        case .remoteStartExpired: self = .remoteStartExpired
        case .otaCompleted: self = .otaCompleted
        case .warmupReady: self = .warmupReady
        case .parked: self = .parked
        case .refuelDetected: self = .refuelDetected
        case .unknown: return nil // the app's own fallback, never sent by the relay
        }
    }
}

struct AlertNotificationFixtureTests {
    @Test func everyAlertMatchesTheRelaysPush() throws {
        try Formatting.$locale.withValue(relayLocale) { try checkEveryAlert() }
    }

    private func checkEveryAlert() throws {
        let f = try fixture()
        let vehicleID = try #require(f["device_id"] as? String)
        let cases = try #require(f["alerts"] as? [[String: Any]])
        #expect(cases.count == 28)
        for item in cases {
            let event = try alert(try #require(item["alert"] as? [String: Any]))
            let snap = try snapshot(try #require(item["snapshot"] as? [String: Any]))
            let built = NotificationContentBuilder.content(for: event, snapshot: snap, vehicleID: vehicleID)
            #expect(NotificationContentBuilder.notifies(event), "\(item)")
            #expect(built.title == item["title"] as? String, "\(item)")
            #expect(built.body == item["body"] as? String, "\(item)")
            #expect(built.level.rawValue == item["level"] as? String, "\(item)")
            #expect(built.categoryIdentifier == item["category"] as? String, "\(item)")
            #expect(built.identifier == item["identifier"] as? String, "\(item)")
            #expect(built.threadIdentifier == f["thread"] as? String, "\(item)")
        }
    }

    @Test func kindsTheAppDoesNotNotifyAreNotPushedEither() throws {
        let kinds = try #require(try fixture()["not_notified"] as? [[String: Any]])
        #expect(!kinds.isEmpty)
        for kind in kinds { #expect(!NotificationContentBuilder.notifies(try alert(kind)), "\(kind)") }
        #expect(!NotificationContentBuilder.notifies(.unknown))
    }

    @Test func theFixtureCoversEveryFault() throws {
        let cases = try #require(try fixture()["alerts"] as? [[String: Any]])
        let named = Set(cases.compactMap { ($0["alert"] as? [String: Any])?["fault"] as? String })
        for code in FaultCode.allCases where code != .unknown {
            #expect(named.contains(code.rawValue), "\(code.rawValue) missing from the fixture")
        }
    }

    @Test func theFixtureCoversEveryAlertKind() throws {
        let f = try fixture()
        let notified = try #require(f["alerts"] as? [[String: Any]]).compactMap { $0["alert"] as? [String: Any] }
        let quiet = try #require(f["not_notified"] as? [[String: Any]])
        var covered = Set<WireKind>()
        for json in notified + quiet {
            let kind = try #require(WireKind(rawValue: json["kind"] as? String ?? ""), "\(json)")
            #expect(WireKind(try alert(json)) == kind, "\(json)")
            covered.insert(kind)
        }
        for kind in WireKind.allCases { #expect(covered.contains(kind), "\(kind.rawValue) missing from the fixture") }
    }

    /// The relay's own pushes: the walk-away title is the app's (the bodies differ on purpose: the relay fires on a timer
    /// after parking, the app when the phone leaves); the climate titles are the app's (the relay's bodies give tomorrow's
    /// forecast and what to set, the app's says the current temperature); the fill-up title and body are the app's.
    @Test func relayComposedPushesUseTheAppsWording() throws {
        try Formatting.$locale.withValue(relayLocale) { try checkRelayComposedWording() }
    }

    private func checkRelayComposedWording() throws {
        let f = try fixture()
        let vehicleID = try #require(f["device_id"] as? String)
        let n = try #require(f["app_notifications"] as? [String: [String: Any]])

        let walk = try #require(n["walk_away_unlocked"])
        let walkContent = NotificationContentBuilder.content(for: .walkAwayUnlocked, vehicleID: vehicleID)
        #expect(walkContent.title == walk["title"] as? String)
        #expect(walkContent.body == walk["app_body"] as? String)
        #expect(walk["relay_body"] as? String != walkContent.body)
        let unknown = try #require(n["lock_unknown"])
        let unknownContent = NotificationContentBuilder.content(for: .walkAwayLockUnknown, vehicleID: vehicleID)
        #expect(unknownContent.title == unknown["title"] as? String)
        #expect(unknownContent.body == unknown["app_body"] as? String)

        let climate = try #require(n["climate_reminder"]?["cases"] as? [[String: Any]])
        #expect(climate.count == 3)
        for item in climate {
            let need: ClimateReminderSettings.Need = switch item["need"] as? String {
            case "heat": .heat
            case "cool": .cool
            default: .none
            }
            let reading = try #require(item[need == .cool ? "high_c" : "low_c"] as? Int)
            let built = NotificationContentBuilder.content(for: .climateReminder(need: need, outsideC: reading), vehicleID: vehicleID)
            #expect(built.title == item["title"] as? String, "\(item)")
        }

        let refuel = try #require(n["refuel_detected"])
        let refuels = try #require(refuel["cases"] as? [[String: Any]])
        #expect(!refuels.isEmpty)
        for item in refuels {
            let litres = Double(try #require(item["litres_ml"] as? Int)) / 1000
            let centsPerLitre = (item["price_tenths_cent_per_l"] as? Int).map { Double($0) / 10 }
            let fillUp = Refuel(date: Date(), pctBefore: 20, pctAfter: 95, estimatedLitres: litres, priceZone: .zone(2), centsPerLitre: centsPerLitre)
            let built = NotificationContentBuilder.content(for: .refuelDetected(fillUp), vehicleID: vehicleID)
            #expect(built.title == refuel["title"] as? String, "\(item)")
            #expect(built.body == item["body"] as? String, "\(item)")
        }
    }

    @Test func relayComposedPushesShareTheAppsIdentifiers() throws {
        let f = try fixture()
        let vehicleID = try #require(f["device_id"] as? String)
        let expected = try #require(f["app_notifications"] as? [String: [String: Any]])
        let refuel = Refuel(date: Date(), pctBefore: 20, pctAfter: 95, estimatedLitres: 35, priceZone: .zone(2), centsPerLitre: 154.6)
        let built: [String: NotificationContent] = [
            "walk_away_unlocked": NotificationContentBuilder.content(for: .walkAwayUnlocked, vehicleID: vehicleID),
            "lock_unknown": NotificationContentBuilder.content(for: .walkAwayLockUnknown, vehicleID: vehicleID),
            "climate_reminder": NotificationContentBuilder.content(for: .climateReminder(need: .heat, outsideC: -8), vehicleID: vehicleID),
            "refuel_detected": NotificationContentBuilder.content(for: .refuelDetected(refuel), vehicleID: vehicleID),
        ]
        #expect(Set(built.keys) == Set(expected.keys))
        for (name, content) in built {
            #expect(content.identifier == expected[name]?["identifier"] as? String, "\(name)")
            #expect(content.categoryIdentifier == expected[name]?["category"] as? String, "\(name)")
            #expect(content.level.rawValue == expected[name]?["level"] as? String, "\(name)")
            #expect(content.threadIdentifier == f["thread"] as? String, "\(name)")
        }
    }

    @Test func identifiersFitTheCollapseIDLimit() {
        // APNs rejects an `apns-collapse-id` over 64 bytes, and the relay sends these identifiers as one.
        let vehicleID = "ffffffffffffffff"
        for code in FaultCode.allCases {
            let id = NotificationContentBuilder.content(for: .fault(code), vehicleID: vehicleID).identifier
            #expect(id.utf8.count <= 64, "\(id)")
        }
    }
}

struct RepeatNotificationTests {
    private let start = Date(timeIntervalSince1970: 1_800_000_000)

    private func stamp(_ id: String, _ title: String = "Engine computer silent", _ body: String = "The engine computer didn’t respond.",
                       after seconds: TimeInterval) -> NotificationStamp {
        NotificationStamp(identifier: id, title: title, body: body, date: start.addingTimeInterval(seconds))
    }

    @Test func theSameAlertArrivingTwiceIsARepeat() {
        let id = "rstart.a1b2c3d4e5f60718.fault.canBusFault"
        #expect(NotificationContentBuilder.isRepeat(stamp(id, after: 5), of: stamp(id, after: 0)))
        #expect(NotificationContentBuilder.isRepeat(stamp(id, after: 600), of: stamp(id, after: 0)))
    }

    @Test func newsIsNotARepeat() {
        let id = "rstart.a1b2c3d4e5f60718.lowBattery"
        let warning = stamp(id, "Battery low", "The battery is at 12.1 V. Drive the car to charge it.", after: 0)
        let locked = stamp(id, "Start locked", "The battery is at 11.8 V, so Start is turned off.", after: 60)
        #expect(!NotificationContentBuilder.isRepeat(locked, of: warning), "a new tier is news")
        let later = stamp(id, "Battery low", "The battery is at 12.1 V. Drive the car to charge it.", after: 601)
        #expect(!NotificationContentBuilder.isRepeat(later, of: warning), "the same alert after ten minutes is shown again")
        let other = stamp("rstart.a1b2c3d4e5f60718.fault.midRunStall", after: 5)
        #expect(!NotificationContentBuilder.isRepeat(other, of: stamp("rstart.a1b2c3d4e5f60718.fault.canBusFault", after: 0)))
        let same = stamp("rstart.a1b2c3d4e5f60718.fault.canBusFault", after: 0)
        #expect(!NotificationContentBuilder.isRepeat(same, of: same), "a notification never repeats itself")
    }

    @Test func theRelayAndPhoneWalkAwayRemindersAreOneReminder() {
        let id = "rstart.a1b2c3d4e5f60718.walkAwayUnlocked"
        let phone = stamp(id, "Your car is unlocked", "You walked away from it.", after: 0)
        let relay = stamp(id, "Your car is unlocked", "The car is parked and unlocked. Lock it from here.", after: 40 * 60)
        #expect(NotificationContentBuilder.isRepeat(relay, of: phone))
        #expect(NotificationContentBuilder.isRepeat(stamp(id, "Your car is unlocked", "You walked away from it.", after: 50 * 60), of: relay))
        let nextDay = stamp(id, "Your car is unlocked", "You walked away from it.", after: 24 * 3600)
        #expect(!NotificationContentBuilder.isRepeat(nextDay, of: relay))
    }

    /// The same button failing twice for the same reason has to say so twice.
    @Test("How a command went is always shown", arguments: [
        AppNotification.commandFailed(.lock, reason: "Can’t reach your relay"), .commandNotConfirmed(.panicPress), .autoLocked, .autoLockFailed(reason: nil),
    ])
    func aResultIsNeverARepeat(_ notification: AppNotification) {
        let content = NotificationContentBuilder.content(for: notification)
        let first = stamp(content.identifier, content.title, content.body, after: 0)
        #expect(!NotificationContentBuilder.isRepeat(stamp(content.identifier, content.title, content.body, after: 60), of: first))
    }

    #if canImport(UserNotifications)
    @Test func aRepeatOnlyUpdatesTheList() {
        #expect(NotificationCenterDelegate.presentationOptions(listOnly: true) == [.list])
        #expect(NotificationCenterDelegate.presentationOptions(listOnly: false) == [.banner, .list, .sound])
    }

    @Test func aPushTheLiveActivityCoversOnlyUpdatesTheList() {
        let covered = ["runEnded", "fault.crankFailedNoRpm", "fault.midRunStall"].map { "rstart.a1b2c3d4e5f60718.\($0)" }
        for id in covered {
            #expect(NotificationCenterDelegate.isCoveredPush(identifier: id, isRemote: true, liveActivityIsShowing: true), "\(id)")
            #expect(!NotificationCenterDelegate.isCoveredPush(identifier: id, isRemote: true, liveActivityIsShowing: false),
                    "no Live Activity: \(id) banners")
            #expect(!NotificationCenterDelegate.isCoveredPush(identifier: id, isRemote: false, liveActivityIsShowing: true),
                    "the app's own notification is not posted while the activity is up, so a local one banners")
        }
        for id in ["rstart.a1b2c3d4e5f60718.fault.canBusFault", "rstart.a1b2c3d4e5f60718.engineWarm", "rstart.a1b2c3d4e5f60718.walkAwayUnlocked",
                   "runEnded", "other.a1b2c3d4e5f60718.runEnded", "rstart.a1b2c3d4e5f60718.fault.midRunStallX"] {
            #expect(!NotificationCenterDelegate.isCoveredPush(identifier: id, isRemote: true, liveActivityIsShowing: true), "\(id)")
        }
    }

    @Test func theLiveActivityCoversTheSameAlertsLocallyAndByPush() {
        for alert in NotificationContentBuilder.liveActivityCoveredAlerts {
            let id = NotificationContentBuilder.identifier(for: alert, vehicleID: "a1b2c3d4e5f60718")
            #expect(NotificationContentBuilder.isCoveredByLiveActivity(identifier: id), "\(alert)")
        }
        let horn = NotificationContentBuilder.identifier(for: .fault(.canBusFault), vehicleID: "a1b2c3d4e5f60718")
        #expect(!NotificationContentBuilder.isCoveredByLiveActivity(identifier: horn))
    }
    #endif
}
