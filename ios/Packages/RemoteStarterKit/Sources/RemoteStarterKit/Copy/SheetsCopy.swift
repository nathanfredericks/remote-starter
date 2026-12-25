import Foundation

extension Formatting {
    /// For example "1.3 MB". Locale aware.
    public static func fileSize(bytes: Int) -> String {
        Int64(bytes).formatted(.byteCount(style: .file))
    }
}

extension ActivityCopy {
    public static var today: String { tr("Today") }
    public static var yesterday: String { tr("Yesterday") }
}

public enum ServiceCopy {
    public static var title: String { tr("Service") }
    public static var oilChange: String { tr("Oil change") }
    public static var odometer: String { tr("Odometer") }
    public static var lastOilChange: String { tr("Last oil change") }
    public static var interval: String { tr("Interval") }
    public static var untilNextChange: String { tr("Until next change") }
    public static var drivenSinceChange: String { tr("Driven since the last change") }
    public static var unknown: String { tr("Unknown") }
    public static var logOilChange: String { tr("Log oil change") }
    public static var neverLogged: Message { Message(tr("No oil change logged"), detail: tr("Log your next oil change and the app counts down to the one after it.")) }
    public static var odometerUnknownFootnote: String { tr("The car reports its odometer after its next drive.") }
    public static var loading: String { tr("Loading") }

    public static var onSchedule: SymbolLabel { SymbolLabel(tr("On schedule"), symbolName: "checkmark.circle") }
    public static var dueSoon: SymbolLabel { SymbolLabel(tr("Due soon"), symbolName: "exclamationmark.triangle") }
    public static var dueNow: SymbolLabel { SymbolLabel(tr("Due now"), symbolName: "exclamationmark.triangle.fill") }
    public static func overdue(by km: Int) -> SymbolLabel {
        SymbolLabel(tr("Overdue by \(Formatting.kilometres(km))"), symbolName: "exclamationmark.triangle.fill")
    }

    /// The status line under the gauge, or nil when there is nothing to say.
    public static func status(for presentation: MaintenancePresentation) -> SymbolLabel? {
        switch presentation.status {
        case .ok: onSchedule
        case .dueSoon: dueSoon
        case .overdue:
            if let until = presentation.kmUntilNext, until < 0 { overdue(by: -until) } else { dueNow }
        case .neverLogged, .odometerUnknown: nil
        }
    }

    // The form
    public static var formTitle: String { tr("Log oil change") }
    public static var cancel: String { tr("Cancel") }
    public static var newInterval: String { tr("New interval") }
    public static func intervalFootnote(current km: Int) -> String {
        tr("Leave the interval empty to keep it at \(Formatting.kilometres(km)).")
    }
}

public enum SettingsCopy {
    public static var cancel: String { tr("Cancel") }
    /// The unit shown beside the fuel price field.
    public static var fuelPriceUnit: String { tr("¢/L") }
    /// The field's spoken label with its unit, for example "Price outside Nova Scotia, in cents per litre".
    public static func fuelPriceFieldLabel(_ name: String) -> String { tr("\(name), in cents per litre") }
    /// The same without the name, for where the row says the name itself.
    public static var fuelPriceSpokenUnit: String { tr("in cents per litre") }

    public static var connection: String { tr("Connection") }
    public static var relayAddress: String { tr("Relay address") }
    public static var relayAddressPrompt: String { tr("https://relay.example.com") }
    public static var token: String { tr("Token") }
    public static var tokenPrompt: String { tr("Required") }
    public static var deviceID: String { tr("Device ID") }
    public static var deviceIDPrompt: String { tr("\(DeviceID.length) hex digits") }
    public static var testConnection: String { tr("Test connection") }
    public static var testing: String { tr("Testing") }
    public static var testNeedsFields: String { tr("Enter the relay address, the token and a full device ID first.") }

    public static var signingKey: String { tr("Signing key") }
    public static var publicKey: String { tr("Public key") }
    public static var noKeyYet: String { tr("No key yet") }
    public static var copy: String { tr("Copy") }
    public static var copied: String { tr("Copied") }
    public static var share: String { tr("Share") }
    public static var createKey: String { tr("Create signing key") }
    public static var keyNotSaved: String { tr("Couldn’t save. Try again.") }
    public static var regenerateKey: String { tr("Regenerate key") }
    public static var regenerateFootnote: String { tr("The car must be updated with the new key.") }
    public static var signingKeyFootnote: String { tr("The car only obeys commands signed with this key. Its public half is compiled into the firmware.") }
    public static var regenerateTitle: String { tr("Regenerate the signing key?") }
    public static var regenerateMessage: String {
        tr("The firmware has the old public key compiled in. Rebuild and install the firmware with the new key, or the car will refuse every command.")
    }

