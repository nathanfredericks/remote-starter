#if canImport(ActivityKit) && os(iOS)
import ActivityKit
import Foundation

/// The remote run Live Activity. The widget extension and the app both use this. Everything it shows can change during a
/// run, so it is all in the state and there are no fixed attributes.
public struct RunActivityAttributes: ActivityAttributes, Sendable {
    public typealias ContentState = RunActivityState

    public init() {}
}
#endif
