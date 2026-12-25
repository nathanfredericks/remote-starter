import Foundation

/// A command that just succeeded. Home shows it as a check mark row until `expiresAt`.
public struct CompletedCommand: Sendable, Hashable, Identifiable {
    public var id: UUID
    public var kind: VehicleCommand.Kind
    public var expiresAt: Date

    public init(id: UUID = UUID(), kind: VehicleCommand.Kind, expiresAt: Date) {
        self.id = id
        self.kind = kind
        self.expiresAt = expiresAt
    }

    /// The commands whose success is worth a moment on screen. The others change the card or the track instead.
    public static func isShown(_ kind: VehicleCommand.Kind) -> Bool {
        switch kind {
        case .lock, .unlock, .trunkRelease, .panicPress: true
        default: false
        }
    }
}

/// Where the car was parked before it started to move. Home reads "Left 128 Maple Avenue".
public struct Departure: Sendable, Hashable {
    public var address: String?
    public var coordinate: Coordinate
    public var at: Date

    public init(address: String?, coordinate: Coordinate, at: Date) {
        self.address = address
        self.coordinate = coordinate
        self.at = at
    }
}

/// Why a dimmed control can't be used, shown in the status card's detail line for a moment after a tap.
/// `HomePresentation` swaps it in until `expiresAt`, so the card returns to its usual detail by itself.
public struct DisabledHint: Sendable, Hashable, Identifiable {
    public var id: UUID
    public var message: Message
    public var expiresAt: Date

    /// How long the reason stays on the card.
    public static let duration: TimeInterval = 3

    public init(id: UUID = UUID(), message: Message, expiresAt: Date) {
        self.id = id
        self.message = message
        self.expiresAt = expiresAt
    }
}
