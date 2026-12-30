import Foundation
import Testing
@testable import RemoteStarterKit

@MainActor
struct HomePresentationTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)
    private let address = PreviewFixtures.address

    private func home(_ fixture: PreviewFixture) -> HomePresentation {
        PreviewStore.make(fixture, now: t0).home
    }

    private func button(_ home: HomePresentation, _ control: FobControl) -> HomePresentation.FobButton {
        home.fob.first { $0.control == control }!
    }

    // MARK: Shape, for every fixture

    @Test("Every fixture has three facts, four fob buttons in order and at most two rows", arguments: PreviewFixture.allCases)
    func shape(_ fixture: PreviewFixture) {
        let home = home(fixture)
        #expect(home.card.facts.count == 3, "\(fixture.name)")
        #expect(home.fob.map(\.control) == [.lock, .unlock, .horn, .trunk], "\(fixture.name)")
        #expect(home.rows.count <= 2, "\(fixture.name)")
        #expect(home.rows.map(\.id) == home.rows.map(\.id).sorted(), "state row comes first")
        #expect(Set(home.rows.map(\.id)).count == home.rows.count)
    }

    @Test func noStatusYetKeepsTheFobWaiting() {
        let input = HomePresentation.Input(status: nil, connection: .connected, now: t0)
        let home = HomePresentation.make(input)
        #expect(home.card.title == Message("Checking the car"))
        #expect(home.fob.count == 4)
        for fob in home.fob {
            #expect(fob.availability == .unavailable(DisabledReason.statusUnknown), "\(fob.control)")
        }
        #expect(home.track.state == .unavailable(HomeText.waitingForTheCarsStatus, endsAt: nil))
    }

    @Test(arguments: [ConnectionState.unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration])
    func nothingIsCheckedWhileTheRelayCannotBeAsked(connection: ConnectionState) {
        let home = HomePresentation.make(HomePresentation.Input(status: nil, connection: connection, now: t0))
        #expect(home.card.title == Message("Status unknown"))
    }

    // MARK: The state table

    @Test func parked() {
        let home = home(.parkedLocked)
        #expect(home.card.title == Message("Off"))
        #expect(home.card.detail == .lock(.locked))
        #expect(home.card.facts == [
            .fuel(percent: 62, flagged: false), .range(km: 410, estimated: false), .battery(volts: 12.6, status: .good),
        ])
        #expect(home.fob.allSatisfy { $0.availability == .available && !$0.isInFlight })
        #expect(home.rows.count == 1)
        let place = home.rows[0]
        #expect(place.id == .place && place.kind == .place)
        #expect(place.title == Message(address))
        #expect(place.subtitle?.text(now: t0) == "Parked 2 hours ago")
        #expect(place.accessory == .directions(walkingMinutes: 6))
        #expect(place.tint == .neutral)
        #expect(home.track == .init(mode: .start, state: .ready))
        #expect(home.track.label == Message("slide to start"))
    }

    @Test func locking() {
        let home = home(.locking)
        #expect(home.card.title == Message("Off"))
        #expect(home.card.detail == .lock(.unlocked))
        #expect(home.rows.map(\.kind) == [.command, .place])
        let row = home.rows[0]
        #expect(row.id == .state)
        #expect(row.title == Message("Locking"))
        #expect(row.subtitle?.text(now: t0) == "Waiting for the car")
        #expect(row.accessory == .progress)
        let lock = button(home, .lock)
        #expect(lock.isInFlight && lock.availability == .busy)
        #expect(home.fob.filter { $0.control != .lock }.allSatisfy { $0.availability == .busy && !$0.isInFlight })
        #expect(home.track.state == .busy)
    }

    @Test("In flight subtitles follow the phase", arguments: [
        (CommandPhase.authenticating(.unlock), "Confirming it’s you"),
        (.sending(.unlock), "Sending to the car"),
        (.waitingForCar(.unlock), "Waiting for the car"),
    ])
    func inFlightPhases(_ phase: CommandPhase, _ subtitle: String) {
        let store = PreviewStore.make(.parkedLocked, now: t0)
        store.applyPreview(status: store.status, connection: .connected, phase: phase, address: address)
        let row = store.home.rows[0]
        #expect(row.title == Message("Unlocking"))
        #expect(row.subtitle?.text(now: t0) == subtitle)
        #expect(button(store.home, .unlock).isInFlight)
    }

    @Test func starting() {
        let home = home(.starting)
        #expect(home.card.title == Message("Starting"))
        #expect(home.card.detail == nil)
        #expect(home.rows.map(\.kind) == [.place])
        #expect(home.track == .init(mode: .start, state: .inProgress))
    }

    @Test func startingWhileTheCommandIsInFlight() {
        let store = PreviewStore.make(.parkedLocked, now: t0)
        store.applyPreview(status: store.status, connection: .connected, phase: .waitingForCar(.start), address: address)
        #expect(store.home.track.state == .inProgress)
        #expect(store.home.rows.map(\.kind) == [.place], "no row for start, the card and the track say it")
        store.applyPreview(status: store.status, connection: .connected, phase: .sending(.stop), address: address)
        #expect(store.home.track.state == .inProgress)
    }

    @Test func theCardSaysThatAStartWaitsForTheCar() {
        let store = PreviewStore.make(.parkedLocked, now: t0)
        func card(_ phase: CommandPhase) -> HomePresentation.Card {
            store.applyPreview(status: store.status, connection: .connected, phase: phase, address: address)
            return store.home.card
        }
        #expect(card(.waitingForCar(.start)).title == Message("Starting"))
        #expect(card(.waitingForCar(.start)).detail == .text(Message("Waiting for the car")))
        for phase in [CommandPhase.idle, .authenticating(.start), .sending(.start), .waitingForCar(.lock)] {
            #expect(card(phase).title == Message("Off"), "\(phase)")
        }
    }

    /// The car's own news comes before its answer.
    @Test func theCardStopsWaitingOnceTheCarStarts() {
        let store = PreviewStore.make(.starting, now: t0)
        store.applyPreview(status: store.status, connection: .connected, phase: .waitingForCar(.start), address: address)
        #expect(store.home.card.title == Message("Starting"))
        #expect(store.home.card.detail == nil)
    }

    @Test func runningWithTheEngineWarm() {
        let home = home(.runningWarm)
        #expect(home.card.title == Message("Running"))
        guard case .countdown(let endsAt) = home.card.detail else { Issue.record("expected a countdown"); return }
        #expect(endsAt == t0.addingTimeInterval(24 * 60 + 12))
        #expect(home.card.detail?.text(now: t0) == "24:12 left")
        #expect(home.card.facts == [
            .fuel(percent: 62, flagged: false), .range(km: 410, estimated: false), .temperature(.engine(celsius: 62, warm: true)),
        ])
        #expect(home.card.facts[2].message == Message("Engine \(Formatting.temperature(Measurement(value: 62, unit: .celsius)))"))
        #expect(home.card.facts[2].symbolName == "thermometer.sun")
        let row = home.rows[0]
        #expect(row.kind == .extendRun && row.tint == .neutral)
        #expect(row.title == Message("Run time"))
        #expect(row.subtitle?.text(now: t0) == "Run set for 25 minutes")
        #expect(row.accessory == .button(Message("+5 min"), action: .extendRun(minutes: 5)))
        #expect(row.isEnabled)
        #expect(home.track == .init(mode: .stop, state: .ready))
        #expect(home.track.label == Message("slide to stop"))
    }

    @Test func runningBeforeTheEngineIsWarm() {
        let home = home(.running)
        #expect(home.card.facts[2] == .temperature(.engine(celsius: 31, warm: false)))
        #expect(home.card.facts[2].symbolName == "thermometer.medium")
        #expect(home.rows[0].accessory == .button(Message("+5 min"), action: .extendRun(minutes: 5)))
    }

    @Test("Near the limit the button offers what is left", arguments: [
        (nil, 5, true), (25, 5, true), (28, 2, true), (30, 5, false),
    ] as [(Double?, Int, Bool)])
    func extendButton(_ total: Double?, _ minutes: Int, _ isEnabled: Bool) {
        let snapshot = PreviewFixtures.snapshot(for: .running, now: t0)
        let made = HomePresentation.make(.init(
            status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, runTotalMinutes: total, now: t0
        ))
        #expect(made.rows[0].accessory == .button(Message(LiveActivityCopy.addTime(minutes)), action: .extendRun(minutes: minutes)))
        #expect(made.rows[0].isEnabled == isEnabled)
    }

    @Test func theExtendButtonDimsWhileTheRunStops() {
        func extend(_ phase: CommandPhase, total: Double) -> HomeRow {
            let status = PreviewFixtures.deviceStatus(for: .running, now: t0)
            return HomePresentation.make(.init(status: status, connection: .connected, phase: phase, runTotalMinutes: total, now: t0)).rows[0]
        }
        let stopping = extend(.waitingForCar(.stop), total: 25)
        #expect(stopping.kind == .extendRun && !stopping.isEnabled)
        #expect(stopping.disabledReason == DisabledReason.busy)
        #expect(stopping.subtitle?.text(now: t0) == "Run set for 25 minutes")
        #expect(extend(.idle, total: 30).disabledReason == Message("At the 30 minute limit"))
        #expect(extend(.idle, total: 25).isEnabled)
    }

    @Test func runningShowsTheEngineTemperatureOrWarmingUp() {
        var snapshot = Snapshot(vehicleState: .remoteRunning(endsAt: t0.addingTimeInterval(600)), coolantC: 48)
        var made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.card.facts[2] == .temperature(.engine(celsius: 48, warm: false)))
        #expect(made.card.facts[2].message.title.hasPrefix("Engine 48"))
        #expect(made.card.facts[2].symbolName == "thermometer.medium")
        snapshot.coolantC = nil
        made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.card.facts[2] == .temperature(.warmingUp))
        #expect(made.card.facts[2].message == Message("Engine warming up"))
    }

    @Test func aWarmCoolantReadingPicksTheSunSymbol() {
        let snapshot = Snapshot(vehicleState: .remoteRunning(endsAt: t0.addingTimeInterval(600)), coolantC: 55)
        let made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.card.facts[2] == .temperature(.engine(celsius: 55, warm: true)))
    }

    @Test func panicIsOneButtonWithItsOwnLabel() {
        let home = home(.parkedLocked)
        let panic = button(home, .horn)
        #expect(panic.title == "Panic" && panic.command == .panicPress)
        #expect(panic.symbolName == "speaker.wave.3.fill")
        #expect(panic.availability == .available)
        #expect(home.rows.map(\.kind) == [.place])
    }

    @Test func movingWithoutTheKeyHidesThePlace() {
        let home = home(.towed)
        #expect(home.card.title == Message("Moving"))
        #expect(home.card.detail == HomePresentation.Detail.text(Message("Without the key")))
        #expect(home.rows.map(\.kind) == [.departure])
        let place = home.rows[0]
        #expect(place.title == Message("Left \(address)"))
        #expect(place.subtitle?.text(now: t0) == "3 minutes ago")
        #expect(place.accessory == .none)
        #expect(home.track.state == .unavailable(Message("Unavailable while moving"), endsAt: nil))
        #expect(button(home, .horn).availability == .available)
        #expect(button(home, .trunk).availability == .unavailable(Message("The trunk opens only when the car is parked with the engine off.")))
        #expect(button(home, .lock).availability == .available)
    }

    @Test func driving() {
        let home = home(.drivingHidden)
        #expect(home.card.title == Message("Driving"))
        #expect(home.card.detail == HomePresentation.Detail.text(Message("With the key")))
        #expect(home.rows.map(\.kind) == [.locationHidden])
        #expect(home.rows[0].id == .place)
        #expect(home.rows[0].title == Message("Location hidden"))
        #expect(home.rows[0].subtitle == nil)
        #expect(home.track.state == .unavailable(Message("Unavailable while driving"), endsAt: nil))
        #expect(button(home, .horn).availability == .available)
        #expect(button(home, .lock).availability == .available)
        #expect(button(home, .unlock).availability == .available)
        #expect(button(home, .trunk).availability == .unavailable(Message("The trunk opens only when the car is parked with the engine off.")))
    }

    @Test func fuelTooLow() {
        let home = home(.fuelTooLow)
        #expect(home.card.title == Message("Off"))
        #expect(home.card.facts[0] == .fuel(percent: 8, flagged: true))
        #expect(home.card.facts[0].isFlagged)
        #expect(home.card.facts[0].message == Message("8% fuel"))
        #expect(home.card.facts[1].message == Message("53\u{A0}km remaining"))
        #expect(home.rows.map(\.kind) == [.fuelLow, .place])
        let row = home.rows[0]
        #expect(row.id == .state && row.icon == "fuelpump" && row.tint == .warning)
        #expect(row.title == Message("Fuel too low to start"))
        #expect(row.subtitle == nil)
        #expect(row.spokenText(now: t0) == "Fuel too low to start")
        #expect(home.track.state == .unavailable(Message("Fuel too low to start"), endsAt: nil))
        #expect(home.track.label == Message("slide to start"), "the track keeps its normal label")
        #expect(button(home, .lock).availability == .available)
    }

    @Test func fuelIsFlaggedBelowFifteenPercent() {
        func facts(_ percent: Double) -> HomePresentation.Fact {
            var snapshot = PreviewFixtures.baseSnapshot(now: t0)
            snapshot.fuel = FuelReading(percent: percent, observedAt: t0)
            return HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0)).card.facts[0]
        }
        #expect(facts(14) == .fuel(percent: 14, flagged: true))
        #expect(facts(15) == .fuel(percent: 15, flagged: false))
        // Between 10 and 15 % the card warns but starting still works.
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.fuel = FuelReading(percent: 12, observedAt: t0)
        let made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.track.state == .ready)
    }

    @Test func unknownFuelAndRange() {
        var snapshot = PreviewFixtures.baseSnapshot(now: t0)
        snapshot.fuel = nil
        snapshot.rangeKm = nil
        let made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.card.facts[0] == .fuel(percent: nil, flagged: false))
        #expect(made.card.facts[0].message == Message("Fuel unknown"))
        #expect(made.card.facts[1] == .range(km: nil, estimated: false))
        #expect(made.card.facts[1].message == Message("Range unknown"))
        snapshot.rangeKm = 410
        snapshot.rangeEstimated = true
        let estimated = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(estimated.card.facts[1].message == Message("About 410\u{A0}km remaining"))
    }

    @Test func batteryLow() {
        let home = home(.lowBatteryLockout)
        #expect(home.card.title == Message("Off"))
        #expect(home.card.facts[2] == .battery(volts: 11.6, status: .critical))
        #expect(home.card.facts[2].isFlagged)
        #expect(home.card.facts[2].message == Message("11.6 V battery"))
        #expect(home.rows.map(\.kind) == [.batteryLow, .place])
        #expect(home.rows[0].icon == "battery.25percent" && home.rows[0].tint == .warning)
        #expect(home.rows[0].title == Message("Battery too low to start"))
        #expect(home.rows[0].subtitle?.text(now: t0) == "12.4 V needed")
        #expect(home.rows[0].spokenText(now: t0) == "Battery too low to start. 12.4 V needed")
        #expect(home.track.state == .unavailable(Message("Battery too low to start"), endsAt: nil))
        #expect(button(home, .lock).availability == .available)
    }

    @Test func needsRepair() {
        let home = home(.needsRepair)
        #expect(home.rows.map(\.kind) == [.needsRepair, .place])
        #expect(home.rows[0].icon == "wrench.and.screwdriver" && home.rows[0].tint == .warning)
        #expect(home.rows[0].title == Message("Needs repair"))
        #expect(home.rows[0].subtitle?.text(now: t0) == "The car found a hardware fault. Start stays off until it is repaired.")
        #expect(home.track.state == .unavailable(Message("Needs repair"), endsAt: nil))
        #expect(button(home, .lock).availability == .available)
    }

    @Test func needsRepairBeatsBatteryLockout() {
        var snapshot = PreviewFixtures.snapshot(for: .lowBatteryLockout)
        snapshot.needsRepair = true
        let made = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(made.rows.first?.kind == .needsRepair)
        #expect(made.track.state == .unavailable(Message("Needs repair"), endsAt: nil))
    }

    @Test func offline() {
        let home = home(.offline)
        #expect(home.rows.map(\.kind) == [.offline, .place])
        let row = home.rows[0]
        #expect(row.tint == .neutral)
        #expect(row.title == Message("Last heard 12 min ago"))
        let heard = t0.addingTimeInterval(-12 * 60)
        #expect(row.subtitle?.text(now: t0) == "Showing data from \(heard.formatted(date: .omitted, time: .shortened))")
        #expect(row.accessory == .button(Message("Refresh"), action: .refresh))
        #expect(home.track.state == .ready, "the track still lets you try")
        #expect(home.card.title == Message("Off"))
        #expect(home.card.lastHeard == Message("Last heard 12 min ago"), "the card repeats it for accessibility sizes")
    }

    @Test func relayUnreachableOffersRetry() {
        let home = home(.unreachable)
        let row = home.rows[0]
        #expect(row.kind == .relay && row.tint == .neutral)
        #expect(row.title == Message("Can’t reach your relay"))
        #expect(row.accessory == .button(Message("Retry"), action: .refresh))
        #expect(home.fob.allSatisfy { if case .unavailable = $0.availability { true } else { false } })
        #expect(home.track.state == .unavailable(Message("Can’t reach your relay"), endsAt: nil))
    }

    @Test("Without the relay, Home says how old its picture is", arguments: [
        ConnectionState.unreachable, .unauthorized, .deviceNotFound, .invalidConfiguration,
    ])
    func aBlockedRelaySaysWhenTheCarWasLastHeard(_ connection: ConnectionState) {
        var status = PreviewFixtures.deviceStatus(for: .parkedLocked, now: t0)
        status.lastSeen = t0.addingTimeInterval(-3 * 3600)
        let home = HomePresentation.make(.init(status: status, connection: connection, now: t0))
        #expect(home.rows[0].kind == .relay)
        #expect(home.rows[0].subtitle?.text(now: t0) == "Last heard 3 hr ago")
        #expect(home.card.lastHeard == Message("Last heard 3 hr ago"), "the card repeats it for accessibility sizes")
    }

    @Test func aBlockedRelaySaysNothingAboutACarItNeverHeard() {
        let home = HomePresentation.make(.init(status: nil, connection: .unreachable, now: t0))
        #expect(home.rows.map(\.kind) == [.relay])
        #expect(home.rows[0].subtitle == nil)
        #expect(home.card.lastHeard == nil)
    }

    @Test("A setup that can't work leads to Settings", arguments: [PreviewFixture.unauthorized, .deviceNotFound, .invalidConfiguration])
    func aWrongSetupOffersSettings(_ fixture: PreviewFixture) {
        let row = home(fixture).rows[0]
        #expect(row.accessory == .button(Message("Open Settings"), action: .openSettings))
        #expect(HomeAction.openSettings.isHandledByView)
    }

    @Test func doneShowsACheckMarkThatExpires() {
        let store = PreviewStore.make(.doneLocked, now: t0)
        let row = store.home.rows[0]
        #expect(row.kind == .result && row.id == .state)
        #expect(row.icon == "checkmark" && row.tint == .success)
        #expect(row.title == Message("Locked"))
        #expect(row.accessory == .none)
        // The pure function hides it at the two second mark, with or without a timer.
        var input = HomePresentation.Input(
            status: store.status, connection: .connected, address: address,
            completed: PreviewFixtures.completed(for: .doneLocked, now: t0), now: t0.addingTimeInterval(1.9)
        )
        #expect(HomePresentation.make(input).rows.first?.kind == .result)
        input.now = t0.addingTimeInterval(2)
        #expect(HomePresentation.make(input).rows.map(\.kind) == [.place])
    }

    @Test func didntWorkOffersTryAgain() {
        let home = home(.timeoutUnknown)
        let row = home.rows[0]
        #expect(row.kind == .result && row.tint == .alert)
        #expect(row.title == Message("Couldn’t reach the car"))
        #expect(row.accessory == .button(Message("Try Again"), action: .retry))
        #expect(home.track == .init(mode: .start, state: .ready))
        #expect(home.card.title == Message("Off"), "the card is unchanged")
    }

    @Test func refusalsAndFaultsKeepTheirReason() {
        let refused = PreviewStore.make(.refusal(.brakePressed), now: t0).home.rows[0]
        #expect(refused.title == Message("Start didn’t work"))
        #expect(refused.subtitle?.text(now: t0) == "Someone is pressing the brake. Start was cancelled.")
        #expect(refused.accessory == .button(Message("Dismiss"), action: .dismissResult))
        let fault = PreviewStore.make(.fault(.lowFuelCutoff), now: t0).home.rows[0]
        #expect(fault.title == Message("Fuel too low"))
        #expect(fault.subtitle?.text(now: t0) == "Engine stopped: fuel too low.")
    }

    /// The relay is fine, so nothing else on Home leads there.
    @Test func aMissingSigningKeyLeadsToSettings() {
        let status = PreviewStore.make(.parkedLocked, now: t0).status
        let home = HomePresentation.make(.init(status: status, connection: .connected, lastResult: .relay(.noSigningKey), now: t0))
        #expect(home.rows[0].subtitle?.text(now: t0) == "This iPhone has no signing key. Create one in Settings.")
        #expect(home.rows[0].accessory == .button(HomeText.openSettings, action: .openSettings))
    }

    @Test func coolDownShowsTheCarAndOneBlockRow() {
        let home = home(.cooldown)
        #expect(home.card.title == Message("Off"))
        #expect(home.card.detail == .lock(.locked))
        let endsAt = t0.addingTimeInterval(45)
        #expect(home.rows.map(\.kind) == [.cooldown, .place])
        let row = home.rows[0]
        #expect(row.id == .state && row.icon == "timer" && row.tint == .neutral)
        #expect(row.titleCountdown == .init(prefix: "Start available in", endsAt: endsAt))
        #expect(row.titleText(now: t0) == "Start available in 0:45")
        #expect(row.titleText(now: t0.addingTimeInterval(11)) == "Start available in 0:34")
        #expect(row.subtitle?.text(now: t0) == "The engine didn’t start")
        #expect(row.accessory == .none)
        #expect(row.spokenText(now: t0) == "Start available in 1 minute. The engine didn’t start")
        #expect(home.track.state == .unavailable(Message("The engine didn’t start"), endsAt: endsAt))
        #expect(home.track.label == Message("slide to start"))
    }

    @Test func coolDownEndsWithItsRow() {
        let store = PreviewStore.make(.cooldown, now: t0)
        var input = HomePresentation.Input(status: store.status, connection: .connected, address: address, now: t0.addingTimeInterval(46))
        #expect(HomePresentation.make(input).rows.map(\.kind) == [.place])
        input.now = t0
        #expect(HomePresentation.make(input).rows.map(\.kind) == [.cooldown, .place])
    }

    @Test func sleepingCar() {
        let home = home(.hibernating)
        #expect(home.card.title == Message("Off"))
        guard case .lock = home.card.detail else { Issue.record("expected the lock state"); return }
        #expect(home.rows.map(\.kind).first == .asleep)
        let row = home.rows[0]
        #expect(row.icon == "moon.zzz" && row.tint == .neutral)
        #expect(row.title == Message("Car is asleep"))
        #expect(row.subtitle?.text(now: t0) == "Sleeping to save battery")
        #expect(row.spokenText(now: t0) == "Car is asleep. Sleeping to save battery")
        #expect(home.track.state == .unavailable(Message("Unavailable while sleeping"), endsAt: nil))
    }

    @Test func aBlockRowTakesThePlaceSlotWhenTheStateSlotIsBusy() {
        // Offline already has a state row, so the cooldown row replaces the address row and the connection row stays.
        let store = PreviewStore.make(.cooldown, now: t0)
        let input = HomePresentation.Input(status: store.status, connection: .offline(lastSeen: t0.addingTimeInterval(-60)), address: address, now: t0)
        let rows = HomePresentation.make(input).rows
        #expect(rows.map(\.kind) == [.offline, .cooldown])
        #expect(rows.map(\.id) == [.state, .place])
    }

    @Test func theBlockRowStaysWhileACommandRuns() {
        let status = PreviewStore.make(.lowBatteryLockout, now: t0).status
        let home = HomePresentation.make(.init(status: status, connection: .connected, phase: .sending(.lock), now: t0))
        #expect(home.rows.map(\.kind) == [.command, .batteryLow])
        #expect(home.track.state == .busy)
    }

    @Test func aSleepingCarThatMovesHasNoBlockRow() {
        var snapshot = PreviewFixtures.snapshot(for: .hibernating)
        snapshot.location = .movingHidden
        let home = HomePresentation.make(.init(status: DeviceStatus(online: true, latestSnapshot: snapshot), connection: .connected, now: t0))
        #expect(home.startBlock == nil)
    }

    @Test func theTrackNamesTheRelayBeforeTheDrive() {
        let status = PreviewStore.make(.drivingHidden, now: t0).status
        let home = HomePresentation.make(.init(status: status, connection: .unreachable, now: t0))
        #expect(home.track.state == .unavailable(Message("Can’t reach your relay"), endsAt: nil))
    }

    @Test func theTrackWaitsForTheCarUntilTheFirstStatus() {
        let home = HomePresentation.make(.init(status: nil, connection: .unreachable, now: t0))
        #expect(home.track.state == .unavailable(HomeText.waitingForTheCarsStatus, endsAt: nil))
        #expect(home.rows.map(\.kind) == [.relay])
    }

    // MARK: Spoken state

    @Test("VoiceOver names the car's state in the words on screen", arguments: [
        (PreviewFixture.parkedLocked, "Off"),
        (.starting, "Starting"),
        (.running, "Running"),
        (.drivingHidden, "Driving"),
        (.towed, "Moving"),
        (.cooldown, "Off. Start available in 1 minute. The engine didn’t start"),
        (.lowBatteryLockout, "Off. Battery too low to start. 12.4 V needed"),
        (.fuelTooLow, "Off. Fuel too low to start"),
        (.hibernating, "Off. Car is asleep. Sleeping to save battery"),
    ])
    func spokenState(_ fixture: PreviewFixture, _ spoken: String) {
        #expect(home(fixture).spokenState(now: t0) == spoken)
    }

    @Test("VoiceOver names a failure in the words on screen", arguments: [
        (CommandFeedback.timeoutUnknown, .lock, "Couldn’t reach the car. The car may not have received the command."),
        (.timeoutUnknown, .panicPress, "Couldn’t confirm the panic press. The car may not have received it. Press Panic again if you still need it."),
        (.refused(.brakePressed, .start), .start, "Start didn’t work. Someone is pressing the brake. Start was cancelled."),
        (.authenticationFailed, .unlock, "Couldn’t confirm it’s you"),
        (.relay(.unreachable), .lock, "Couldn’t send it"),
    ] as [(CommandFeedback, VehicleCommand.Kind, String)])
    func spokenFailure(_ result: CommandFeedback, _ kind: VehicleCommand.Kind, _ spoken: String) {
        let status = PreviewFixtures.deviceStatus(for: .parkedLocked, now: t0)
        let home = HomePresentation.make(.init(
            status: status, connection: .connected, lastResult: result, lastAttemptedKind: kind, now: t0
        ))
        #expect(home.spokenFailure(now: t0) == spoken)
    }

    @Test func aFailureOnTheRelayIsSpokenWithTheRelaysRow() {
        var status = PreviewFixtures.deviceStatus(for: .parkedLocked, now: t0)
        status.lastSeen = t0.addingTimeInterval(-3 * 3600)
        let home = HomePresentation.make(.init(
            status: status, connection: .unreachable, lastResult: .relay(.unreachable), lastAttemptedKind: .lock, now: t0
        ))
        #expect(home.spokenFailure(now: t0) == "Can’t reach your relay. Last heard 3 hr ago")
    }

    @Test("VoiceOver doesn't say again what a confirmed command already said", arguments: [
        (VehicleCommand.Kind.start, PreviewFixture.starting, true),
        (.start, .running, false),
        (.start, .cooldown, false),
        (.stop, .parkedLocked, true),
        (.stop, .fuelTooLow, false),
        (.stop, .drivingHidden, false),
        (.lock, .parkedLocked, false),
    ])
    func confirmedOutcomes(_ kind: VehicleCommand.Kind, _ fixture: PreviewFixture, _ repeats: Bool) {
        #expect(home(fixture).onlyRepeats(confirmed: kind) == repeats)
    }

    @Test("The fob says whether the car is locked, also when the card doesn't", arguments: [
        PreviewFixture.parkedLocked, .running, .drivingHidden,
    ])
    func fobSpeaksTheLockState(_ fixture: PreviewFixture) {
        var snapshot = PreviewFixtures.snapshot(for: fixture, now: t0)
        func spoken() -> [String] {
            let status = DeviceStatus(online: true, latestSnapshot: snapshot)
            let home = HomePresentation.make(.init(status: status, connection: .connected, now: t0))
            return [button(home, .lock).spokenValue, button(home, .unlock).spokenValue]
        }
        snapshot.lockState = .locked
        #expect(spoken() == ["Locked", ""])
        snapshot.lockState = .unlocked
        #expect(spoken() == ["", "Unlocked"])
        snapshot.lockState = .unknown
        #expect(spoken() == ["", ""])
        snapshot.lockState = .locked
        snapshot.lockIsFromPress = true
        #expect(spoken() == ["", ""], "the car didn't say so")
    }

    @Test func aCarThatCannotSayShowsWhatTheAppDidAndWhen() {
        func card(_ state: LockState, pressedAt: Date?) -> String? {
            let snapshot = Snapshot(lockState: state, lockIsFromPress: true)
            let status = DeviceStatus(online: true, latestSnapshot: snapshot)
            return HomePresentation.make(.init(status: status, connection: .connected, lockPressedAt: pressedAt, now: t0)).card.detail?.text(now: t0)
        }
        let time = t0.formatted(date: .omitted, time: .shortened)
        #expect(card(.locked, pressedAt: t0) == "Locked from the app at \(time)")
        #expect(card(.unlocked, pressedAt: t0) == "Unlocked from the app at \(time)")
        #expect(card(.locked, pressedAt: t0.addingTimeInterval(-3 * 86_400)) == "Locked from the app 3 days ago")
        #expect(card(.locked, pressedAt: nil) == "Locked from the app")
    }

    @Test func aFobButtonSaysWhatItDoesOrWhyItCant() {
        let locking = home(.locking)
        #expect(button(locking, .lock).spokenValue == HomeCopy.sending)
        #expect(button(locking, .unlock).spokenValue == "Unlocked", "still true while the lock is on its way")
        #expect(button(home(.hibernating), .lock).spokenValue == "The car is sleeping to save battery.")
        #expect(button(home(.parkedLocked), .horn).spokenValue == "")
    }

    @Test("The track says Starting or Stopping only for its own command", arguments: [
        (PreviewFixture.parkedLocked, CommandPhase.idle, ""),
        (.parkedLocked, .sending(.start), "Starting"),
        (.parkedLocked, .sending(.lock), "Another command is in progress."),
        (.running, .sending(.stop), "Stopping"),
        (.running, .sending(.extendRun), "Another command is in progress."),
        (.drivingHidden, .idle, "Unavailable while driving"),
        (.cooldown, .idle, "The engine didn’t start 1 minute left"),
    ])
    func trackSpokenValue(_ fixture: PreviewFixture, _ phase: CommandPhase, _ spoken: String) {
        let status = PreviewFixtures.deviceStatus(for: fixture, now: t0)
        let home = HomePresentation.make(.init(status: status, connection: .connected, phase: phase, now: t0))
        #expect(home.track.spokenValue(now: t0) == spoken)
    }

    /// The announcement follows the kind, because the title changes every second.
    @Test func theBlockKeepsItsKindWhileAPauseCountsDown() {
        let status = PreviewStore.make(.cooldown, now: t0).status
        let blocks = [0.0, 1, 44].map {
            HomePresentation.make(.init(status: status, connection: .connected, now: t0.addingTimeInterval($0))).startBlock
        }
        #expect(blocks.map(\.?.kind) == [.cooldown, .cooldown, .cooldown])
        #expect(Set(blocks.map(\.?.title)).count == 3)
        #expect(HomePresentation.make(.init(status: status, connection: .connected, now: t0.addingTimeInterval(46))).startBlock == nil)
    }

    @Test func staleAndUnknownLocations() {
        let stale = home(.staleGarageFix).rows.last!
        #expect(stale.title == Message(address))
        #expect(stale.subtitle?.text(now: t0) == "Last fix 1 day ago")
        let unknown = home(.unknownLocation).rows.last!
        #expect(unknown.kind == .locationUnknown && unknown.accessory == .none)
        let noAddress = home(.geocodeFailure).rows.last!
        let parts = Formatting.coordinateParts(PreviewFixtures.parkedCoordinate)
        #expect(noAddress.title == Message(parts.latitude, detail: parts.longitude))
    }

    @Test func hornButtonIsOnePress() {
        #expect(button(home(.parkedLocked), .horn).command == .panicPress)
        #expect(button(home(.running), .horn).command == .panicPress)
        #expect(button(home(.parkedLocked), .lock).symbolName == "lock.fill")
        #expect(button(home(.parkedLocked), .unlock).symbolName == "lock.open")
    }

    @Test func noRowTextContainsASeparator() {
        let banned = ["•", "·", " / ", " | ", " – ", " — "]
        for fixture in PreviewFixture.allCases {
            let home = home(fixture)
            var strings: [String] = [home.card.title.title, home.track.label.title]
            strings += home.card.facts.map(\.message.title)
            for row in home.rows {
                strings += [row.title.title, row.title.detail ?? "", row.subtitle?.text(now: t0) ?? ""]
            }
            for string in strings {
                for token in banned { #expect(!string.contains(token), "\"\(string)\" in \(fixture.name)") }
            }
        }
    }
}

