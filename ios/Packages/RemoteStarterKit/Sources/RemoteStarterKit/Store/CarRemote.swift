import Synchronization

/// Where a command from outside the app's own screens came from. It decides who hears about a failure.
public enum CommandSource: Sendable, Hashable {
    /// A Lock Screen or Control Center button, or a button on a notification. The button shows how it went, and a
    /// failure leaves a notification, because nobody is looking at the app.
    case button
    /// The Live Activity's Stop and +5 min, which show their own result.
    case liveActivity
    /// Siri and Shortcuts say the result themselves.
    case siri
}

/// Why a command from outside the app didn't work.
public struct CommandFailure: Error, Sendable, Hashable {
    public var reason: Message
    /// The car never answered, so the command may have worked.
    public var mayHaveWorked: Bool
    /// Set for a second Stop or +5 min. The first one came from the same place, so that place already shows this.
    public var isShownByFirstPress = false

    public init(reason: Message, mayHaveWorked: Bool = false) {
        self.reason = reason
        self.mayHaveWorked = mayHaveWorked
    }
}

/// How an intent reaches the app. Intents are created by the system, so they can't be handed the app's objects.
/// They run in the app's process, which holds the signing key, and the app installs itself here when it launches.
public enum CarRemote {
    private static let installed = Mutex<OutsideCommands?>(nil)

    public static func install(_ car: OutsideCommands?) { installed.withLock { $0 = car } }

    public static var car: OutsideCommands? { installed.withLock { $0 } }

    @discardableResult
    public static func send(_ kind: VehicleCommand.Kind, minutes: Int? = nil, from source: CommandSource) async -> CommandFailure? {
        guard let car else { return CommandFailure(reason: DisabledReason.statusUnknown) }
        return await car.send(kind, minutes: minutes, from: source)
    }
}