    public static var notifications: String { tr("Notifications") }
    public static var notificationsStatus: String { tr("Status") }
    public static func notificationStatus(_ status: NotificationAuthorization) -> String {
        switch status {
        case .authorized: tr("On")
        case .denied: tr("Off")
        case .notDetermined: tr("Not asked yet")
        }
    }
    public static var notificationsDeniedFootnote: String { tr("Turn notifications on in Settings to hear when the engine stops on its own or the battery runs low.") }
    public static var allowNotifications: String { tr("Allow notifications") }
    public static var openSettings: String { tr("Open Settings") }

    public static var firmware: String { tr("Firmware") }
    public static var about: String { tr("About") }
    public static var version: String { tr("Version") }
    public static var build: String { tr("Build") }
    public static var aboutFootnote: String { tr("Remote Starter talks to your own relay and your own car. Nothing goes through anyone else’s servers.") }

    public static var resetApp: String { tr("Reset app") }
    public static var resetTitle: String { tr("Reset the app?") }
    public static var resetMessage: String {
        tr("This removes the relay address, token, device ID, trips, fill-ups and activity log from this iPhone. The signing key stays, so your car still accepts this iPhone. Your car and your relay aren’t changed. You’ll go back to setup.")
    }
}

extension ConnectionTestState {
    /// nil while idle or testing.
    public var message: Message? {
        switch self {
        case .idle, .testing: nil
        case .ok: Message(tr("Connected"), detail: tr("Your relay answered and knows this car."))
        case .invalidURL: Message(tr("That isn’t a valid address."), detail: tr("Begin the address with https:// and the name of your relay."))
        case .unreachable: Message(tr("Your relay didn’t answer."), detail: tr("Check the address and your connection."))
        case .unauthorized: Message(tr("Your relay rejected this token."), detail: tr("Check the token and try again."))
        case .deviceNotFound: Message(tr("Your relay doesn’t know this device ID."), detail: tr("Check the ID printed by your firmware."))
        }
    }

    public var symbolName: String {
        switch self {
        case .idle: "network"
        case .testing: "network"
        case .ok: "checkmark.circle.fill"
        case .invalidURL, .unreachable, .unauthorized, .deviceNotFound: "exclamationmark.triangle.fill"
        }
    }
}

extension FirmwareCopy {
    public static var title: String { tr("Firmware") }
    public static var currentVersion: String { tr("Current version") }
    public static var installFromFile: String { tr("Install from file") }
    public static var chooseFile: String { tr("Choose firmware file") }
    public static var chooseAnotherFile: String { tr("Choose another file") }
    public static var chooseAFile: String { tr("Choose a signed firmware file to install.") }
    public static var fileFootnote: String { tr("Choose a signed .bin file and its manifest together.") }
    public static var version: String { tr("Version") }
    public static var size: String { tr("Size") }
    public static var sha256: String { tr("SHA-256") }
    public static var install: String { tr("Install") }
    public static var cancelUpdate: String { tr("Cancel update") }
    public static var installCancelled: String { tr("The update was cancelled.") }
    public static var fileTooLarge: String { tr("This file is too large to be a firmware image.") }
    public static var notAFirmwareFile: String { tr("This doesn’t look like a firmware file.") }
    public static var couldntReadFile: String { tr("Couldn’t read this file.") }
    public static var chooseImageAndManifest: String { tr("Choose the firmware file and its manifest together.") }
    public static var manifestUnreadable: String { tr("Couldn’t read the manifest.") }
    public static var manifestSizeMismatch: String { tr("The firmware file isn’t the size its manifest says.") }
    public static var manifestHashMismatch: String { tr("The firmware file doesn’t match its manifest.") }
    public static var dismiss: String { tr("Dismiss") }