// MARK: - Store behaviour

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct HomeStoreTests {
    private let t0 = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private let base = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func harness(clock: ManualClock, initial: Snapshot? = nil, timings: MockVehicleService.Timings = .init()) -> Harness {
        let base = base
        return Harness(
            initial: initial ?? PreviewFixtures.baseSnapshot(now: base), timings: timings, clock: clock,
            now: { [base] in base.addingTimeInterval(clock.now.offset.timeInterval) }
        )
    }

    @Test func aSuccessRowExpiresAfterTwoSeconds() async {
        let clock = ManualClock()
        let h = harness(clock: clock)
        await h.boot()
        await h.store.perform(.lock).value
        #expect(h.store.home.rows.first?.title == Message("Locked"))
        #expect(await eventually { clock.sleeperCount == 1 })

        clock.advance(by: .milliseconds(1900))
        await Task.yield()
        #expect(h.store.home.rows.first?.title == Message("Locked"))
        #expect(h.store.completed != nil)

        clock.advance(by: .milliseconds(100))
        #expect(await eventually { h.store.completed == nil })
        #expect(h.store.home.rows.allSatisfy { $0.kind != .result })
    }

    @Test func aNewCommandReplacesTheSuccessRowAndItsTimer() async {
        let clock = ManualClock()
        let h = harness(clock: clock)
        await h.boot()
        await h.store.perform(.lock).value
        #expect(await eventually { clock.sleeperCount == 1 })
        await h.store.perform(.unlock).value
        #expect(h.store.home.rows.first?.title == Message("Unlocked"))
        // The first timer was cancelled, so only the second is waiting.
        #expect(await eventually { clock.sleeperCount == 1 })
        clock.advance(by: .milliseconds(1500))
        await Task.yield()
        #expect(h.store.completed != nil)
        clock.advance(by: .milliseconds(500))
        #expect(await eventually { h.store.completed == nil })
    }

    @Test func panicShowsThatTheButtonWasPressed() async {
        let clock = ManualClock()
        let h = harness(clock: clock)
        await h.boot()
        await h.store.perform(.panicPress).value
        #expect(h.store.completed?.kind == .panicPress)
        #expect(h.store.home.rows.first?.title == Message("Panic button pressed"))
        #expect(h.store.activity.contains { $0.kind == .panicPressed && $0.title == "Panic button pressed" })
    }

    @Test func commandsWithoutARowShowNothing() async {
        let clock = ManualClock()
        let h = harness(clock: clock)
        await h.boot()
        await h.store.perform(.requestStatus).value
        #expect(h.store.completed == nil)
    }

    @Test func pressingTheFobSendsTheRightCommands() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.store.perform(.press(.lock)).value
        await h.store.perform(.press(.horn)).value
        await h.store.perform(.press(.trunk)).value
        #expect(await h.service.commandLog() == [.lock, .panicPress, .trunkRelease])
    }

    @Test func tryAgainSendsTheFailedCommandAgain() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.service.setTimeoutUnknown(true)
        await h.store.perform(.lock).value
        #expect(h.store.lastResult == .timeoutUnknown)
        #expect(h.store.home.rows.first?.accessory == .button(Message("Try Again"), action: .retry))
        await h.service.setTimeoutUnknown(false)
        await h.store.perform(.retry).value
        #expect(h.store.lastResult == nil)
        #expect(await h.service.commandLog() == [.lock, .lock])
        #expect(h.store.home.rows.first?.title == Message("Locked"))
    }

    @Test func retryWithNothingFailedRefreshes() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.store.perform(.retry).value
        #expect(await h.service.commandLog().isEmpty)
        #expect(h.store.connection == .connected)
    }

    @Test func slideToStartStillTriesWhileOffline() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.service.setConnection(.offline(lastSeen: base))
        #expect(await eventually { if case .offline = h.store.connection { true } else { false } })
        #expect(h.store.home.track.state == .ready)
        await h.store.perform(.startEngine).value
        #expect(await h.service.commandLog() == [.start()])
        #expect(h.store.lastResult == .timeoutUnknown)
        #expect(h.store.home.rows.first?.title == Message("Couldn’t reach the car"))
    }

    @Test func stopThroughTheTrack() async {
        let h = harness(clock: ManualClock(), initial: PreviewFixtures.snapshot(for: .running, now: base))
        await h.boot()
        #expect(h.store.home.track.mode == .stop)
        await h.store.perform(.stopEngine).value
        #expect(await eventually { h.store.vehicleState?.isParked == true })
        #expect(h.store.home.track.mode == .start)
    }

    @Test func extendRunReachesTheCarAndStopsAtTheCap() async {
        // A run this long never ends inside the test. The mock scales run minutes with its cap, so 30 minutes is the whole cap.
        var timings = MockVehicleService.Timings()
        timings.runCap = 24 * 3600
        let h = harness(clock: ManualClock(), timings: timings)
        await h.boot()
        await h.store.perform(.startEngine).value
        #expect(await eventually { if case .remoteRunning = h.store.vehicleState { true } else { false } })
        #expect(h.store.runTotalMinutes == 15)
        #expect(h.store.home.rows.first?.accessory == .button(Message("+5 min"), action: .extendRun(minutes: 5)))
        await h.store.perform(HomeAction.extendRun(minutes: 5)).value
        #expect(h.store.runTotalMinutes == 20)
        await h.store.perform(HomeAction.extendRun(minutes: 5)).value
        await h.store.perform(HomeAction.extendRun(minutes: 5)).value
        #expect(h.store.runTotalMinutes == 30)
        let row = h.store.home.rows.first
        #expect(row?.isEnabled == false)
        #expect(row?.subtitle == .text(Message("At the 30 minute limit")))
        #expect(h.store.availability(for: .extendRun).disabledReason == DisabledReason.runLimit)
        // Asking again never reaches the car, so the log shows the three extensions only.
        await h.store.perform(HomeAction.extendRun(minutes: 5)).value
        let extensions = await h.service.commandLog().filter { $0.kind == .extendRun }
        #expect(extensions.count == 3)
    }

    @Test func startUsesTheSavedRunTime() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        h.store.saveSettings(AppSettings(run: RunSettings(minutes: 22)))
        await h.store.perform(.startEngine).value
        #expect(await h.service.commandLog() == [.start(runMinutes: 22)])
    }

    @Test func parkingAgainClearsTheDeparture() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.service.modifySnapshot { $0.location = .movingHidden }
        #expect(await eventually { h.store.departure != nil })
        await h.service.simulatePark(at: Coordinate(latitude: 37.34, longitude: -122.03))
        #expect(await eventually { h.store.departure == nil })
        #expect(h.store.home.rows.last?.kind == .place)
    }

    @Test func warmupReadyMakesTheCabinWarm() async {
        let clock = ManualClock()
        let h = Harness.driven(by: clock)
        await h.boot()
        h.store.perform(.startEngine)
        #expect(await clock.run { h.store.cabinWarm })
        if case .temperature(.engine(_, let warm)) = h.store.home.card.facts.last { #expect(warm) } else { Issue.record("expected an engine temperature") }
        #expect(h.store.activity.contains { $0.kind == .warmupReady })
    }

    @Test func lowFuelBlocksStartingFromTheTrack() async {
        let h = harness(clock: ManualClock())
        await h.boot()
        await h.service.simulateLowFuel()
        #expect(await eventually { (h.store.snapshot?.fuel?.percent ?? 100) < 10 })
        #expect(h.store.home.track.state == .unavailable(Message("Fuel too low to start"), endsAt: nil))
        await h.store.perform(.startEngine).value
        #expect(await h.service.commandLog().isEmpty, "the store never sends it")
    }

    // MARK: The reason a tapped control is disabled

    private func input(_ fixture: PreviewFixture, hint: DisabledHint?, now: Date) -> HomePresentation {
        let store = PreviewStore.make(fixture, now: t0)
        return HomePresentation.make(HomePresentation.Input(
            status: store.status, connection: store.connection, phase: store.phase, lastFault: store.lastFault, hint: hint, now: now
        ))
    }

    @Test func aHintReplacesTheCardDetailUntilItExpires() {
        let hint = DisabledHint(message: DisabledReason.busy, expiresAt: t0.addingTimeInterval(3))
        let plain = input(.locking, hint: nil, now: t0)
        #expect(plain.card.detail != HomePresentation.Detail.text(DisabledReason.busy))
        let during = input(.locking, hint: hint, now: t0.addingTimeInterval(2.9))
        #expect(during.card.detail == HomePresentation.Detail.text(DisabledReason.busy))
        #expect(during.card.title == plain.card.title)
        let after = input(.locking, hint: hint, now: t0.addingTimeInterval(3))
        #expect(after.card.detail == plain.card.detail)
    }

    @Test func aHintAlsoShowsWhenTheCardHasNoDetail() {
        let hint = DisabledHint(message: DisabledReason.moving, expiresAt: t0.addingTimeInterval(3))
        #expect(input(.checking, hint: hint, now: t0).card.detail == HomePresentation.Detail.text(DisabledReason.moving))
    }

    @Test func theCardKeepsItsRunningLayoutUntilTheCarReports() {
        let hint = DisabledHint(message: DisabledReason.busy, expiresAt: t0.addingTimeInterval(3))
        let during = input(.runningWarm, hint: hint, now: t0).card
        #expect(during.detail == HomePresentation.Detail.text(DisabledReason.busy))
        #expect(during.isRunning, "a hint takes only the line under the title")
        let overdue = input(.runningWarm, hint: nil, now: t0.addingTimeInterval(3600)).card
        #expect(overdue.isRunning, "the countdown is over, but the car has not said so")
        #expect(!input(.parkedLocked, hint: nil, now: t0).card.isRunning)
    }

    @Test func tappingADimmedFobButtonExplainsWhy() async {
        let store = PreviewStore.make(.locking, now: t0)
        #expect(store.disabledReason(for: .unlock) == DisabledReason.busy)
        #expect(store.disabledReason(for: .lock) == nil, "the running button is not dimmed")
        store.explainDisabled(.unlock)
        #expect(store.disabledHint?.message == DisabledReason.busy)
        #expect(store.home.card.detail == HomePresentation.Detail.text(DisabledReason.busy))
        #expect(store.disabledReason(for: nil) == DisabledReason.busy, "the track dims too")
    }

    @Test func tappingAnAvailableControlShowsNothing() {
        let store = PreviewStore.make(.parkedLocked, now: t0)
        store.explainDisabled(.unlock)
        store.explainDisabled(nil)
        #expect(store.disabledHint == nil)
    }

    @Test func theUnreachableReasonComesFromTheFob() {
        // An offline car still takes commands, so the fob is only dimmed when the relay can't be reached.
        let store = PreviewStore.make(.unreachable, now: t0)
        store.explainDisabled(.unlock)
        #expect(store.disabledHint?.message == DisabledReason.relay(store.connection))
    }
}
