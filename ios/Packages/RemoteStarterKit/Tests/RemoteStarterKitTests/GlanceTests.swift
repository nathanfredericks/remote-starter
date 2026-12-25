import Foundation
import Testing
@testable import RemoteStarterKit

struct GlanceTests {
    private let now = Date(timeIntervalSinceReferenceDate: 800_000_000)

    private func look(_ spot: CarSpot, _ fixture: GlanceFixture) -> SpotAppearance {
        fixture.state(now: now).appearance(of: spot, at: now)
    }

    @Test func onlyLockStopAndExtendRunOnALockedPhone() {
        for kind in [VehicleCommand.Kind.start, .unlock, .trunkRelease, .panicPress] { #expect(kind.needsUnlockedPhone, "\(kind)") }
        for kind in [VehicleCommand.Kind.lock, .stop, .extendRun] { #expect(!kind.needsUnlockedPhone, "\(kind)") }
    }

    @Test func lockShowsTheStateOnlyWhileItIsFresh() {
        #expect(look(.lock, .locked).isOn)
        #expect(look(.lock, .locked).symbolName == "lock.fill")
        #expect(!look(.lock, .unlocked).isOn)
        #expect(look(.lock, .unlocked).symbolName == "lock")
        #expect(!look(.lock, .offline).isOn)
        #expect(look(.lock, .offline).symbolName == "lock")
        #expect(look(.lock, .offline).spokenValue == "Updated 3 hours ago")
        #expect(!look(.lock, .offline).isDimmed, "Lock can always be tried")
    }

    @Test func startTurnsIntoStopDuringARun() {
        #expect(look(.start, .locked).command == .start)
        let running = look(.start, .running)
        #expect(running.command == .stop)
        #expect(running.symbolName == "stop.fill")
        #expect(running.isOn)
        // The run is over by the clock but the car hasn't said so: back to Start.
        let state = GlanceFixture.running.state(now: now)
        #expect(state.command(for: .start, at: now.addingTimeInterval(26 * 60)) == .start)
    }

    @Test func startingDoesNotLastForever() {
        let state = GlanceState(status: PreviewFixtures.deviceStatus(for: .starting, now: now))
        #expect(state.headline(at: now).title == "Starting")
        #expect(state.command(for: .start, at: now) == .stop)
        let later = now.addingTimeInterval(5 * 60)
        #expect(state.headline(at: later).title == "Locked")
        #expect(state.command(for: .start, at: later) == .start)
    }

    @Test func theStartControlNamesTheRunOnlyWhileThereIsOne() {
        #expect(GlanceFixture.locked.state(now: now).runLabel(at: now) == nil)
        #expect(GlanceState(status: PreviewFixtures.deviceStatus(for: .starting, now: now)).runLabel(at: now)?.title == "Starting")
        let running = GlanceFixture.running.state(now: now)
        #expect(running.runLabel(at: now)?.title == "Running")
        #expect(running.runLabel(at: now.addingTimeInterval(26 * 60)) == nil)
    }

    @Test func blockedButtonsAreDimmed() {
        #expect(look(.start, .lowFuel).isDimmed)
        #expect(!look(.start, .locked).isDimmed)
        #expect(look(.trunk, .running).isDimmed)
        #expect(!look(.panic, .running).isDimmed)
    }

    @Test("A button is dimmed exactly when the app would refuse it", arguments: PreviewFixture.allCases)
    func dimmingFollowsTheApp(fixture: PreviewFixture) {
        let status = PreviewFixtures.deviceStatus(for: fixture, now: now)
        let state = GlanceState(status: status)
        for spot in CarSpot.allCases {
            guard let kind = state.command(for: spot, at: now) else { continue }
            let availability = VehicleAvailability.evaluate(
                kind, snapshot: status.latestSnapshot, connection: .connected, phase: .idle, lastFault: nil
            )
            #expect(state.appearance(of: spot, at: now).isDimmed == !availability.isAvailable, "\(spot)")
        }
    }

    @Test func whatTheRunHidStillCountsWhenItIsOver() {
        var snapshot = PreviewFixtures.snapshot(for: .running, now: now)
        snapshot.fuel = FuelReading(percent: 8, observedAt: now)
        let state = GlanceState(status: DeviceStatus(online: true, lastSeen: now, latestSnapshot: snapshot))
        let later = now.addingTimeInterval(26 * 60)
        #expect(state.appearance(of: .start, at: later).isDimmed)
        #expect(!state.appearance(of: .trunk, at: later).isDimmed)
    }

    @Test func aSleepingCarsLockStillSaysItsState() {
        let state = GlanceState(status: PreviewFixtures.deviceStatus(for: .hibernating, now: now))
        #expect(state.appearance(of: .lock, at: now).spokenValue == "Locked. Not available right now")
    }

    @Test func gaugesReadTheCar() {
        let fuel = look(.fuel, .lowFuel)
        #expect(fuel.value == "8")
        #expect(fuel.fraction == 0.08)
        #expect(!fuel.isDimmed)
        #expect(look(.range, .locked).value == "410")
        #expect(look(.battery, .locked).value == "12.6")
        #expect(look(.cabin, .locked).value?.hasSuffix("°") == true)
    }

    /// The car reports fuel in half percents.
    @Test func aHalfReadsTheSameEverywhere() {
        var snapshot = PreviewFixtures.baseSnapshot(now: now)
        snapshot.fuel = FuelReading(percent: 62.5, observedAt: now)
        snapshot.cabin = CabinReading(temperatureC: 20.5, observedAt: now)
        let status = DeviceStatus(online: true, lastSeen: now, latestSnapshot: snapshot)
        let state = GlanceState(status: status)
        let fuel = state.appearance(of: .fuel, at: now)
        #expect(fuel.value == "63")
        #expect(fuel.spokenValue == "63%")
        #expect(state.line(.fuel, at: now).title == "63%")
        #expect(state.spokenFuel(at: now).hasPrefix("The tank is at 63%."))
        let home = HomePresentation.make(.init(status: status, connection: .connected, now: now))
        #expect(home.card.facts[0] == .fuel(percent: 63, flagged: false))
        let cabin = state.appearance(of: .cabin, at: now)
        #expect(cabin.value == "21°")
        #expect(cabin.spokenValue == Formatting.temperature(Measurement(value: 21, unit: .celsius)))
    }

    /// Siri's card warns by the same rule as Home, about the same number.
    @Test(arguments: [(14.0, 14.0, true), (14.5, 15.0, false), (15.0, 15.0, false)])
    func lowFuelIsTheSameForSiriAndHome(reported: Double, shown: Double, isLow: Bool) {
        var snapshot = PreviewFixtures.baseSnapshot(now: now)
        snapshot.fuel = FuelReading(percent: reported, observedAt: now)
        let status = DeviceStatus(online: true, lastSeen: now, latestSnapshot: snapshot)
        #expect(GlanceState(status: status).fuelPercent == shown)
        #expect(HomePresentation.isFuelLow(shown) == isLow)
        let home = HomePresentation.make(.init(status: status, connection: .connected, now: now))
        #expect(home.card.facts[0] == .fuel(percent: Int(shown), flagged: isLow))
    }

    @Test func oldAndMissingReadingsAreDimmed() {
        for spot in CarSpot.allCases where !spot.isButton {
            #expect(look(spot, .offline).isDimmed, "\(spot)")
            #expect(look(spot, .neverLoaded).isDimmed, "\(spot)")
            #expect(look(spot, .neverLoaded).value == nil, "\(spot)")
            #expect(look(spot, .neverLoaded).spokenValue == "No reading", "\(spot)")
        }
        let state = GlanceFixture.locked.state(now: now)
        #expect(!state.isFresh(at: now.addingTimeInterval(GlanceState.freshWindow + 60)))
    }

    @Test func headlines() {
        func title(_ fixture: GlanceFixture) -> String { fixture.state(now: now).headline(at: now).title }
        #expect(title(.locked) == "Locked")
        #expect(title(.unlocked) == "Unlocked")
        #expect(title(.running) == "Running")
        #expect(title(.doorOpen) == "Door open")
        #expect(title(.neverLoaded) == "No status yet")
        #expect(GlanceFixture.offline.state(now: now).ageText(at: now) == "Updated 3 hours ago")
        #expect(GlanceFixture.locked.state(now: now).ageText(at: now) == nil)
    }

    @Test func theLineSaysWhenAReadingIsOld() {
        func title(_ line: CarLine, _ fixture: GlanceFixture) -> String { fixture.state(now: now).line(line, at: now).title }
        #expect(title(.fuel, .locked) == "62%")
        #expect(title(.fuel, .offline) == "Was 62%")
        #expect(title(.range, .offline) == "Was 410 km")
        #expect(title(.fuel, .neverLoaded) == "No reading")
    }

    @Test func anOldLockStateIsInThePast() {
        let state = GlanceFixture.offline.state(now: now)
        #expect(GlanceFixture.locked.state(now: now).line(.lockState, at: now).title == "Locked")
        #expect(state.line(.lockState, at: now).title == "Was locked")
        #expect(state.headline(at: now).title == "Was locked")
        #expect(GlanceFixture.neverLoaded.state(now: now).line(.lockState, at: now).title == "Lock state unknown")
        #expect(GlanceFixture.doorOpen.state(now: now).line(.lockState, at: now).title == "Door open")
    }

    @Test func voiceOverHearsThatAReadingIsOld() {
        #expect(look(.fuel, .locked).spokenValue == "62%")
        #expect(look(.fuel, .offline).spokenValue == "62%. Updated 3 hours ago")
    }

    @Test(arguments: GlancePress.Status.allCases)
    func aPressShowsOnItsOwnButtonUntilItExpires(status: GlancePress.Status) {
        var state = GlanceFixture.locked.state(now: now)
        let press = GlancePress(kind: .panicPress, status: status, at: now)
        state.press = press
        #expect(state.appearance(of: .panic, at: now).pressStatus == status)
        #expect(state.appearance(of: .panic, at: now).symbolName == status.symbolName)
        #expect(state.appearance(of: .lock, at: now).pressStatus == nil)
        #expect(state.appearance(of: .panic, at: press.expiresAt).pressStatus == nil)
        #expect(state.appearance(of: .panic, at: press.expiresAt).symbolName == "speaker.wave.3.fill")
    }

    @Test func stateSurvivesSaving() throws {
        for fixture in GlanceFixture.allCases {
            let state = fixture.state(now: now)
            #expect(try JSONDecoder().decode(GlanceState.self, from: JSONEncoder().encode(state)) == state)
        }
    }

    @Test func aGlanceSavedByTheOldAppStillLoads() throws {
        let old = #"{"lockState":"Locked","vehicleState":{"parked":{}},"fuelPercent":62.5,"batteryIsLow":false,"startIsBlocked":false,"seenAt":800000000,"isOnline":true}"#
        let state = try JSONDecoder().decode(GlanceState.self, from: Data(old.utf8))
        #expect(state.headline(at: now).title == "Locked")
        #expect(!state.appearance(of: .start, at: now).isDimmed)
    }
}
