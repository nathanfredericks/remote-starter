#if DEBUG
import Foundation

/// The 14 firmware simulator scenarios (`crates/rstart-sim/src/scenarios.rs`) as app scripts, then the app's own.
public enum Scenarios {
    public static let all: [Scenario] = [
        coldStart, unlockAndLockWhileRunning, seamlessTakeover, unauthorizedBrake, botchedTakeover,
        coldRetriesAndSag, midRunStall, movingPrivacy, undergroundGarage, securityAttacks,
        lowBatteryGuardian, firmwareUpdate, panicHorn, trunkRelease,
        lowFuel, warmupAndExtraTime, commandFails, walkAwayUnlocked,
    ]

    public static func scenario(number: Int) -> Scenario? { all.first { $0.number == number } }

    // MARK: Conditions

    private static let parked = ScenarioCondition("the car is parked") { $0.vehicleState?.isParked == true }
    private static let running = ScenarioCondition("the engine is running") {
        if case .remoteRunning = $0.vehicleState { true } else { false }
    }
    private static let cooldown = ScenarioCondition("the car is in cooldown") {
        if case .faultCooldown = $0.vehicleState { true } else { false }
    }
    private static let driving = ScenarioCondition("the driver has the car") { $0.vehicleState?.isDriving == true }
    private static let idle = ScenarioCondition("no command is in flight") { $0.phase == .idle }

    private static func condition(_ description: String, _ test: @escaping @MainActor @Sendable (VehicleStore) -> Bool) -> ScenarioCondition {
        ScenarioCondition(description, test: test)
    }

    private static let homeFix = PreviewFixtures.parkedCoordinate
    /// About 2 km north of home.
    private static let farAway = Coordinate(latitude: PreviewFixtures.parkedCoordinate.latitude + 0.018, longitude: PreviewFixtures.parkedCoordinate.longitude)

    private static func manifest(_ version: FirmwareVersion) -> FirmwareManifest {
        FirmwareManifest(version: version, sizeBytes: 262_144, sha256: Data((0..<32).map { UInt8($0 &* 7 &+ 3) }), signature: Data(repeating: 0x5a, count: 64))
    }

    // MARK: 1

    static let coldStart = Scenario(
        number: 1, title: "Cold start", summary: "A remote start runs the full 30 minutes, then the car shuts itself off.",
        steps: [
            .annotate("The car is parked and locked on a cold morning."),
            .wait(2),
            .userCommand(.start(runMinutes: 30)),
            .annotate("Face ID passed. The car runs its self-tests and listens, then cranks."),
            .waitUntil(running, timeout: 30),
            .expect(running),
            .annotate("The engine caught on the first try. The 30 minute run is counting down."),
            .wait(5),
            .annotate("No one stops it. The car shuts down at 30 minutes."),
            .waitUntil(parked, timeout: 2400),
            .expect(condition("a remote start expired entry is logged") { $0.activity.contains { $0.kind == .remoteStartExpired } }),
            .annotate("The run ended on its own. The car is parked again."),
        ])

    // MARK: 2

    static let unlockAndLockWhileRunning = Scenario(
        number: 2, title: "Unlock and lock while running", summary: "Doors lock and unlock without interrupting the engine.",
        steps: [
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .annotate("Engine running. Unlock needs Face ID."),
            .userCommand(.unlock),
            .expect(condition("unlocked and still running") { $0.snapshot?.lockState == .unlocked && $0.vehicleState?.isEngineActive == true }),
            .wait(3),
            .annotate("Locking again leaves the engine running."),
            .userCommand(.lock),
            .expect(condition("locked and still running") { $0.snapshot?.lockState == .locked && $0.vehicleState?.isEngineActive == true }),
            .wait(3),
            .annotate("Stop ends the run."),
            .userCommand(.stop),
            .waitUntil(parked, timeout: 30),
            .expect(parked),
        ])

    // MARK: 3

    static let seamlessTakeover = Scenario(
        number: 3, title: "Seamless key takeover", summary: "The driver gets in and takes over without the engine stopping.",
        steps: [
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .annotate("The car is warming up. The driver gets in, inserts the key and turns it to RUN."),
            .wait(3),
            .annotate("The driver presses the brake with the key in RUN."),
            .external(.keyTakeover),
            .waitUntil(driving, timeout: 5),
            .expect(driving),
            .annotate("Takeover. The engine never stopped and the remote start ends. A late Stop would be refused as already driving."),
            .wait(3),
        ])

    // MARK: 4

