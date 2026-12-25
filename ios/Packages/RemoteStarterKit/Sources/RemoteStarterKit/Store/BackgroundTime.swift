/// Asks iOS for time to finish after the app leaves the screen. Call what it returns when the work is done.
public typealias HoldBackgroundTime = @MainActor (_ reason: String) -> @MainActor () -> Void

/// Runs `work` and cancels it after `limit`, so there is still time to say what happened before iOS stops the app.
@MainActor
func withTimeLimit<T: Sendable>(_ limit: Duration, clock: any Clock<Duration>, _ work: @escaping @MainActor () async -> T) async -> T {
    let task = Task { await work() }
    let timer = Task {
        try await clock.sleep(for: limit)
        task.cancel()
    }
    defer { timer.cancel() }
    return await task.value
}
