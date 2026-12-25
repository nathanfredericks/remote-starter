import Foundation

public enum ActivityKind: String, Sendable, Hashable, Codable, CaseIterable {
    case engineStarted, engineStopped, locked, unlocked, trunkOpened
    case panicPressed
    case refused, fault, lowBattery, remoteStartExpired
    case firmwareUpdated, unconfirmed
    case warmupReady, walkAwayReminder
    case parked, refuelDetected, otherAlert
}

/// One row of the activity log. Title and detail are separate, never joined.
public struct ActivityEntry: Sendable, Hashable, Identifiable, Codable {
    public var id: UUID
    public var date: Date
    public var kind: ActivityKind
    public var symbolName: String
    public var title: String
    public var detail: String?

    public init(id: UUID = UUID(), date: Date, kind: ActivityKind, symbolName: String, title: String, detail: String? = nil) {
        self.id = id
        self.date = date
        self.kind = kind
        self.symbolName = symbolName
        self.title = title
        self.detail = detail
    }
}