    static let unauthorizedBrake = Scenario(
        number: 4, title: "Unauthorized brake abort", summary: "Someone presses the brake with no key. The engine is killed at once and the car parks.",
        steps: [
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .annotate("Someone gets in and presses the brake without a key."),
            .wait(2),
            .external(.brake(withKey: false)),
            .waitUntil(parked, timeout: 5),
            .expect(parked),
            .expect(condition("the unauthorized brake fault is shown") { $0.lastFault == .unauthorizedBrakeAbort }),
            .annotate("The car killed the engine in under 5 ms and parked. Start is available again, with no cooldown."),
            .wait(3),
        ])

    // MARK: 5

    static let botchedTakeover = Scenario(
        number: 5, title: "Botched takeover", summary: "A key in OFF and the brake stall the engine. The car parks safely.",
        steps: [
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .annotate("The driver inserts the key but leaves it in OFF, then presses the brake."),
            .wait(2),
            .external(.botchedTakeover),
            .waitUntil(parked, timeout: 5),
            .expect(parked),
            .expect(condition("no fault is raised") { $0.lastFault == nil }),
            .annotate("The outputs dropped, the engine stalled and the car is parked. No fault, no cooldown."),
            .wait(3),
        ])

    // MARK: 6

    static let coldRetriesAndSag = Scenario(
        number: 6, title: "Failed crank", summary: "A crank that doesn’t catch. The car never tries a second time.",
        steps: [
            .annotate("Minus 30 degrees. The engine will not catch."),
            .external(.crank(.alwaysFails)),
            .userCommand(.start()),
            .annotate("One attempt: self-tests, then one crank. There is no second try."),
            .waitUntil(cooldown, timeout: 60),
            .expect(condition("no RPM fault is shown") { $0.lastFault == .crankFailedNoRpm }),
            .annotate("It failed. Start is paused for 60 seconds."),
            .waitUntil(parked, timeout: 90),
            .expect(parked),
        ])

    // MARK: 7

    static let midRunStall = Scenario(
        number: 7, title: "Mid-run stall", summary: "The engine stalls while running. The car does not try again.",
        steps: [
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .wait(3),
            .annotate("The engine stalls. RPM drops to zero."),
            .external(.stall),
            .waitUntil(parked, timeout: 5),
            .expect(parked),
            .expect(condition("the stall fault is shown") { $0.lastFault == .midRunStall }),
            .annotate("The relays dropped in under a second. The car is parked and does not crank again."),
            .wait(3),
            .expect(parked),
        ])

    // MARK: 8

    static let movingPrivacy = Scenario(
        number: 8, title: "Moving privacy and parked GPS", summary: "The location is hidden while moving. One fix is taken after parking.",
        steps: [
            .annotate("Parked at home with a known fix."),
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .wait(2),
            .userCommand(.stop),
            .waitUntil(parked, timeout: 30),
            .expect(condition("the fix has not moved") { $0.snapshot?.location.fix?.coordinate == homeFix }),
            .annotate("A remote start and stop while stationary take no new GPS fix."),
            .wait(2),
            .annotate("The driver drives 2 km away. The location is hidden while moving."),
            .external(.driveAway),
            .expect(condition("the location is hidden") { $0.snapshot?.location == .movingHidden }),
            .wait(4),
            .external(.park(at: farAway)),
            .waitUntil(parked, timeout: 5),
            .expect(condition("one new fix at the new spot") { $0.snapshot?.location.fix?.coordinate == farAway }),
            .annotate("Parked. After a 15 second settle the car took one fix. Wandering under 50 m is ignored."),
            .wait(2),
        ])

    // MARK: 9

    static let undergroundGarage = Scenario(
        number: 9, title: "Underground garage blackout", summary: "No signal: the command times out, the car backs off, then catches up.",
        steps: [
            .annotate("The car is in an underground garage with no signal."),
            .external(.timeoutUnknown(true)),
            .userCommand(.start()),
            .expect(condition("the command timed out with an unknown result") { $0.lastResult == .timeoutUnknown }),
            .annotate("The command expired after 15 seconds. It is never queued, and the result is unknown."),
            .wait(3),
            .external(.gpsLost),
            .external(.connectionLost),
            .annotate("The modem is off between attempts. Retries back off: 30 s."),
            .wait(3),
            .annotate("Then 120 s."),
            .wait(3),
            .annotate("Then 600 s."),
            .wait(3),
            .annotate("Then 1800 s."),
            .wait(3),
            .annotate("The car leaves the garage and the signal returns."),
            .external(.connectionRestored),
            .external(.timeoutUnknown(false)),
            .external(.historyGap(true)),
            .waitUntil(condition("the history gap is shown") { $0.snapshot?.historyGap == true }, timeout: 5),
            .expect(condition("connected again") { $0.connection == .connected }),
            .annotate("The queued telemetry drained. The offline queue wrapped, so history has a gap."),
            .wait(3),
        ])

