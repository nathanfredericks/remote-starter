import Foundation
import Synchronization

/// Fan-out for `AsyncStream<VehicleEvent>`, usable from nonisolated protocol requirements.
public final class EventHub: Sendable {
    private let continuations = Mutex<[UUID: AsyncStream<VehicleEvent>.Continuation]>([:])

    public init() {}

    public func stream() -> AsyncStream<VehicleEvent> {
        let id = UUID()
        return AsyncStream(bufferingPolicy: .unbounded) { continuation in
            continuations.withLock { $0[id] = continuation }
            continuation.onTermination = { [weak self] _ in
                self?.continuations.withLock { $0[id] = nil }
            }
        }
    }

    public func yield(_ event: VehicleEvent) {
        let all = continuations.withLock { Array($0.values) }
        for continuation in all { continuation.yield(event) }
    }

    public func finish() {
        let all = continuations.withLock { dict -> [AsyncStream<VehicleEvent>.Continuation] in
            defer { dict.removeAll() }
            return Array(dict.values)
        }
        for continuation in all { continuation.finish() }
    }
}