    public static var bleTitle: String { tr("Update from a Mac over Bluetooth") }
    /// How long the car keeps the Bluetooth window open, for the footnote.
    private static var bleMinutes: Int { Int(BleUpdateWindow.duration / 60) }
    public static var bleFootnote: String {
        tr("The car listens for \(Formatting.minutes(bleMinutes)). Open the update on a Mac while it listens. This iPhone can’t install over Bluetooth.")
    }
    public static var bleWindowOpen: String { tr("Bluetooth window open") }
    /// For example "Bluetooth window open for 4 min 4 s". Spoken when the window opens.
    public static func bleOpen(remaining: TimeInterval) -> String {
        let spoken = Duration.seconds(remaining.rounded(.up)).formatted(.units(allowed: [.minutes, .seconds], width: .abbreviated))
        return tr("Bluetooth window open for \(spoken)")
    }
    public static func installTitle(_ version: FirmwareVersion) -> String { tr("Install \(version.description)?") }
    public static var installMessage: String { tr("The car restarts and can’t be used for a few minutes.") }

    static var sheetSamples: [String] {
        [title, currentVersion, installFromFile, chooseFile, chooseAnotherFile, chooseAFile, fileFootnote, version, size, sha256, install,
         cancelUpdate, installCancelled, fileTooLarge, notAFirmwareFile, couldntReadFile, chooseImageAndManifest,
         manifestUnreadable, manifestSizeMismatch, manifestHashMismatch, dismiss, bleTitle,
         bleFootnote, bleWindowOpen, bleOpen(remaining: 244), installTitle(FirmwareVersion(1, 3, 0)), installMessage]
    }
}

public enum OnboardingCopy {
    public static var appName: String { tr("Remote Starter") }
    public static var welcomeSubtitle: String { tr("Start, lock and find your car from your iPhone.") }
    public static var featureStart: SymbolLabel { SymbolLabel(tr("Start and stop the engine"), symbolName: "power") }
    public static var featureLock: SymbolLabel { SymbolLabel(tr("Lock, unlock and open the trunk"), symbolName: "lock") }
    public static var featureFind: SymbolLabel { SymbolLabel(tr("See where it’s parked and press Panic"), symbolName: "mappin.and.ellipse") }
    public static var welcomeFootnote: String { tr("You’ll need your relay address, its token and your car’s device ID.") }
    public static var getStarted: String { tr("Get started") }
    public static var `continue`: String { tr("Continue") }

    public static var relayIntro: String { tr("Enter the address and token of the relay you set up for your car.") }
    public static var checkingRelay: String { tr("Checking your relay") }
    public static var deviceIntro: String { tr("Enter the device ID your firmware prints when it boots.") }
    public static func digitsEntered(_ count: Int) -> String { tr("\(count) of \(DeviceID.length) digits") }
    public static var notHex: String { tr("Use only the digits 0 to 9 and the letters a to f.") }
    public static var lookingForCar: String { tr("Looking for your car") }
    public static var foundCar: String { tr("Found your car") }

    public static var keyIntro: String {
        tr("Commands are signed with a key made on this iPhone. The car only obeys the matching public key, so it has to be compiled into the firmware.")
    }
    public static var keyNextStep: String { tr("Add this key to your firmware build, then rebuild and install it. You can show it again in Settings.") }
    public static var qrLabel: String { tr("QR code of your public key") }

    public static var notificationsIntro: String {
        tr("Remote Starter can tell you when the engine stops on its own or the battery runs low.")
    }
    public static var notNow: String { tr("Not now") }
    public static var notificationsOn: Message { Message(tr("Notifications are on")) }
    public static var notificationsOff: Message { Message(tr("Notifications are off"), detail: tr("You can turn them on later in Settings.")) }

    // The car refuses commands until its firmware has this phone's key, so the last page never says the app is ready.
    public static var doneTitle: String { tr("This iPhone is set up") }
    public static var doneSubtitle: String { tr("Your car will accept commands once its firmware has your key. You can show the key again in Settings.") }
    public static var finishSetup: String { tr("Finish setup") }
    public static func stepPosition(_ title: String, step: OnboardingStep) -> String {
        tr("\(title), step \(step.rawValue) of \(OnboardingStep.allCases.count)")
    }

    public static func title(for step: OnboardingStep) -> String {
        switch step {
        case .welcome: tr("Welcome")
        case .relay: tr("Your relay")
        case .device: tr("Your car")
        case .signingKey: tr("Signing key")
        case .notifications: tr("Notifications")
        case .done: tr("Done")
        }
    }
}