    // MARK: 10

    static let securityAttacks = Scenario(
        number: 10, title: "Security attacks", summary: "Forged, expired and replayed commands are all refused.",
        steps: [
            .annotate("A compromised relay forges a command signed with the wrong key."),
            .external(.refusal(.invalidSignature)),
            .userCommand(.start()),
            .expect(condition("refused: invalid signature") { $0.lastResult == .refused(.invalidSignature, .start) }),
            .wait(4),
            .annotate("A signed command arrives after its 10 second nonce expired."),
            .external(.refusal(.expiredOrUnknownNonce)),
            .userCommand(.start()),
            .expect(condition("refused: expired nonce") { $0.lastResult == .refused(.expiredOrUnknownNonce, .start) }),
            .wait(4),
            .annotate("An old command is replayed with a stale counter."),
            .external(.refusal(.replayOrStaleCounter)),
            .userCommand(.start()),
            .expect(condition("refused: replay") { $0.lastResult == .refused(.replayOrStaleCounter, .start) }),
            .wait(4),
            .external(.refusal(nil)),
            .expect(parked),
            .annotate("The relays never moved. The car stayed parked through every attack."),
            .wait(2),
        ])

    // MARK: 11

    static let lowBatteryGuardian = Scenario(
        number: 11, title: "Low battery guardian", summary: "A weak battery blocks starts. A low one brings a last notice, then the module sleeps.",
        steps: [
            .annotate("The settled battery voltage falls to 12.1 V."),
            .external(.battery(volts: 12.1)),
            .waitUntil(condition("the low battery warning is shown") { $0.snapshot?.lowBatteryWarning == true }, timeout: 5),
            .annotate("The last notice. Start still works and would charge the battery."),
            .wait(4),
            .annotate("It falls to 11.8 V."),
            .external(.battery(volts: 11.8)),
            .waitUntil(condition("start is locked out") { $0.vehicleState == .lowBatteryLockout }, timeout: 5),
            .expect(condition("Start is disabled") { $0.availability(for: .start).disabledReason != nil }),
            .annotate("Lockout. Start is refused. Lock, unlock and Panic still work."),
            .userCommand(.unlock),
            .expect(condition("unlocked") { $0.snapshot?.lockState == .unlocked }),
            .wait(3),
            .annotate("A key start charges the battery and ends the lockout."),
            .external(.keyStartRecovery),
            .waitUntil(parked, timeout: 5),
            .expect(condition("start is available again") { $0.availability(for: .start).isAvailable }),
            .wait(3),
            .annotate("Weeks later the battery falls to 12.1 V, and nobody starts the car for an hour."),
            .external(.battery(volts: 12.1)),
            .wait(2),
            .external(.hibernation),
            .waitUntil(condition("the car is hibernating") { $0.vehicleState?.isHibernating == true }, timeout: 5),
            .annotate("The module sleeps so the car can still start. It looks at the battery every 15 minutes."),
            .wait(3),
        ])

    // MARK: 12

    static let firmwareUpdate = Scenario(
        number: 12, title: "Firmware update and data budget", summary: "Bad updates are rejected, a good one installs, a bad boot rolls back.",
        steps: [
            .annotate("Installing version 1.2.0 over version 1.2.0. A downgrade or repeat is rejected."),
            .installFirmware(manifest(FirmwareVersion(1, 2, 0))),
            .expect(condition("downgrade rejected") { $0.firmwareOutcome == .refused(.otaDowngradeRejected) }),
            .wait(4),
            .annotate("A manifest with a tampered signature."),
            .external(.refusal(.invalidSignature)),
            .installFirmware(manifest(FirmwareVersion(1, 3, 0))),
            .expect(condition("signature rejected") { $0.firmwareOutcome == .refused(.invalidSignature) }),
            .external(.refusal(nil)),
            .wait(4),
            .annotate("A valid image streams to the spare slot, verifies and restarts."),
            .installFirmware(manifest(FirmwareVersion(1, 3, 0))),
            .waitUntil(condition("version 1.3.0 installed") { $0.firmwareVersion == FirmwareVersion(1, 3, 0) }, timeout: 60),
            .annotate("Installed. Next, an image that hangs after boot."),
            .wait(3),
            .external(.ota(.rollsBack)),
            .installFirmware(manifest(FirmwareVersion(1, 4, 0))),
            .waitUntil(condition("rolled back") { $0.firmwareProgress == .rolledBack(to: FirmwareVersion(1, 3, 0)) }, timeout: 60),
            .annotate("It never confirmed within 120 seconds, so the car rolled back to 1.3.0."),
            .wait(3),
            .annotate("Data budget: keepalives every 3 minutes use about 1 MB a month. Well under 50 MB."),
            .wait(4),
        ])

