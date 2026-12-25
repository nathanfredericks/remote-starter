import Foundation
import Observation

/// Loads the distance history, and keeps it for the next launch.
@Observable
@MainActor
public final class DistanceStore {
    public private(set) var history: [DistanceSample]?
    public private(set) var updatedAt: Date?
    public private(set) var loadFailed = false
    public private(set) var unsupported = false

    @ObservationIgnored private let service: any VehicleService
    @ObservationIgnored private let caches: URL
    @ObservationIgnored private let now: @Sendable () -> Date
    @ObservationIgnored private var revision = 0
    /// Trips has asked for the history, so news from the relay loads it again.
    @ObservationIgnored private var isFollowed = false
    @ObservationIgnored private(set) var reloadTask: Task<Void, Never>?
    @ObservationIgnored private var loadedURL: URL?
    /// Different for each relay setup, so it also tells a reply about the car the app had before, which is dropped.
    var url: URL? { service.cacheScope.map { CacheFile.url(DistanceCache.name, scope: $0, in: caches) } }

    init(service: any VehicleService, caches: URL, now: @escaping @Sendable () -> Date) {
        self.service = service
        self.caches = caches
        self.now = now
    }

    func stop() {
        revision += 1
        reloadTask?.cancel()
    }

    /// The relay setup changed, or the app was reset. `stop()` comes first, so what was still loading is dropped.
    func forgetCar() {
        restore(from: url)
    }

    func reloadIfNeeded() {
        guard isFollowed else { return }
        reloadTask?.cancel()
        reloadTask = Task { [weak self] in
            guard !Task.isCancelled else { return }
            await self?.load()
        }
    }

    public func load() async {
        guard !Task.isCancelled else { return }
        isFollowed = true
        self.revision += 1
        let revision = self.revision
        let url = url
        if loadedURL != url { restore(from: url) }
        do {
            let samples = try await service.distanceHistory()
            guard !Task.isCancelled, revision == self.revision, url == self.url else { return }
            let updated = now()
            history = samples
            updatedAt = updated
            loadFailed = false
            unsupported = false
            if let url { CacheFile.save(DistanceCache(samples: samples, updatedAt: updated), to: url) }
        } catch is CancellationError {
            return
        } catch {
            guard !Task.isCancelled, revision == self.revision, url == self.url else { return }
            unsupported = error is DistanceHistoryUnavailable
            loadFailed = !unsupported
        }
    }

    /// Shows what the relay sent for this car last time, or nothing.
    private func restore(from url: URL?) {
        loadedURL = url
        let cache: DistanceCache? = url.flatMap(CacheFile.read)
        history = cache?.samples
        updatedAt = cache?.updatedAt
        loadFailed = false
        unsupported = false
    }

    public func trips(in interval: DateInterval) async throws -> [Trip] {
        let url = url
        let rows = try await service.trips(in: interval)
        try Task.checkCancellation()
        guard url == self.url else { throw CancellationError() }
        return rows.filter { $0.start >= interval.start && $0.start < interval.end }
    }
}
