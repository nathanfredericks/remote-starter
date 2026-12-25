import RemoteStarterKit
import SwiftUI

struct NotificationsPage: View {
    @Bindable var model: OnboardingModel
    let next: () -> Void
    @State private var asked = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                Hero(symbolName: "bell.badge.fill", tint: .accentColor, title: SettingsCopy.notifications, subtitle: OnboardingCopy.notificationsIntro)
                    .padding(.top, 32)
                switch model.notifications {
                case .notDetermined:
                    EmptyView()
                case .authorized:
                    result(OnboardingCopy.notificationsOn, symbol: "checkmark.circle.fill", tint: .green)
                case .denied:
                    result(OnboardingCopy.notificationsOff, symbol: "bell.slash.fill", tint: .secondary)
                }
            }
            .padding(.horizontal, 24)
        }
        .task { await model.refreshNotifications() }
        // Not for the check on opening: after Reset app the answer is already known, and it would slide in every time.
        .animation(asked ? .sheet(reduceMotion: reduceMotion) : nil, value: model.notifications)
        .onChange(of: model.notifications) { _, new in
            switch new {
            case .authorized: announce(OnboardingCopy.notificationsOn.title)
            case .denied: announce(OnboardingCopy.notificationsOff.title)
            case .notDetermined: break
            }
        }
        .bottomBar(
            model.notifications == .notDetermined ? SettingsCopy.allowNotifications : OnboardingCopy.continue,
            action: {
                if model.notifications == .notDetermined {
                    asked = true
                    Task { await model.requestNotifications() }
                } else {
                    next()
                }
            },
            secondary: {
                if model.notifications == .notDetermined {
                    Button(OnboardingCopy.notNow, action: next)
                        .controlSize(.large)
                }
            }
        )
    }

    private func result(_ message: Message, symbol: String, tint: Color) -> some View {
        VStack(spacing: 4) {
            Label { Text(message.title) } icon: { Image(systemName: symbol).foregroundStyle(tint) }
                .font(.headline)
            if let detail = message.detail {
                Text(detail).font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
            }
        }
        .accessibilityElement(children: .combine)
    }
}
