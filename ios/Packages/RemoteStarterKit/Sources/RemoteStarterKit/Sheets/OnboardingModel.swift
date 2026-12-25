import Foundation
import Observation

public enum OnboardingStep: Int, Sendable, Hashable, CaseIterable {
    case welcome = 1, relay, device, signingKey, notifications, done
}

@Observable
@MainActor
public final class OnboardingModel {
    public var relayURL = "" { didSet { if relayURL != oldValue { relayCheck = .idle; deviceCheck = .idle } } }
    public var token = "" { didSet { if token != oldValue { relayCheck = .idle; deviceCheck = .idle } } }
    public var deviceID = "" { didSet { if deviceID != oldValue { deviceCheck = .idle } } }
    public private(set) var relayCheck: ConnectionTestState = .idle
    public private(set) var deviceCheck: ConnectionTestState = .idle
    public private(set) var publicKeyHex: String?
    /// Keys in a row that could not be saved. Above 0, there is still none.
    /// A count, so a second failure is announced too.
    public private(set) var failedKeySaves = 0
    public private(set) var notifications: NotificationAuthorization = .notDetermined

    @ObservationIgnored private let settings: any SettingsPersistence
    @ObservationIgnored private let tester: any ConnectionTester
    @ObservationIgnored private let keyGenerator: any SigningKeyGenerating
    @ObservationIgnored private let permission: any NotificationPermission

    public init(
        settings: any SettingsPersistence,
        tester: any ConnectionTester,
        keyGenerator: any SigningKeyGenerating,
        permission: any NotificationPermission
    ) {
        self.settings = settings
        self.tester = tester
        self.keyGenerator = keyGenerator
        self.permission = permission
        // A key kept from before Reset app shows straight away, so the key step offers Continue, not Create.
        publicKeyHex = keyGenerator.publicKey().map(SigningKeyFormat.hex)
    }

    /// What the live check depends on. The view reruns the check when it changes.
    public var relayInput: Int { var hasher = Hasher(); hasher.combine(relayURL); hasher.combine(token); return hasher.finalize() }
    public var deviceInput: Int { var hasher = Hasher(); hasher.combine(relayInput); hasher.combine(deviceID); return hasher.finalize() }

    // MARK: Device ID

    public var normalisedDeviceID: String { DeviceID.normalise(deviceID) }
    public var deviceDigitCount: Int { normalisedDeviceID.count }
    public var deviceIDHasInvalidDigits: Bool { !DeviceID.isHex(normalisedDeviceID) }
    public var deviceIDIsValid: Bool { DeviceID.isValid(deviceID) }

    // MARK: Checks

    /// Checks the address and token after the user stops typing. Cancelling the task (the next keystroke) abandons the check.
    /// An edit clears a failure, so one that is still there means Try Again, which has no typing to wait for.
    public func checkRelay(debounce: Duration = .milliseconds(600)) async {
        guard !relayURL.isEmpty, !RelayToken.trimmed(token).isEmpty else {
            relayCheck = .idle
            return
        }
        if debounce > .zero, !relayCheck.isFailure {
            do { try await Task.sleep(for: debounce) } catch { return }
        }
        guard let url = RelayURL.parse(relayURL) else {
            relayCheck = .invalidURL
            return
        }
        relayCheck = .testing
        let result = await tester.check(ConnectionCheck(relayURL: url, token: RelayToken.trimmed(token)))
        guard !Task.isCancelled else { return }
        relayCheck = ConnectionTestState(result)
    }

    /// Looks for the device once the ID is 16 hex digits. The address and token must already be good.
    /// Try Again doesn't wait here either.
    public func checkDevice(debounce: Duration = .milliseconds(300)) async {
        guard deviceIDIsValid, relayCheck == .ok, let url = RelayURL.parse(relayURL) else {
            deviceCheck = .idle
            return
        }
        if debounce > .zero, !deviceCheck.isFailure {
            do { try await Task.sleep(for: debounce) } catch { return }
        }
        deviceCheck = .testing
        let result = await tester.check(ConnectionCheck(relayURL: url, token: RelayToken.trimmed(token), deviceIDHex: normalisedDeviceID))
        guard !Task.isCancelled else { return }
        deviceCheck = ConnectionTestState(result)
    }

    // MARK: Steps

    public func canContinue(from step: OnboardingStep) -> Bool {
        switch step {
        case .welcome, .done: true
        case .relay: relayCheck == .ok
        case .device: deviceCheck == .ok
        case .signingKey: publicKeyHex != nil
        case .notifications: true
        }
    }


    /// Uses the key already kept (after Reset app the Keychain still holds the key the car trusts) and only makes
    /// a new one when there is none. Replacing a key is left to Settings' Regenerate key, which warns first.
    public func createKey() {
        guard publicKeyHex == nil else { return }
        publicKeyHex = keyGenerator.existingOrNewPublicKey().map(SigningKeyFormat.hex)
        failedKeySaves = publicKeyHex == nil ? failedKeySaves + 1 : 0
    }

    public func requestNotifications() async {
        notifications = await permission.request()
    }

    public func refreshNotifications() async {
        notifications = await permission.authorization()
    }

    /// Saves everything and moves on to Home.
    public func finish(appState: AppStateController) {
        settings.saveConfiguration(RelayConfiguration(
            relayURL: relayURL.trimmingCharacters(in: .whitespacesAndNewlines),
            token: RelayToken.trimmed(token),
            deviceIDHex: normalisedDeviceID
        ))
        appState.completeOnboarding()
    }

    #if DEBUG
    /// Fills in good sample answers for every step before `step`, for previews and screenshots.
    /// With `includingCurrent` the step's own fields are filled too and its live check runs.
    public func seedSampleAnswers(before step: OnboardingStep, includingCurrent: Bool = false) {
        if step.rawValue > OnboardingStep.relay.rawValue || includingCurrent && step.rawValue >= OnboardingStep.relay.rawValue {
            relayURL = "https://relay.example.com"
            token = "sample-token"
            relayCheck = step.rawValue > OnboardingStep.relay.rawValue ? .ok : .idle
        }
        if step.rawValue > OnboardingStep.device.rawValue || includingCurrent && step.rawValue >= OnboardingStep.device.rawValue {
            deviceID = "a1b2c3d4e5f60718"
            deviceCheck = step.rawValue > OnboardingStep.device.rawValue ? .ok : .idle
        }
        if step.rawValue > OnboardingStep.signingKey.rawValue { createKey() }
    }
    #endif
}