#if DEBUG
public enum SheetsCopy {
    /// Every static string, with samples for the dynamic ones, for the catalog tests.
    static var sampleStrings: [String] {
        var out: [String] = [
            ActivityCopy.today, ActivityCopy.yesterday,
            ServiceCopy.title, ServiceCopy.oilChange, ServiceCopy.odometer, ServiceCopy.lastOilChange, ServiceCopy.interval,
            ServiceCopy.untilNextChange, ServiceCopy.drivenSinceChange, ServiceCopy.unknown, ServiceCopy.logOilChange,
            ServiceCopy.odometerUnknownFootnote, ServiceCopy.loading, ServiceCopy.formTitle, ServiceCopy.cancel,
            ServiceCopy.newInterval, ServiceCopy.intervalFootnote(current: 8_000),
            ServiceCopy.onSchedule.title, ServiceCopy.dueSoon.title, ServiceCopy.dueNow.title, ServiceCopy.overdue(by: 1_213).title,
            ServiceCopy.neverLogged.title, ServiceCopy.neverLogged.detail ?? "",
            SettingsCopy.connection, SettingsCopy.relayAddress, SettingsCopy.relayAddressPrompt, SettingsCopy.token, SettingsCopy.tokenPrompt,
            SettingsCopy.deviceID, SettingsCopy.deviceIDPrompt, SettingsCopy.testConnection, SettingsCopy.testing, SettingsCopy.signingKey,
            SettingsCopy.publicKey, SettingsCopy.noKeyYet, SettingsCopy.copy, SettingsCopy.copied, SettingsCopy.share, SettingsCopy.createKey, SettingsCopy.keyNotSaved,
            SettingsCopy.regenerateKey, SettingsCopy.regenerateFootnote, SettingsCopy.testNeedsFields, SettingsCopy.signingKeyFootnote, SettingsCopy.regenerateTitle, SettingsCopy.regenerateMessage,
            SettingsCopy.notifications, SettingsCopy.notificationsStatus, SettingsCopy.notificationsDeniedFootnote,
            SettingsCopy.allowNotifications, SettingsCopy.openSettings, SettingsCopy.firmware, SettingsCopy.about, SettingsCopy.version,
            SettingsCopy.fuelPriceUnit, SettingsCopy.fuelPriceFieldLabel("Price"), SettingsCopy.fuelPriceSpokenUnit, SettingsCopy.build, SettingsCopy.aboutFootnote, SettingsCopy.resetApp, SettingsCopy.resetTitle, SettingsCopy.resetMessage,
            OnboardingCopy.appName, OnboardingCopy.welcomeSubtitle, OnboardingCopy.featureStart.title, OnboardingCopy.featureLock.title,
            OnboardingCopy.featureFind.title, OnboardingCopy.welcomeFootnote, OnboardingCopy.getStarted, OnboardingCopy.continue,
            OnboardingCopy.relayIntro, OnboardingCopy.checkingRelay, OnboardingCopy.deviceIntro, OnboardingCopy.digitsEntered(7),
            OnboardingCopy.notHex, OnboardingCopy.lookingForCar, OnboardingCopy.foundCar, OnboardingCopy.keyIntro,
            OnboardingCopy.keyNextStep, OnboardingCopy.qrLabel, OnboardingCopy.notificationsIntro, OnboardingCopy.notNow,
            OnboardingCopy.notificationsOn.title, OnboardingCopy.notificationsOff.title, OnboardingCopy.notificationsOff.detail ?? "",
            OnboardingCopy.doneTitle, OnboardingCopy.doneSubtitle, OnboardingCopy.finishSetup, OnboardingCopy.stepPosition("Your relay", step: .relay),
        ]
        out += NotificationAuthorization.allCases.map(SettingsCopy.notificationStatus)
        out += OnboardingStep.allCases.map(OnboardingCopy.title(for:))
        for state in ConnectionTestState.allCases {
            if let message = state.message {
                out.append(message.title)
                if let detail = message.detail { out.append(detail) }
            }
        }
        out += FirmwareCopy.sheetSamples
        out.append(Formatting.fileSize(bytes: 1_310_720))
        return out.filter { !$0.isEmpty }
    }
}
#endif
