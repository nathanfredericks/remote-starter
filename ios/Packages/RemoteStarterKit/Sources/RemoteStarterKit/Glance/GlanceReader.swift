import Foundation

/// Where the widgets get the car's state: what the app last saved, or the relay when that is old.
public struct GlanceReader: Sendable {
    /// The app saves and then asks for a redraw, so something this new needs no second request. It has to be short: a
    /// later redraw is the relay saying the car changed again.
    static let recentWindow: TimeInterval = 5

    private let storage: GlanceStorage
    private let access: SharedRelayAccess
    private let fetch: @Sendable (RelayConfiguration) async throws -> DeviceStatus

    public init() {
        self.init(storage: GlanceStorage(), access: SharedRelayAccess()) { try await RelayGlanceClient(configuration: $0).status() }
    }

    init(storage: GlanceStorage, access: SharedRelayAccess, fetch: @escaping @Sendable (RelayConfiguration) async throws -> DeviceStatus) {
        self.storage = storage
        self.access = access
        self.fetch = fetch
    }

    /// Without an answer the last known state stays, and says itself how old it is.
    public func current(now: Date = .now) async -> GlanceState {
        let saved = storage.load()
        if let saved, now.timeIntervalSince(saved.savedAt) < Self.recentWindow { return saved.state }
        let status = await ask()
        // Read again: the app may have saved something while the relay was answering.
        let latest = storage.load()
        guard let status else { return latest?.state ?? .unknown }
        // News from the car saved since then is newer than the answer. A button press alone is not news.
        if let latest, latest.savedAt > now, let heard = latest.state.seenAt, heard > saved?.state.seenAt ?? .distantPast {
            return latest.state
        }
        let state = GlanceState(status: status, over: latest?.state)
        storage.save(state, at: now)
        return state
    }

    /// nil without an answer. An answer that comes after the app was reset or set up again is about the old car, so it
    /// is dropped.
    private func ask() async -> DeviceStatus? {
        guard let setup = access.load(), let status = try? await fetch(setup), access.load() == setup else { return nil }
        return status
    }
}