    // MARK: 13

    static let panicHorn = Scenario(
        number: 13, title: "Panic", summary: "One press of the fob’s panic button, in every state the car can be reached in.",
        steps: [
            .userCommand(.panicPress),
            .expect(condition("panic press confirmed") { $0.feedback?.kind == .confirmed(.panicPress) }),
            .expect(condition("the row says the button was pressed") { $0.home.rows.first?.title.title == "Panic button pressed" }),
            .annotate("The car presses the fob’s panic button once. The app only says it was pressed."),
            .wait(3),
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .userCommand(.panicPress),
            .expect(condition("panic press confirmed while the engine runs") { $0.feedback?.kind == .confirmed(.panicPress) }),
            .annotate("Panic works while the engine runs. A second press is a new press, so it is the user’s to make."),
            .wait(3),
            .external(.driveAway),
            .waitUntil(driving, timeout: 5),
            .expect(condition("panic is available while driving") { $0.availability(for: .panicPress).isAvailable }),
            .userCommand(.panicPress),
            .expect(condition("panic press confirmed while driving") { $0.feedback?.kind == .confirmed(.panicPress) }),
            .wait(3),
        ])

    // MARK: 14

    static let trunkRelease = Scenario(
        number: 14, title: "Trunk release", summary: "The trunk opens only when the car is parked with the engine off.",
        steps: [
            .annotate("Parked: Face ID, then the fob’s trunk button is pressed."),
            .userCommand(.trunkRelease),
            .expect(condition("trunk release confirmed") { $0.feedback?.kind == .confirmed(.trunkRelease) }),
            .external(.doors([.trunk])),
            .wait(3),
            .external(.doors([])),
            .annotate("Trunk released."),
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .expect(condition("trunk is disabled while the engine runs") {
                $0.availability(for: .trunkRelease).disabledReason == RefusalReason.notParked.message(for: .trunkRelease)
            }),
            .expect(condition("lock stays available") { $0.availability(for: .lock).isAvailable }),
            .expect(condition("unlock stays available") { $0.availability(for: .unlock).isAvailable }),
            .annotate("While the engine runs the trunk is off. Lock, unlock and Panic still work."),
            .wait(3),
            .userCommand(.stop),
            .waitUntil(parked, timeout: 30),
            .external(.battery(volts: 11.7)),
            .waitUntil(condition("start is locked out") { $0.vehicleState == .lowBatteryLockout }, timeout: 5),
            .userCommand(.trunkRelease),
            .expect(condition("trunk release confirmed during lockout") { $0.feedback?.kind == .confirmed(.trunkRelease) }),
            .annotate("It also works during a low battery lockout, because the engine is off."),
            .wait(3),
            .external(.keyStartRecovery),
            .external(.driveAway),
            .waitUntil(driving, timeout: 5),
            .expect(condition("trunk release disabled while driving") { !$0.availability(for: .trunkRelease).isAvailable }),
            .annotate("While driving the control is off. The car would refuse it as not parked."),
            .wait(3),
        ])

    // MARK: 15

    static let lowFuel = Scenario(
        number: 15, title: "Low fuel", summary: "Below 10 % fuel the car refuses to start, and cuts off a run that falls below it.",
        steps: [
            .annotate("The tank runs down to 8 %."),
            .external(.fuel(percent: 8)),
            .waitUntil(condition("the fuel is low") { ($0.snapshot?.fuel?.percent ?? 100) < 10 }, timeout: 5),
            .expect(condition("the fuel is flagged") { $0.home.card.facts.first == .fuel(percent: 8, flagged: true) }),
            .expect(condition("the track says the fuel is too low") {
                $0.home.track.state == .unavailable(Message("Fuel too low to start"), endsAt: nil)
            }),
            .annotate("Start is unavailable. Lock, unlock and Panic still work."),
            .userCommand(.unlock),
            .expect(condition("unlocked") { $0.snapshot?.lockState == .unlocked }),
            .wait(3),
            .annotate("A fill up brings the fuel to 55 %."),
            .external(.fuel(percent: 55)),
            .waitUntil(condition("start is available") { $0.availability(for: .start).isAvailable }, timeout: 5),
            .userCommand(.start()),
            .waitUntil(running, timeout: 30),
            .wait(3),
            .annotate("The fuel sensor drops to 9 % while the engine runs. The car stops the engine."),
            .external(.fuel(percent: 9)),
            .waitUntil(parked, timeout: 5),
            .expect(condition("the low fuel cutoff fault is shown") { $0.lastFault == .lowFuelCutoff }),
            .wait(3),
        ])

