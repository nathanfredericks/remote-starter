import Foundation
import Testing
@testable import RemoteStarterKit

struct CopyTests {
    /// Values must be separated by structure, never by punctuation inside one string.
    /// Text separators, and the straight apostrophe, which is ’ in the app's text.
    static let banned = ["•", "·", " / ", " | ", " – ", " — ", "–", "—", "'"]

    /// The wire names of the codes added with the new hardware (`CarAwake` 16, `FaultLatched` 17, `Busy` 19, `FuelUnknown` 18),
    /// then the app's own `Unknown` fallback for names it doesn't know. The reserved faults are gone.
    @Test func newFirmwareCodesAreMirrored() {
        #expect(RefusalReason.allCases.suffix(5).map(\.rawValue) == ["CarAwake", "FaultLatched", "Busy", "FuelUnknown", "Unknown"])
        #expect(FaultCode.allCases.suffix(7).map(\.rawValue) == [
            "StartStuck", "StartSenseFault", "FailSafeSelfTestFailed",
            "EngineStillRunning", "BrakeSenseFault", "StartAbandonedCarAwake", "Unknown",
        ])
        #expect(RefusalReason.allCases.count == 20 && FaultCode.allCases.count == 15)
    }

    @Test func unknownCodesHaveCopyAndDontLatch() {
        #expect(RefusalReason.unknown.message.title == "The car refused this. Update the app to see why.")
        #expect(FaultCode.unknown.headline == "Car fault")
        #expect(FaultCode.unknown.message.title == "Update the app to see what it was.")
        #expect(!FaultCode.unknown.isLatching)
        #expect(CopyCatalog.allStrings.contains(RefusalReason.unknown.message.title))
    }

    @Test func newRelayErrorsHaveCopy() {
        #expect(RelayError.rejected.message.title == "Your relay refused this request.")
        #expect(RelayError.invalidResponse.message.title == "Your relay sent a reply this app can’t read.")
        for error in [RelayError.rejected, .invalidResponse] {
            #expect(CopyCatalog.allStrings.contains(error.message.title))
            #expect(CommandFeedback.relay(error).message == error.message)
        }
    }

    @Test func downloadWithoutAPercentHasItsOwnLine() {
        #expect(FirmwareCopy.message(for: .carDownloading(percent: nil)) == "Car downloading")
        #expect(FirmwareCopy.message(for: .carDownloading(percent: 40)).contains("40"))
    }

    @Test func everyRefusalHasCopy() {
        for reason in RefusalReason.allCases {
            #expect(!reason.message.title.isEmpty, "\(reason)")
            #expect(CopyCatalog.allStrings.contains(reason.message.title), "\(reason)")
        }
    }

    @Test func noSeparatorsInAnyCatalogString() {
        let strings = CopyCatalog.allStrings
        #expect(strings.count > 100)
        for string in strings {
            for token in Self.banned {
                #expect(!string.contains(token), "\"\(string)\" contains \"\(token)\"")
            }
        }
    }

    @Test func noSeparatorsInTheStringCatalogFile() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appending(path: "Sources/RemoteStarterKit/Resources/Localizable.xcstrings")
        let data = try Data(contentsOf: url)
        let root = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        #expect(strings.count > 100)
        for (key, entry) in strings {
            for token in Self.banned { #expect(!key.contains(token), "\"\(key)\" contains \"\(token)\"") }
            let localizations = (entry as? [String: Any])?["localizations"] as? [String: Any]
            let value = ((localizations?["en"] as? [String: Any])?["stringUnit"] as? [String: Any])?["value"] as? String
            #expect(value != nil, "\"\(key)\" has no English value")
            for token in Self.banned { #expect(!(value ?? "").contains(token)) }
        }
    }

    /// The catalog is kept by hand, so this compares it with every `tr("...")` in the sources, both ways.
    @Test func theCatalogHoldsTheStringsInTheSources() throws {
        let sources = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appending(path: "Sources/RemoteStarterKit")
        let catalog = try Data(contentsOf: sources.appending(path: "Resources/Localizable.xcstrings"))
        let root = try #require(JSONSerialization.jsonObject(with: catalog) as? [String: Any])
        // The sources don't say whether a value is a number, so every value counts as `%@`.
        let keys = Set(try #require(root["strings"] as? [String: Any]).keys.map { $0.replacingOccurrences(of: "%lld", with: "%@") })
        var used: Set<String> = []
        let files = try #require(FileManager.default.enumerator(at: sources, includingPropertiesForKeys: nil))
        for case let file as URL in files where file.pathExtension == "swift" {
            used.formUnion(Self.translatedStrings(in: try String(contentsOf: file, encoding: .utf8)))
        }
        #expect(used.count > 100)
        #expect(used.subtracting(keys).sorted() == [], "missing from the catalog")
        #expect(keys.subtracting(used).sorted() == [], "in the catalog, but not in the sources")
    }

    /// The text of every `tr("...")`, with `%@` for each `\(...)`.
    private static func translatedStrings(in source: String) -> [String] {
        source.components(separatedBy: "tr(\"").dropFirst().map { rest in
            var text = ""
            var parentheses = 0
            var isEscaped = false
            for character in rest {
                if parentheses > 0 {
                    if character == "(" { parentheses += 1 }
                    if character == ")" { parentheses -= 1 }
                } else if isEscaped {
                    isEscaped = false
                    if character == "(" {
                        parentheses = 1
                        text += "%@"
                    } else {
                        text.append(character)
                    }
                } else if character == "\\" {
                    isEscaped = true
                } else if character == "\"" {
                    break
                } else {
                    text.append(character)
                }
            }
            return text
        }
    }

    /// Setup can end before the car's firmware has the new key, so its last page can't promise that the app works.
    @Test func setupEndsWithWhatIsLeftToDo() {
        #expect(OnboardingCopy.doneTitle == "This iPhone is set up")
        #expect(OnboardingCopy.doneSubtitle == "Your car will accept commands once its firmware has your key. You can show the key again in Settings.")
    }

    @Test func planCopyIsExact() {
        #expect(RefusalReason.alreadyDriving.message.title == "The car is being driven.")
        #expect(RefusalReason.alreadyDriving.message(for: .enableBleOta).title == "The car is moving.")
        // The fob presses never return AlreadyDriving, so they carry no wording of their own.
        #expect(RefusalReason.alreadyDriving.message(for: .panicPress).title == "The car is being driven.")
        #expect(RefusalReason.otaUnsafeState.message(for: .otaBegin).title == "Park the car with a healthy battery first.")
        #expect(RefusalReason.runLimitReached.message.title == "The run is already at its 30 minute limit.")
        #expect(RefusalReason.notParked.message.title == "The car has to be parked first.")
        #expect(RefusalReason.invalidArgument.message.title == "The car didn’t understand that request.")
        #expect(RefusalReason.notRunning.message.title == "The car isn’t running a remote start.")
        #expect(FaultCode.lowFuelCutoff.message.title == "Engine stopped: fuel too low.")
        #expect(AlertEvent.warmupReady(coolantC: 55).message.title == "Ready to go")
        #expect(RefusalReason.cooldownActive.message.title == "Wait a minute before trying again.")
        #expect(RefusalReason.carAwake.message.title == "The car isn’t ready. Try again in a minute.")
        #expect(RefusalReason.faultLatched.message.title == "The car found a fault. Start stays off until it is repaired.")
        #expect(RefusalReason.fuelUnknown.message.title == "The car hasn’t reported its fuel level yet. Drive it once, then try again.")
        #expect(RefusalReason.notParked.message(for: .trunkRelease).title == "The trunk opens only when the car is parked with the engine off.")
        #expect(VehicleCommand.Kind.panicPress.title == "Panic")
        #expect(HomeText.completedTitle(.panicPress) == Message("Panic button pressed"))
        #expect(ActivityEntries.confirmed(.panicPress, at: .now)?.title == "Panic button pressed")
        #expect(RefusalReason.busy.message.title == "The car is busy. Try again in a moment.")
        #expect(FaultCode.canBusFault.headline == "Engine computer silent")
        #expect(FaultCode.engineStillRunning.isLatching == false)
        #expect(FaultCode.allCases.filter(\.isLatching) == [.startStuck, .startSenseFault, .failSafeSelfTestFailed, .brakeSenseFault])
        #expect(FaultCode.engineStillRunning.message.title == "The engine is still running. Unplug the OBD connector, then pull F1.")
        #expect(FaultCode.startAbandonedCarAwake.headline == "Start cancelled")
        #expect(RefusalReason.replayOrStaleCounter.message == RefusalReason.invalidSignature.message)
        #expect(FaultCode.crankFailedNoRpm.message.title == "The car tried to start, but the engine didn’t run.")
        #expect(FaultCode.canBusFault.message.title == "The engine computer didn’t respond.")
        #expect(LocationCopy.unavailable.title == "Location not available yet")
        #expect(FirmwareCopy.rolledBack(to: FirmwareVersion(1, 2, 0)) == "Update failed. The car rolled back to 1.2.0.")
        #expect(FirmwareCopy.rolledBack(to: nil) == "Update failed. The car rolled back to its old firmware.")
        #expect(RunEndReason.drivingWithKey.title == "Now driving with the key")
    }

    @Test func connectionCopy() {
        let now = Date(timeIntervalSinceReferenceDate: 1_000_000)
        #expect(ConnectionState.connected.presentation(now: now).label.title == "Connected")
        let offline = ConnectionState.offline(lastSeen: now.addingTimeInterval(-12 * 60)).presentation(now: now)
        #expect(offline.label.title == "Last heard 12 min ago")
        #expect(offline.action == nil)
        #expect(ConnectionState.unreachable.presentation(now: now).action?.title == "Retry")
    }

    /// Trying again doesn't help while the setup is wrong.
    @Test func aFailedLoadSaysWhatHelps() {
        #expect(ConnectionState.unreachable.loadFailureAdvice == "Check your connection and try again.")
        for state in [ConnectionState.unauthorized, .deviceNotFound, .invalidConfiguration] {
            #expect(state.loadFailureAdvice.hasSuffix("in Settings."), "\(state)")
        }
    }

    @Test func batteryStatuses() {
        #expect(Snapshot(batteryVolts: 12.6).batteryStatus == .good)
        #expect(Snapshot(batteryVolts: 12.2).batteryStatus == .good)
        #expect(Snapshot(batteryVolts: 12.19).batteryStatus == .low)
        #expect(Snapshot(batteryVolts: 11.5).batteryStatus == .critical)
        #expect(BatteryStatus.critical.label.symbolName == "exclamationmark.octagon")
    }

    @Test func doorSet() {
        let set: DoorSet = [.driverFront, .trunk]
        #expect(set.openDoors == [.driverFront, .trunk])
        #expect(VitalsCopy.openMessage(for: .driverFront) == "Driver’s door open")
        #expect(DoorSet(rawValue: 0xFF).rawValue == 0b0001_1111)
    }

    @Test func runActivityStateRoundTripsThroughDefaultCodable() throws {
        let state = RunActivityState(phase: .ended(.expired), endsAt: nil)
        let data = try JSONEncoder().encode(state)
        #expect(try JSONDecoder().decode(RunActivityState.self, from: data) == state)
        #expect(data.count < 4096)
    }

    @Test func firmwareVersionWire() {
        let version = FirmwareVersion(1, 3, 0)
        #expect(FirmwareVersion(wireValue: version.wireValue) == version)
        #expect(FirmwareVersion(string: "1.3.0") == version)
        #expect(FirmwareVersion(1, 2, 9) < version)
    }
}

struct HomeCopyTests {
    @Test func locationFacts() {
        let now = Date(timeIntervalSinceReferenceDate: 1_000_000)
        #expect(LocationCopy.parked(now.addingTimeInterval(-2 * 3600), now: now) == "Parked 2 hours ago")
    }

    /// Home's `now` moves once a second, so something that just happened can be a little later than it.
    @Test(arguments: [-0.4, 0, 0.6]) func whatJustHappenedIsNeverInTheFuture(offset: TimeInterval) {
        let now = Date(timeIntervalSinceReferenceDate: 1_000_000)
        #expect(Formatting.relative(now.addingTimeInterval(offset), to: now) == "1 second ago")
    }

    @Test func theFirstMinuteAfterParkingIsNotCounted() {
        let now = Date(timeIntervalSinceReferenceDate: 1_000_000)
        #expect(LocationCopy.parked(now.addingTimeInterval(-59), now: now) == "Parked just now")
        #expect(LocationCopy.parked(now.addingTimeInterval(-60), now: now) == "Parked 1 minute ago")
    }

    @Test func coordinatesAreSeparateParts() {
        let parts = Formatting.coordinateParts(Coordinate(latitude: 37.3318, longitude: -122.0312))
        #expect(parts.latitude == "37.3318° N")
        #expect(parts.longitude == "122.0312° W")
    }

    @Test func fobSymbols() {
        #expect(VehicleCommand.Kind.lock.fobSymbolName(isCurrent: true) == "lock.fill")
        #expect(VehicleCommand.Kind.lock.fobSymbolName(isCurrent: false) == "lock")
        #expect(VehicleCommand.Kind.unlock.fobSymbolName(isCurrent: false) == "lock.open")
        #expect(VehicleCommand.Kind.trunkRelease.fobSymbolName(isCurrent: false) == "car.side.rear.open")
    }

    @Test func temperatureIsCelsius() {
        #expect(Formatting.temperature(Measurement(value: -18, unit: .celsius)).contains("18"))
    }

    @Test func aHalfRoundsUp() {
        #expect(Formatting.percent(62.5) == "63%")
        #expect(Formatting.percent(14.5) == "15%")
        #expect(Formatting.temperature(Measurement(value: 20.5, unit: .celsius)).hasPrefix("21"))
    }

    @Test func justUnderZeroHasNoMinus() {
        #expect(Formatting.temperature(Measurement(value: -0.4, unit: .celsius)).hasPrefix("0"))
        #expect(Formatting.temperature(Measurement(value: -0.5, unit: .celsius)).hasPrefix("-1"))
    }

    /// Seconds only under a minute, and never more than has passed.
    @Test(arguments: [
        (0, "0 s"), (45, "45 s"), (59.9, "59 s"), (60, "1 min"), (332, "5 min"),
        (3600, "1 h"), (4552, "1 h 15 min"), (7200, "2 h"),
    ] as [(TimeInterval, String)])
    func aDurationHasOneShortForm(seconds: TimeInterval, expected: String) {
        #expect(Formatting.duration(seconds) == expected)
    }

    @Test func aSpokenDurationHasItsUnitsAsWords() {
        #expect(Formatting.durationSpoken(45).contains("45 seconds"))
        #expect(Formatting.durationSpoken(332).contains("5 minutes"))
        let long = Formatting.durationSpoken(4552)
        #expect(long.contains("1 hour") && long.contains("15 minutes") && !long.contains("second"))
    }

    @Test func announcementsAndSpokenFormats() {
        #expect(HomeCopy.announcement(confirmed: .lock) == "Locked")
        #expect(HomeCopy.announcement(confirmed: .extendRun) == "Added more time.")
        #expect(HomeCopy.announcement(confirmed: .requestStatus) == nil)
        #expect(HomeCopy.inputLabels(for: .lock).contains("Lock Car"))
        #expect(Formatting.voltsSpoken(12.6).contains("volts"))
        #expect(Formatting.temperature(Measurement(value: -18, unit: .celsius)).hasPrefix("-"))
    }
}
