import CoreLocation
import RemoteStarterKit
import MapKit
import SwiftUI

/// The home screen: a full-bleed map with the status card, key fob, rows and slide track stacked over it.
/// It renders `store.home` and sends `store.perform(_:)`, and holds no logic of its own.
/// One view tree for every size. A single `isWide` value, measured from the window, moves the stack
/// into a leading column, so state such as a drag in progress survives resizing.
public struct HomeView: View {
    @Environment(\.vehicleStore) private var store
    @Environment(\.appStateController) private var appState
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.locationAccess) private var locationAccess
    @Environment(\.debugLaunch) private var debugLaunch
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    #if DEBUG
    @Environment(\.scenarioPlayer) private var scenarioPlayer
    #endif
    @AppStorage("homeMapStyle") private var mapStyle: HomeMapStyle = .standard
    @State private var sheet: HomeSheet?
    @State private var cameraPosition = MapCameraPosition.automatic
    /// The layout the camera was last set for.
    @State private var cameraIsWide = false
    @State private var viewport = CGSize(width: 402, height: 874)
    @State private var isWideByWidth = false
    /// The room beside the camera on a landscape phone. The map runs under it and the column starts after it.
    @State private var leadingSafeArea: CGFloat = 0
    /// The measured height of the top controls, so the scrolling stack clears them at any size.
    @State private var topControlsHeight: CGFloat = 52
    /// The heights of the More button and the weather. Beside the map, only these sit over the stack.
    @State private var moreHeight: CGFloat = 44
    @State private var weatherHeight: CGFloat = 0
    /// Counts taps on a dimmed control, for the light warning haptic.
    @State private var explanations = 0

    /// On a landscape phone a little more than half, so a row with Open Settings has as much room for its text as in portrait.
    private var columnWidth: CGFloat { min(440, viewport.width * 0.55) }

    /// Wide by width, or short by height, so a landscape phone keeps the map visible beside the stack.
    private var isWide: Bool {
        isWideByWidth || verticalSizeClass == .compact || isCompact
    }

    private var isCompact: Bool { viewport.height < 500 }

    public init() {}

    public var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { timeline in
            content(home: store.home, now: timeline.date)
        }
        .sheet(item: $sheet) { sheet in
            switch sheet {
            case .activity: ActivityView()
            case .service: ServiceView()
            case .settings: SettingsView(startsOnFirmware: debugLaunch.sheet == .firmware)
            case .trips: TripsView()
            case .fuel: FuelView(debug: debugLaunch.sheet)
            case .fillUpForm(let refuel): FuelView(editing: refuel)
            #if DEBUG
            case .scenarios: DebugScenariosView()
            #endif
            }
        }
        .task { locationAccess?.requestIfNeeded() }
        // DEBUG launch arguments open a sheet straight away, for screenshots.
        .task { if sheet == nil { sheet = HomeSheet(debug: debugLaunch.sheet) } }
        // Edit Fill-Up on a notification. It replaces whatever sheet is open.
        .task(id: appState.fillUpToEdit) {
            guard let refuel = appState.fillUpToEdit else { return }
            appState.fillUpToEdit = nil
            sheet = .fillUpForm(refuel)
        }
        // Start Car on a notification. Face ID needs the app on screen, and the run shows on Home, so any sheet closes.
        .task(id: StartTrigger(asked: appState.startAsked, isActive: scenePhase == .active)) {
            guard scenePhase == .active, appState.takeStart() else { return }
            sheet = nil
            store.startToCharge()
        }
        // The walking time follows the car, the user's permission and the app coming back, at most once a minute.
        .task(id: WalkingTimeTrigger(coordinate: location.fix?.coordinate, isAuthorized: locationAccess?.isAuthorized, isActive: scenePhase == .active)) {
            guard scenePhase == .active else { return }
            await store.refreshWalkingTime()
        }
        .sensoryFeedback(.warning, trigger: explanations)
        .homeHaptics(store: store)
        .homeAnnouncements(store: store)
    }

    // MARK: Layout

    private func content(home: HomePresentation, now: Date) -> some View {
        let layout = AnyLayout(ZStackLayout(alignment: isWide ? .leading : .bottom))
        return layout {
            stackColumn(home: home, now: now)
                .zIndex(1)
            map
        }
        .overlay(alignment: .top) { topControls }
        .onGeometryChange(for: CGSize.self) { $0.size } action: { newSize in
            viewport = newSize
            // Hysteresis, so a window that hovers around the threshold does not flip back and forth.
            isWideByWidth = newSize.width >= (isWideByWidth ? 620 : 660)
        }
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.leading } action: { leadingSafeArea = $0 }
        #if DEBUG
        // No bar at all without a player (a debug build on the real relay), so it takes no space.
        .safeAreaBar(edge: .top) { if scenarioPlayer != nil { ScenarioPlayerBar() } }
        #endif
    }

    private var map: some View {
        HomeMap(
            location: location,
            departure: store.departure,
            style: mapStyle,
            showsUser: locationAccess?.isAuthorized == true,
            position: $cameraPosition
        )
        // In the side column layout the map stays full-bleed and centres the car in what the column leaves free.
        .safeAreaInset(edge: .leading, spacing: 0) { Color.clear.frame(width: isWide ? leadingSafeArea + columnWidth : 0) }
        .overlay {
            // A soft gradient so the glass reads over any map.
            if isWide {
                LinearGradient(colors: [.black.opacity(0.22), .black.opacity(0.06), .clear], startPoint: .leading, endPoint: .trailing)
                    .frame(width: columnWidth * 1.25)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .allowsHitTesting(false)
            } else {
                LinearGradient(colors: [.clear, .black.opacity(0.06), .black.opacity(0.28)], startPoint: .center, endPoint: .bottom)
                    .allowsHitTesting(false)
            }
        }
        .ignoresSafeArea()
        // Follows the place on the map, so a new report of the same place leaves the map where the user put it.
        // It glides from one place to the next. The first place, or losing it, is a jump.
        .onChange(of: spot?.coordinate, initial: true) { old, new in
            showCar(animated: old != nil && new != nil && old != new)
        }
        // After a turn the car is centred again, but not before the map has its new size, because the zoom depends on it.
        .onChange(of: viewport) { if cameraIsWide != isWide { showCar(animated: false) } }
    }

    /// The card and rows scroll when they are taller than the space they have. Otherwise they hug the track and the map stays tappable above them.
    /// The track is below the scroll view, so Start and Stop are always on screen.
    private func stackColumn(home: HomePresentation, now: Date) -> some View {
        VStack(spacing: 0) {
            // Beside the map only More and the weather are over the column. The map controls are over the map.
            StackScroll(reservedTop: isWide ? max(moreHeight, store.weather == nil ? 0 : weatherHeight) + 8 : topControlsHeight, alwaysScrolls: isCompact) {
                HomeStack(home: home, now: now, feedback: store.feedback, perform: perform, isCompact: isCompact)
            }
            SlideTrack(track: home.track, now: now, feedback: store.feedback, perform: perform)
                .padding(.horizontal, 16)
                // On a landscape phone the room for the home indicator is gap enough.
                .padding(.bottom, verticalSizeClass == .compact ? 0 : 8)
        }
        .frame(width: isWide ? columnWidth : nil)
    }

    // MARK: Top controls

    /// More on the leading edge, the weather in the middle and the map controls on the trailing edge.
    /// Laid out in the safe area, so it never sits under the status bar.
    private var topControls: some View {
        GlassEffectContainer(spacing: 16) {
            ZStack(alignment: .top) {
                HStack(alignment: .top) {
                    HomeMoreMenu(weather: store.weather) { sheet = $0 }
                        // The icon buttons stay a fixed size, like the system's own map controls. The weather text does not.
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { moreHeight = $0 }
                    Spacer()
                    MapControls(style: $mapStyle, canShowCar: spot != nil, showCar: { showCar() })
                        .dynamicTypeSize(...DynamicTypeSize.xxxLarge)
                }
                if let weather = store.weather {
                    WeatherPill(weather: weather, cabin: store.snapshot?.cabin)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { weatherHeight = $0 }
                }
            }
            // The weather often arrives after the map.
            .animation(.home(reduceMotion: reduceMotion), value: store.weather != nil)
        }
        .padding(.horizontal, 16)
        .padding(.top, 8)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { topControlsHeight = $0 }
        // The top controls come first in the VoiceOver order, before the stack.
        .accessibilityElement(children: .contain)
        .accessibilitySortPriority(10)
    }

    // MARK: Actions

    private var location: LocationReport { store.snapshot?.location ?? .unknown }

    private var spot: MapSpot? { MapSpot.make(location, store.departure) }

    private func perform(_ action: HomeAction) {
        if case .explainDisabled = action { explanations += 1 }
        guard action.isHandledByView else {
            store.perform(action)
            return
        }
        switch action {
        case .openDirections: openDirections()
        case .openSettings:
            // The row of a command that failed for want of a signing key has no Dismiss of its own. Any other failure stays,
            // because its row comes back with its own button once the relay does.
            if store.lastResult == .relay(.noSigningKey) { store.dismissResult() }
            sheet = .settings
        default: break
        }
    }

    private func showCar(animated: Bool = true) {
        cameraIsWide = isWide
        let position = HomeMap.camera(spot, shiftsUp: !isWide)
        withAnimation(animated && !reduceMotion ? .smooth : nil) { cameraPosition = position }
    }

    private func openDirections() {
        guard let fix = location.fix else { return }
        let item = MKMapItem(location: CLLocation(latitude: fix.coordinate.latitude, longitude: fix.coordinate.longitude), address: nil)
        item.name = store.address ?? LocationCopy.marker
        item.openInMaps(launchOptions: [MKLaunchOptionsDirectionsModeKey: MKLaunchOptionsDirectionsModeWalking])
    }
}

