import RemoteStarterKit
import SwiftUI

private extension IdleSession {
    var volume: String {
        guard let fuelUsedL else { return isRunning ? String(localized: "Measuring") : String(localized: "Unavailable") }
        return fuelUsedL.formatted(.number.precision(.fractionLength(2))) + " L"
    }

    var amount: String {
        guard fuelUsedL != nil else { return isRunning ? String(localized: "Pending") : String(localized: "Unavailable") }
        return Formatting.currency(costCAD)
    }

    var reason: String {
        switch outcome {
        case .takeover: String(localized: "Takeover")
        case .expired: String(localized: "Automatic timeout")
        case .stalled: String(localized: "Engine stalled")
        case .stopped: String(localized: "Remote stop")
        case .fault: String(localized: "Safety shutdown")
        case .aborted: String(localized: "Handoff failed")
        case .running, .unknown: String(localized: "Unknown")
        }
    }
}

struct IdleRunButton: View {
    let session: IdleSession
    let now: Date
    @Environment(\.dynamicTypeSize) private var size
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var showingRun = false

    var body: some View {
        let stale = session.isStale(at: now)
        let elapsed = session.elapsed(at: now)
        let title = stale ? String(localized: "Last reading") : String(localized: "Idling")
        let time = String(format: "%dm %02ds", elapsed / 60, elapsed % 60)
        let cost = session.costCAD == nil ? session.amount : String(localized: "\(session.amount) est.")
        let stacked = size >= .accessibility3
        let layout = stacked ? AnyLayout(VStackLayout(alignment: .leading)) : AnyLayout(HStackLayout(spacing: 5))
        Button { showingRun = true } label: {
            layout {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).homeTextSwap(title)
                    Text(time).font(.footnote).homeTextSwap(time)
                }
                if !stacked { Spacer(minLength: 0) }
                VStack(alignment: stacked ? .leading : .trailing, spacing: 2) {
                    Text(cost).homeTextSwap(cost)
                    Text(session.volume).font(.footnote).homeTextSwap(session.volume)
                }
                if !stacked { Image(systemName: "chevron.right").font(.caption2).foregroundStyle(.secondary) }
            }
            .font(.subheadline.weight(.medium))
            .monospacedDigit()
            .animation(.home(reduceMotion: reduceMotion), value: [stale, session.costCAD == nil, session.fuelUsedL == nil])
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(stale ? "Last idling reading" : "Idling")
        .accessibilityValue("\(Formatting.minutes(elapsed / 60)), \(cost), \(session.volume)")
        .accessibilityHint("Opens remote start details")
        .sheet(isPresented: $showingRun) {
            NavigationStack {
                IdleRunDetail(session: session)
                    .toolbar { SheetCloseButton { showingRun = false } }
            }
            .scrollsUnderBar(at: .top)
        }
    }
}

struct IdleRunDetail: View {
    let session: IdleSession
    @Environment(\.vehicleStore.fuel) private var fuel
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @State private var lastReading: IdleSession?

    private var latest: IdleSession {
        if let active = fuel.activeIdleSession, active.id == session.id { return active }
        return fuel.idleSessions.first { $0.id == session.id } ?? lastReading ?? session
    }

    var body: some View {
        let run = latest
        let finalizing = run.isRunning && fuel.activeIdleSession?.id != session.id
        let paused = finalizing || !run.isRunning
        TimelineView(.animation(minimumInterval: 1, paused: paused)) { clock in
            List {
                VStack(spacing: 6) {
                    if run.hasKnownStart {
                        Text(run.start, format: .dateTime.weekday(.wide).month(.wide).day())
                        Text(run.start, style: .time).foregroundStyle(.secondary)
                    } else {
                        Text("Start time unavailable")
                    }
                    Text(run.amount).font(.largeTitle.bold()).homeTextSwap(run.amount).padding(.top, 8)
                    Text("Estimated fuel cost").foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity)
                .listRowBackground(Color.clear)
                Section("Run") {
                    if run.hasKnownStart {
                        LabeledContent("Started") { Text(run.start, style: .time) }
                        if !run.isRunning { LabeledContent("Ended") { Text(run.end, style: .time) } }
                    }
                    LabeledContent(TripsCopy.duration) {
                        DurationText(seconds: paused ? run.duration : TimeInterval(run.elapsed(at: clock.date)))
                    }
                    if run.isRunning {
                        LabeledContent("Status", value: finalizing ? "Waiting for final reading" : run.isStale(at: clock.date) ? "Waiting for update" : "Running")
                        LabeledContent("Last reading") { Text(run.end, style: .time).rollingDigits(run.end) }
                    } else {
                        LabeledContent("Ended by", value: run.reason)
                    }
                }
                Section {
                    LabeledContent(TripsCopy.fuelUsed) { Text(run.volume).homeTextSwap(run.volume) }
                    if let litres = run.fuelUsedL, run.duration > 0 {
                        let rate = litres * 3600 / run.duration
                        LabeledContent("Average rate") {
                            Text(rate.formatted(.number.precision(.fractionLength(2))) + " L/h").rollingDigits(rate, .numericText(value: rate))
                        }
                    }
                    LabeledContent("Average paid", value: Formatting.centsPerLitre(run.averageCentsPerLitre))
                } header: {
                    Text("Fuel")
                } footer: {
                    if run.fuelUsedL == nil {
                        Text("Too few airflow readings to estimate fuel use.")
                    } else if run.costCAD == nil {
                        Text("The average price of fuel in your tank is unavailable.")
                    } else {
                        Text("Estimated from engine airflow and the average price of fuel in your tank.")
                    }
                }
            }
            .monospacedDigit()
            .animation(.sheet(reduceMotion: reduceMotion), value: run.fuelUsedL == nil)
        }
        .onChange(of: fuel.activeIdleSession, initial: true) {
            if let active = fuel.activeIdleSession, active.id == session.id { lastReading = active }
        }
        .navigationTitle("Remote start")
        .navigationBarTitleDisplayMode(.inline)
    }
}