    // MARK: 16

    static let warmupAndExtraTime = Scenario(
        number: 16, title: "Warm-up and extra time", summary: "The engine warms up and the car says so once. The run is set to 20 minutes and can be extended up to 30 in all.",
        steps: [
            .annotate("Parked. There is no run row yet."),
            .expect(condition("no extend control") { $0.availability(for: .extendRun).isHidden }),
            .userCommand(.start(runMinutes: 20)),
            .waitUntil(running, timeout: 30),
            .expect(condition("the card shows the cold engine") { $0.home.card.facts.last == .temperature(.engine(celsius: 8, warm: false)) }),
            .expect(condition("the run is 20 minutes") { $0.runTotalMinutes == 20 }),
            .annotate("Running for 20 minutes. The row offers 5 more."),
            .wait(2),
            .userAction(.extendRun(minutes: 5)),
            .expect(condition("the run is 25 minutes") { $0.runTotalMinutes == 25 }),
            .userAction(.extendRun(minutes: 5)),
            .expect(condition("the run is at the 30 minute limit") { $0.runTotalMinutes == 30 }),
            .expect(condition("the button is disabled with its reason") {
                $0.home.rows.first?.isEnabled == false && $0.home.rows.first?.subtitle == .text(Message("At the 30 minute limit"))
            }),
            .annotate("30 minutes in all. The button is disabled."),
            .waitUntil(condition("the engine is warm") { $0.cabinWarm }, timeout: 600),
            .expect(condition("the card shows the engine with the warm symbol") {
                if case .temperature(.engine(_, let warm)) = $0.home.card.facts.last { warm } else { false }
            }),
            .expect(condition("a warm-up notification was sent") { $0.activity.contains { $0.kind == .warmupReady } }),
            .annotate("55 degrees. The car reports it once."),
            .wait(3),
            .userCommand(.stop),
            .waitUntil(parked, timeout: 30),
            .expect(condition("the coolant reading went with the engine") { $0.snapshot?.coolantC == nil }),
            .wait(2),
        ])

    // MARK: 17

    static let commandFails = Scenario(
        number: 17, title: "Command fails (couldn’t reach the car)", summary: "The car doesn’t answer. Home offers Try Again, and it works once the car is back.",
        steps: [
            .annotate("The car is out of signal, so a command goes unanswered."),
            .external(.timeoutUnknown(true)),
            .userCommand(.lock),
            .expect(condition("the command didn’t work") { $0.lastResult == .timeoutUnknown }),
            .expect(condition("Try Again is offered") {
                $0.home.rows.first?.accessory == .button(Message("Try Again"), action: .retry)
            }),
            .annotate("The row says Couldn’t reach the car, with Try Again."),
            .wait(3),
            .external(.timeoutUnknown(false)),
            .userAction(.retry),
            .expect(condition("the retry locked the car") { $0.snapshot?.lockState == .locked && $0.lastResult == nil }),
            .expect(condition("the row confirms it") { $0.home.rows.first?.title.title == "Locked" }),
            .annotate("The retry went through. The row shows a check mark and leaves after 2 seconds."),
            .wait(4),
        ])

    // MARK: 18

    static let walkAwayUnlocked = Scenario(
        number: 18, title: "Walk away unlocked", summary: "The car is parked unlocked. When you leave the circle around it, the app reminds you to lock it.",
        steps: [
            .annotate("The car is parked and locked."),
            .userCommand(.unlock),
            .expect(condition("unlocked") { $0.snapshot?.lockState == .unlocked }),
            .annotate("Unlocked, with the doors closed. You walk away."),
            .wait(2),
            .external(.walkAway),
            .expect(condition("the reminder is sent") { $0.activity.contains { $0.kind == .walkAwayReminder } }),
            .annotate("Your car is unlocked. The notification has a Lock button."),
            .wait(3),
            .userCommand(.lock),
            .expect(condition("locked") { $0.snapshot?.lockState == .locked }),
            .annotate("Locked from the notification."),
        ])
}
#endif