/// A start asked for on a notification waits until the app is on screen.
private struct StartTrigger: Equatable {
    var asked: Date?
    var isActive: Bool
}

/// What the walking time depends on. Changing any of it asks again.
private struct WalkingTimeTrigger: Equatable {
    var coordinate: Coordinate?
    var isAuthorized: Bool?
    var isActive: Bool
}

/// Hugs the bottom of its space, and scrolls only when the content is taller than the space.
/// `ViewThatFits` picks the plain stack when it fits and the scroll view when it does not, so no height is
/// measured and fed back: a row appearing or leaving is laid out in one pass, inside its own animation.
private struct StackScroll<Content: View>: View {
    /// Room kept free at the top for the controls, used only when the stack has to scroll.
    let reservedTop: CGFloat
    /// In a short window one more row decides whether the stack fits. Always scrolling there keeps the same views when a row comes or goes.
    /// A swap would lose the row's transition.
    let alwaysScrolls: Bool
    @ViewBuilder let content: Content
    /// As much as the content goes on past the top and the bottom edge, up to 24 points.
    @State private var fade = EdgeInsets()

    var body: some View {
        ViewThatFits(in: .vertical) {
            if !alwaysScrolls { padded }
            ScrollView {
                padded
                    .onGeometryChange(for: EdgeInsets.self) { proxy in
                        guard let visible = proxy.bounds(of: .scrollView) else { return EdgeInsets() }
                        return EdgeInsets(
                            top: min(max(visible.minY, 0), 24), leading: 0,
                            bottom: min(max(proxy.size.height - visible.maxY, 0), 24), trailing: 0
                        )
                    } action: { fade = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            .mask { edgeFade }
        }
        .padding(.top, reservedTop)
        .frame(maxHeight: .infinity, alignment: .bottom)
    }

    private var padded: some View {
        content
            .padding(.horizontal, 16)
            .padding(.top, 8)
    }

    /// What goes on past the More button and the track fades out there instead of ending in a hard line.
    /// A mask, because the system's edge effect needs a bar over the content, and here the controls sit outside the scroll view.
    private var edgeFade: some View {
        VStack(spacing: 0) {
            LinearGradient(colors: [.clear, .black], startPoint: .top, endPoint: .bottom)
                .frame(height: fade.top)
            Color.black
            LinearGradient(colors: [.black, .clear], startPoint: .top, endPoint: .bottom)
                .frame(height: fade.bottom)
        }
    }
}
