import Foundation
import os
import SQLite3
import SwiftData

/// The SwiftData row behind the activity log. Text is stored as already localised strings.
@Model
public final class ActivityRecord {
    @Attribute(.unique) public var id: UUID
    public var date: Date
    public var kindRaw: String
    public var symbolName: String
    public var title: String
    public var detail: String?

    public init(entry: ActivityEntry) {
        id = entry.id
        date = entry.date
        kindRaw = entry.kind.rawValue
        symbolName = entry.symbolName
        title = entry.title
        detail = entry.detail
    }

    public var entry: ActivityEntry {
        ActivityEntry(
            id: id, date: date, kind: ActivityKind(rawValue: kindRaw) ?? .refused,
            symbolName: symbolName, title: title, detail: detail
        )
    }
}

public enum RemoteStarterPersistence {
    fileprivate static let log = Logger(subsystem: AppID.bundle, category: "Persistence")

    /// The app's activity log, on disk. A damaged file is moved aside, never deleted, and a new log starts. When the file
    /// can't be opened for any other reason, it stays where it is and this launch keeps its log in memory.
    @MainActor
    public static func activityLog(_ configuration: ModelConfiguration = ModelConfiguration(isStoredInMemoryOnly: false)) -> any ActivityLogging {
        do {
            return SwiftDataActivityLog(container: try makeContainer(configuration))
        } catch {
            log.error("Could not open the activity log: \(String(describing: error), privacy: .public)")
        }
        guard isDamaged(configuration.url) else { return InMemoryActivityLog() }
        do {
            try moveAside(configuration.url)
            return SwiftDataActivityLog(container: try makeContainer(configuration))
        } catch {
            log.error("Could not start a new activity log: \(String(describing: error), privacy: .public)")
            return InMemoryActivityLog()
        }
    }

    @MainActor
    static func makeContainer(_ configuration: ModelConfiguration) throws -> ModelContainer {
        try ModelContainer(for: ActivityRecord.self, configurations: configuration)
    }

    /// Whether SQLite can read the file and finds it broken. SwiftData's own error doesn't say. A file iOS keeps locked,
    /// because the phone hasn't been unlocked since it restarted, can't be read at all, so it never counts as damaged.
    /// (`isProtectedDataAvailable` can't answer that here: the app has no `UIApplication` yet when it opens the log.)
    static func isDamaged(_ file: URL) -> Bool {
        var database: OpaquePointer?
        defer { sqlite3_close(database) }
        guard sqlite3_open_v2(file.path(percentEncoded: false), &database, SQLITE_OPEN_READONLY, nil) == SQLITE_OK else { return false }
        var check: OpaquePointer?
        defer { sqlite3_finalize(check) }
        var result = sqlite3_prepare_v2(database, "PRAGMA quick_check(1)", -1, &check, nil)
        if result == SQLITE_OK { result = sqlite3_step(check) }
        switch result {
        case SQLITE_NOTADB, SQLITE_CORRUPT: return true
        case SQLITE_ROW: return sqlite3_column_text(check, 0).map { String(cString: $0) } != "ok"
        default: return false
        }
    }

    /// Moves the database and SQLite's two side files into a folder beside it. The database goes last: SQLite deletes side
    /// files it finds without one, and if a move fails, the next launch still finds the damaged file and tries again.
    private static func moveAside(_ file: URL) throws {
        let directory = file.deletingLastPathComponent()
        let folder = directory.appending(path: "damaged-log-\(Int(Date.now.timeIntervalSince1970))")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        for suffix in ["-shm", "-wal", ""] {
            let name = file.lastPathComponent + suffix
            let source = directory.appending(path: name)
            guard FileManager.default.fileExists(atPath: source.path(percentEncoded: false)) else { continue }
            try FileManager.default.moveItem(at: source, to: folder.appending(path: name))
        }
        log.error("The activity log was damaged. It was moved to \(folder.lastPathComponent, privacy: .public)")
    }
}

/// SwiftData backed activity log. Keeps the newest 500 entries.
@MainActor
public final class SwiftDataActivityLog: ActivityLogging {
    /// Kept here because nothing else holds on to the container.
    private let container: ModelContainer
    private let limit: Int
    private var context: ModelContext { container.mainContext }

    public init(container: ModelContainer, limit: Int = 500) {
        self.container = container
        self.limit = limit
    }

    public func entries() -> [ActivityEntry] {
        var descriptor = FetchDescriptor<ActivityRecord>(sortBy: [SortDescriptor(\.date, order: .reverse)])
        descriptor.fetchLimit = limit
        return ((try? context.fetch(descriptor)) ?? []).map(\.entry)
    }

    public func append(_ entry: ActivityEntry) {
        context.insert(ActivityRecord(entry: entry))
        save()
        trim()
        save()
    }

    public func removeAll() {
        try? context.delete(model: ActivityRecord.self)
        save()
    }

    private func save() {
        do {
            try context.save()
        } catch {
            RemoteStarterPersistence.log.error("Could not save the activity log: \(String(describing: error), privacy: .public)")
        }
    }

    private func trim() {
        var descriptor = FetchDescriptor<ActivityRecord>(sortBy: [SortDescriptor(\.date, order: .reverse)])
        descriptor.fetchOffset = limit
        guard let old = try? context.fetch(descriptor) else { return }
        for record in old { context.delete(record) }
    }
}

/// Keeps the log in memory. Used by fixtures, by tests, and by the app when it can't open the one on disk.
@MainActor
public final class InMemoryActivityLog: ActivityLogging {
    private var storage: [ActivityEntry]

    public init(_ entries: [ActivityEntry] = []) {
        storage = entries.sorted { $0.date > $1.date }
    }

    public func entries() -> [ActivityEntry] { storage }

    public func append(_ entry: ActivityEntry) {
        storage.append(entry)
        storage.sort { $0.date > $1.date }
    }

    public func removeAll() { storage.removeAll() }
}
