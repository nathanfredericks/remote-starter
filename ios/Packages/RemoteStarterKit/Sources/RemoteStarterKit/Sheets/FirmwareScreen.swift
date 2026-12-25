import Foundation
import Observation

/// How the last install attempt ended, shown on the Firmware screen.
public enum FirmwareOutcome: Sendable, Hashable {
    case updated(FirmwareVersion)
    /// nil when the version the car went back to is unknown.
    case rolledBack(to: FirmwareVersion?)
    /// The download or its check failed, so the car never left its old firmware.
    case notInstalled
    /// The live connection was lost while the car downloaded, so the app may have missed how it ended.
    case unconfirmed
    case cancelled
    /// The car said no to `OtaBegin`.
    case refused(RefusalReason)
    /// Something ruled the install out before the car was asked.
    case notSent(Message)
    case relay(RelayError)

    public var isSuccess: Bool {
        if case .updated = self { true } else { false }
    }

    public var message: Message {
        switch self {
        case .updated(let version): Message(FirmwareCopy.updated(to: version))
        case .rolledBack(let version): Message(FirmwareCopy.rolledBack(to: version))
        case .notInstalled: Message(FirmwareCopy.notInstalled)
        case .unconfirmed: Message(FirmwareCopy.unconfirmed)
        case .cancelled: Message(FirmwareCopy.installCancelled)
        case .refused(let reason): reason.message(for: .otaBegin)
        case .notSent(let reason): reason
        case .relay(let error): CommandFeedback.relay(error).message
        }
    }

    public var symbolName: String {
        switch self {
        case .updated: "checkmark.circle.fill"
        case .cancelled: "xmark.circle"
        default: "exclamationmark.triangle.fill"
        }
    }
}

/// The 5 minute window the car keeps its Bluetooth update open for a Mac. The app keeps the clock itself.
public struct BleUpdateWindow: Sendable, Hashable {
    public static let duration: TimeInterval = 5 * 60

    public var endsAt: Date

    public init(endsAt: Date) {
        self.endsAt = endsAt
    }

    public static func opened(at date: Date) -> BleUpdateWindow {
        BleUpdateWindow(endsAt: date.addingTimeInterval(duration))
    }

    public func remaining(at now: Date) -> TimeInterval {
        min(Self.duration, max(0, endsAt.timeIntervalSince(now)))
    }

    public func isOpen(at now: Date) -> Bool { remaining(at: now) > 0 }

    /// For example "4:12".
    public func countdown(at now: Date) -> String {
        Duration.seconds(remaining(at: now).rounded(.up)).formatted(.time(pattern: .minuteSecond))
    }
}

/// What the install button and its footer say.
public struct FirmwareInstall: Sendable, Hashable {
    public enum Stage: Sendable, Hashable {
        case idle
        case uploading
        case waitingForCar
        /// nil when the percentage is unknown.
        case downloading(percent: Int?)
        case restarting
    }

    public var stage: Stage
    public var canInstall: Bool
    /// Why Install is unavailable, or what to do first. nil when it is ready. During an install, why the last cancel failed.
    public var footer: Message?
    /// True when the footer says what is wrong with the car or the connection, or why a cancel failed, shown as a warning.
    public var footerIsWarning = false

    public var isInstalling: Bool { stage != .idle }

    /// 0 to 1 while the car downloads. nil when the stage has no measurable progress, which shows a spinner.
    public var fraction: Double? {
        if case .downloading(let percent?) = stage { Double(min(100, max(0, percent))) / 100 } else { nil }
    }

    /// `chosen` is the version of the chosen file, nil without one. `installed` is nil while the app doesn't know what the car runs.
    /// `ownCommandRuns` is true while one of this screen's commands keeps the car busy. The screen shows that by itself, so
    /// Install is only dimmed.
    public static func make(
        availability: Availability, chosen: FirmwareVersion?, installed: FirmwareVersion? = nil, progress: FirmwareProgress?,
        cancelFailure: Message? = nil, ownCommandRuns: Bool = false
    ) -> FirmwareInstall {
        let stage: Stage
        switch progress {
        case .uploadingToRelay: stage = .uploading
        case .waitingForCar: stage = .waitingForCar
        case .carDownloading(let percent): stage = .downloading(percent: percent)
        case .restarting: stage = .restarting
        default: stage = .idle
        }
        if stage != .idle {
            return FirmwareInstall(stage: stage, canInstall: false, footer: cancelFailure, footerIsWarning: cancelFailure != nil)
        }
        if let reason = availability.disabledReason, !ownCommandRuns {
            return FirmwareInstall(stage: .idle, canInstall: false, footer: reason, footerIsWarning: true)
        }
        guard let chosen else { return FirmwareInstall(stage: .idle, canInstall: false, footer: Message(FirmwareCopy.chooseAFile)) }
        // The car refuses it, and that is all it would do.
        if let installed, chosen <= installed {
            return FirmwareInstall(stage: .idle, canInstall: false, footer: RefusalReason.otaDowngradeRejected.message)
        }
        return FirmwareInstall(stage: .idle, canInstall: availability.isAvailable, footer: nil)
    }
}

/// State local to the Firmware screen: the chosen file and the last file error.
@Observable
@MainActor
public final class FirmwareScreenModel {
    public private(set) var image: FirmwareImage?
    public private(set) var importError: Message?

    public init(image: FirmwareImage? = nil) {
        self.image = image
    }

    /// The files picked together: the image and its manifest, in any order.
    public func select(_ files: [FirmwareFile]) {
        do {
            image = try FirmwareImage.read(files)
            importError = nil
        } catch {
            image = nil
            importError = error.message
        }
    }

    public func importFailed() {
        image = nil
        importError = Message(FirmwareCopy.couldntReadFile)
    }

    public func use(_ image: FirmwareImage) {
        self.image = image
        importError = nil
    }

    public func clear() {
        image = nil
        importError = nil
    }

    public func install(using store: VehicleStore) async {
        guard let image else { return }
        await store.installFirmware(data: image.data, manifest: image.manifest)
    }

    #if DEBUG
    /// A sample image for previews and screenshots.
    public static var sampleImage: FirmwareImage {
        FirmwareImage(
            manifest: FirmwareManifest(
                version: FirmwareVersion(1, 3, 0), sizeBytes: 1_310_720,
                sha256: Data((0..<32).map { UInt8(truncatingIfNeeded: $0 &* 29 &+ 0x1b) }),
                signature: Data(repeating: 0x5a, count: 64)
            ),
            data: Data()
        )
    }
    #endif
}
