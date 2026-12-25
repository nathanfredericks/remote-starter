import Foundation

/// The app's bundle ID, the same in its widget extension. The loggers, the controls and the App Group are named after it.
public enum AppID {
    /// From the `AppBundleID` key of both Info.plists. A test run has none.
    public static let bundle =
        Bundle.main.object(forInfoDictionaryKey: "AppBundleID") as? String ?? "com.example.RemoteStarter"
}

/// What the app and its widget extension share: one App Group, which is also a Keychain group.
public enum AppGroup {
    public static let id = "group.\(AppID.bundle)"
}

/// The last known state of the car, kept where both the app and the widgets can read it.
public struct GlanceStorage: Sendable {
    public struct Saved: Codable, Sendable, Hashable {
        public var state: GlanceState
        public var savedAt: Date
    }

    private static let key = "glanceState"
    private let suiteName: String

    public init(suiteName: String = AppGroup.id) { self.suiteName = suiteName }

    private var defaults: UserDefaults? { UserDefaults(suiteName: suiteName) }

    public func load() -> Saved? {
        defaults?.data(forKey: Self.key).flatMap { try? JSONDecoder().decode(Saved.self, from: $0) }
    }

    public func save(_ state: GlanceState, at date: Date) {
        defaults?.set(try? JSONEncoder().encode(Saved(state: state, savedAt: date)), forKey: Self.key)
    }

    public func clear() { defaults?.removeObject(forKey: Self.key) }
}

/// Saves what the Lock Screen shows, and asks for a redraw only when it would look different: iOS limits how often
/// widgets reload, and the car reports far more often than its picture changes.
@MainActor
public final class GlancePublisher {
    private let storage: GlanceStorage
    private let now: @Sendable () -> Date
    private let reload: @MainActor () -> Void

    public init(storage: GlanceStorage = GlanceStorage(), now: @escaping @Sendable () -> Date = { Date() }, reload: @escaping @MainActor () -> Void) {
        self.storage = storage
        self.now = now
        self.reload = reload
    }

    /// What was last saved, also by the widgets or by an earlier launch.
    var saved: GlanceState? { storage.load()?.state }

    /// nil means nothing is loaded yet, and what an earlier launch saved stays.
    public func publish(_ status: DeviceStatus?) {
        guard let status else { return }
        save(GlanceState(status: status, over: saved))
    }

    public func show(_ press: GlancePress) {
        var state = storage.load()?.state ?? .unknown
        state.press = press
        save(state)
    }

    /// The app no longer has a car.
    public func clear() {
        storage.clear()
        reload()
    }

    private func save(_ state: GlanceState) {
        let date = now()
        let old = storage.load()?.state
        storage.save(state, at: date)
        if state.asDrawn(at: date) != old?.asDrawn(at: date) { reload() }
    }
}

extension GlanceState {
    /// The state with everything the Lock Screen can't show taken out, for telling whether a redraw is worth it.
    func asDrawn(at now: Date) -> GlanceState {
        var state = self
        state.isOnline = isFresh(at: now)
        state.seenAt = seenAt.map { _ in .distantPast }
        state.cabinC = cabinC?.rounded()
        state.batteryVolts = batteryVolts.map { ($0 * 10).rounded() / 10 }
        if let press, press.expiresAt <= now { state.press = nil }
        return state
    }
}
