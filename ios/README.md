# iPhone app

The app, its widgets, Lock Screen controls, Live Activity and Siri actions. It needs Xcode 27, the iOS 27 SDK and [XcodeGen](https://github.com/yonaskolb/XcodeGen).

```sh
cd ios
cp Local.example.xcconfig Local.xcconfig   # then edit it
xcodegen generate
open RemoteStarter.xcodeproj
```

`ios/project.yml` is the source of the Xcode project, `Info.plist` and entitlements files. Edit it and run `xcodegen generate` again. To try the app with no relay or car, run it on a simulator with the launch argument `-DebugMock`.

## Screens

| Fuel | Trips |
|---|---|
| <img src="../docs/images/app-fuel.png" alt="The Fuel sheet with the tank level, prices and this month's costs" width="220"> | <img src="../docs/images/app-trips.png" alt="The Trips sheet with distance driven and recent trips between sample places" width="220"> |

## Signing and your own bundle id

Copy `Local.example.xcconfig` to `Local.xcconfig`, which is not committed, and fill in two values: `DEVELOPMENT_TEAM` (your Apple team ID) and `APP_BUNDLE_ID` (your own identifier; the default is `com.example.RemoteStarter`). Set `apns.bundle_id` in the relay's configuration to the same identifier. The widgets' bundle id (`.Widgets` added) and the App Group (`group.` in front) follow from it.

Capabilities on your App ID: Push Notifications (with time-sensitive notifications), App Groups and WeatherKit. The widgets' App ID needs App Groups. The app also uses Live Activities, the remote-notification background mode, Face ID and location "Always". Push and WeatherKit need a paid Apple Developer account.

APNs (Apple Push Notification service): builds are signed for `development`, so set `apns.sandbox` to `true` in the relay.

## Layout

| Path | Contents |
|---|---|
| `App`, `Widgets`, `Shared` | App target, widget extension, code in both |
| `Packages/RemoteStarterKit` | Models, relay client, state, screen logic, wording, mock car. No views |
| `Packages/RemoteStarterUI` | SwiftUI screens, one folder per area |

`Relay/Generated` is written by `scripts/generate-relay-client.sh`. UI rules are in [AGENTS.md](../AGENTS.md).

## Tests

From the repository root, on a Mac with macOS 27:

```sh
swift test --package-path ios/Packages/RemoteStarterKit
```

## Debug launch arguments

Debug builds only, from `App/DebugSetup.swift`. That file's comment lists most accepted values. Fixture names are in `PreviewFixtures.swift`.

`-DebugMaintenance`, `-DebugActivity`, `-DebugFuelLoad`, `-DebugFirmware`, `-DebugNotifications` and `-DebugWalkAway` work only with `-DebugFixture`, `-DebugOpenSheet`, `-DebugOnboardingStep` or `-DebugWeatherDetail`. With `-DebugMock` alone they do nothing.

| Argument | Effect |
|---|---|
| `-DebugMock` | Mock car; onboarding answers are not saved |
| `-DebugSkipOnboarding` | Home on the mock car, this launch only |
| `-DebugResetOnboarding` | Clears the saved setup |
| `-DebugFixture <name>` | Home in a fixed state, for example `checking`, `longAddress`, `runAtLimit` |
| `-DebugOpenSheet <name>` | Opens a sheet: `activity`, `service`, `settings`, `firmware`, `trips`, `fuel`, `lockScreen` and more |
| `-DebugWeatherDetail` | Opens the weather popover |
| `-DebugOnboardingStep <1-6>`, `-DebugOnboardingKey`, `-DebugOnboardingFill` | Onboarding at a step; key already made; fields filled |
| `-DebugConnectionResult <r>` | `ok`, `unreachable`, `unauthorized` or `notFound` |
| `-DebugSettingsBottom`, `-DebugSettingsResetConfirm` | Settings scrolled down, or with the reset prompt |
| `-DebugMaintenance <s>` | `normal`, `dueSoon`, `overdue`, `never`, `odometerUnknown` |
| `-DebugActivity <s>` | `empty` or `long` log |
| `-DebugFuelLoad <s>` | `loading`, `failed`, `opening`, `uncertain` |
| `-DebugFirmware <s>` | An update state such as `uploading`, `updated`, `rolledBack`, `ble` |
| `-DebugLiveActivity <s>` | Starts a real Live Activity: `starting`, `running`, `ended-expired` and more |
| `-DebugPostNotification <k>` | Posts a notification after 5 s, for example `battery`, `stall`, `autoLocked` |
| `-DebugWalkAway <a>` | `remind` or `lock` |
| `-DebugNotifications <s>` | Mock permission: `authorized`, `denied`, `notDetermined` |
| `-DebugLiveWalkingTime` | Real Apple Maps walking time instead of the mock's |
