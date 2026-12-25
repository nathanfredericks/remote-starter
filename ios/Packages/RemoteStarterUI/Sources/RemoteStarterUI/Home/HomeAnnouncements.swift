import RemoteStarterKit
import SwiftUI

extension View {
    /// Tells VoiceOver about results, confirmations, state changes and connection changes as they happen.
    func homeAnnouncements(store: VehicleStore) -> some View {
        modifier(HomeAnnouncements(store: store))
    }
}

private struct HomeAnnouncements: ViewModifier {
    let store: VehicleStore
    /// A state change waits briefly, and is dropped when a failure that comes with it says more.
    @State private var stateTask: Task<Void, Never>?
    /// The command VoiceOver last called done, until it has said something newer about the car.
    @State private var confirmed: VehicleCommand.Kind?

    /// What the screen says about the car. It holds the kind of the block and not its words, which change every second
    /// while a pause counts down.
    private struct CarState: Equatable {
        var title: String
        var block: HomeRow.Kind?
    }

    /// In one value, because one event often changes several of these at once, and is still spoken once.
    private struct News: Equatable {
        /// nil until the first status.
        var car: CarState?
        var feedback: FeedbackEvent?
        var result: CommandFeedback?
        var connection: ConnectionState
    }

    private var news: News {
        News(car: carState, feedback: store.feedback, result: store.lastResult, connection: connection)
    }

    private var carState: CarState? {
        guard store.snapshot != nil else { return nil }
        let home = store.home
        return CarState(title: home.card.title.title, block: home.startBlock?.kind)
    }

    /// Without the time the car was last seen. Every status brings a new one, and the words would be announced each minute.
    private var connection: ConnectionState {
        if case .offline = store.connection { .offline(lastSeen: nil) } else { store.connection }
    }

    func body(content: Content) -> some View {
        content
            .onChange(of: news) { old, new in
                // First, so what says more can drop it.
                if isNews(new.car, after: old.car) { announceState() }
                if new.feedback != old.feedback, case .confirmed(let kind)? = new.feedback?.kind,
                   let text = HomeCopy.announcement(confirmed: kind) {
                    confirmed = kind
                    announce(text, highPriority: false)
                }
                if let result = new.result, result != old.result, let failure = store.home.spokenFailure(now: .now) {
                    // Refusals, faults and timeouts matter, so they interrupt.
                    stateTask?.cancel()
                    confirmed = nil
                    announce(failure, highPriority: true)
                    // It says what is wrong with the relay, so the connection isn't announced on top.
                    if case .relay = result { return }
                }
                // Not that it is being checked, because the result follows within seconds.
                if new.connection != old.connection, new.connection != .loading {
                    let presentation = store.connectionPresentation
                    // A command that failed for want of a connection still has to be sent again once that is back.
                    let failure = new.connection == .connected ? store.home.spokenFailure(now: .now) : nil
                    announce([presentation.label.title, failure].compactMap(\.self).joined(separator: ". "), highPriority: presentation.action != nil)
                }
            }
            .onChange(of: store.disabledHint?.id) { _, id in
                // A tap on a dimmed control says why it can't be used. VoiceOver hears the same words.
                guard id != nil, let hint = store.disabledHint else { return }
                announce(hint.message.title, highPriority: false)
            }
    }

    /// Not for the first value, or for a block that is gone only because the relay's row replaced it. The relay is announced
    /// by itself. The car can still change then, because the event feed may outlive a failed request.
    private func isNews(_ new: CarState?, after old: CarState?) -> Bool {
        guard let old, let new, new != old else { return false }
        return new.title != old.title || !store.connection.isRelayBlocked
    }

    private func announceState() {
        stateTask?.cancel()
        stateTask = Task {
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled else { return }
            let home = store.home
            if let confirmed, home.onlyRepeats(confirmed: confirmed) { return }
            confirmed = nil
            announce(home.spokenState(now: .now), highPriority: false)
        }
    }

    private func announce(_ text: String, highPriority: Bool) {
        var announcement = AttributedString(text)
        announcement.accessibilitySpeechAnnouncementPriority = highPriority ? .high : .default
        AccessibilityNotification.Announcement(announcement).post()
    }
}
