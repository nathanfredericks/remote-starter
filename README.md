# Remote Starter

A do-it-yourself remote starter that you run from your iPhone. A module in the car (an ESP32-S3 microcontroller with a cellular modem and satellite positioning) talks to a relay server that you host. A SwiftUI app talks to the relay and signs each command, and the car verifies the signature before it acts. The app and the relay are generic. The firmware and hardware were designed for a 2009 Ford Focus SE sedan with an automatic transmission.

**This branch is for a module with the Waveshare ESP32-S3-SIM7670G-4G board, version 2.** The [main branch](https://github.com/nathanfredericks/remote-starter) has the guides for the LilyGO T-SIM7080G-S3. The code here runs on both.

## Status and safety

> **The software passes its tests on a computer. It has not been run in a car, and nothing has run on the Waveshare board yet. The cryptography has not been independently reviewed.**
>
> - **Injury and death.** This device cranks an engine with nobody at the controls. A fault or a wiring mistake can injure or kill people.
> - **No hood switch.** The module cannot tell that the hood is open or that someone is working on the engine. Before anyone works on the car, unplug the module's OBD (On-Board Diagnostics) cable.
> - **Fire.** You connect to ignition and battery wiring. Fuse every feed. A short or a poor joint can start a fire.
> - **Carbon monoxide.** Never start the engine by remote in a garage or any enclosed space, even with the door open.
> - **Automatic transmission only.** Never fit this to a manual.
> - **Hidden key.** The design leaves a programmed spare key in a box in the car, and a spare remote in the module. This weakens the immobilizer and can make theft easier.
> - **Warranty, insurance and law.** Fitting it may void your warranty or affect your insurance. Local law may restrict remote starting, idling or changes to a car. Check before you start.
> - **Radio rules.** The module transmits on cellular and Bluetooth. You are responsible for following the radio rules and carrier terms where you live.
> - **No warranty.** You use this at your own risk. See [LICENSE](LICENSE).
> - This project is not affiliated with or endorsed by Ford Motor Company.
>
> Do the steps in [docs/checks.md](docs/checks.md), in order, before you trust it. Do not attempt a real crank until the dry stop tests there pass.

| Home | Lock Screen | Logic board |
|---|---|---|
| <img src="docs/images/app-home.png" alt="The app's Home screen" width="220"> | <img src="docs/images/app-lock-screen.png" alt="Widgets and buttons on the iPhone Lock Screen" width="220"> | <img src="docs/images/logic-board.jpg" alt="The soldered logic board" width="220"> |

## What it does

- Remote start, stop and extend, with a run of 1 to 30 minutes.
- Lock, unlock, trunk and panic, by pressing the buttons of the spare remote.
- Stops a remote run when the brake is pressed, the car moves, the selector reads anything but Park, the engine stalls or fuel is low. Read the limits of these in [docs/architecture.md](docs/architecture.md).
- Shows doors, locks, fuel, battery voltage, coolant and cabin temperature, and where the car is parked.
- Sends alerts, such as low battery, a failed start or the engine warmed up.
- Keeps a log of trips, fill-ups, fuel cost, remote runs and oil changes.
- Reminds you about heat or air conditioning when you park at home, and can remind you or lock the car when you walk away. It locks also when the car can’t tell if it is locked.
- Offers widgets, Lock Screen buttons, a Live Activity during a run, and Siri.
- Takes signed firmware updates over the relay. A Mac tool can also send one over Bluetooth, but only with a command key you hold as a file; the app does not export its own.

## How it fits together

```mermaid
flowchart LR
    app[iPhone app] <-->|HTTPS| relay[Relay server you host]
    relay -->|push notifications| app
    relay <-->|encrypted UDP over cellular| module[Module in the car]
    mac[Mac update tool] -->|Bluetooth, updates only| module
    module <-->|engine bus| car[Car]
    car -->|body bus, listen only| module
    module -->|ignition relays, key bypass box| car
    module -->|button presses| fob[Spare remote]
    fob -->|radio| car
```

The relay speaks plain HTTP. Put TLS (Transport Layer Security) in front of it. The engine and body buses are the car's two CAN (Controller Area Network) buses.

## Repository map

| Path | Contents |
|---|---|
| [crates/firmware-esp32s3](crates/firmware-esp32s3/README.md) | Firmware for the module, for both boards |
| `crates/rstart-core` | Hardware-free logic, including the safety rules |
| `crates/rstart-proto` | Wire format, encryption and command signatures |
| [crates/relay-server](crates/relay-server/API.md) | The relay and its API |
| `crates/rstart-sim` | A simulated car |
| `crates/rstart-ble-ota` | Mac tool for Bluetooth updates |
| [ios](ios/README.md) | iPhone app and widgets |
| `scripts` | Checks, bench console and provisioning |
| `docs` | Build, design and test documents |
| [hardware/enclosure-v2](docs/build.md#8-case) | The printed cases for the module and the cabin sensor: model, checks, drilling template and assembly instructions |

The module's printed case is made for one hand-wired module with the Waveshare board and the space behind the knee plate of a 2009 Focus. It has not been tested in the car. See [docs/build.md](docs/build.md#8-case) for what a case must do.

## Try it without a car

**Host checks.** On a Mac, you need Rust 1.89 or newer with Clippy and rustfmt, and Python 3. This runs the tests, every simulator scenario, the lints and the format check.

```sh
scripts/check.sh host
```

**One simulator scenario.** This runs a cold start with the simulated car and a relay on your computer.

```sh
cargo run -p rstart-sim --bin rstart_sim -- scenario 1
```

**The app with a mock car.** You need a Mac with Xcode, the iOS 27 SDK and [XcodeGen](https://github.com/yonaskolb/XcodeGen).

```sh
cd ios
xcodegen generate
open RemoteStarter.xcodeproj
```

In Xcode, choose Product > Scheme > Edit Scheme > Run > Arguments, add `-DebugMock` to the `RemoteStarter` scheme, then run it on a simulator. See [ios/README.md](ios/README.md).

Never put an image built by `scripts/check.sh` on a module. It trusts a published test key.

## Build one

- [docs/build.md](docs/build.md): parts, wiring and assembly.
- [docs/architecture.md](docs/architecture.md): how the software and the safety rules work.
- [docs/checks.md](docs/checks.md): bench and car tests, with pass values.
- [crates/firmware-esp32s3/PROVISIONING.md](crates/firmware-esp32s3/PROVISIONING.md): keys and flashing.
- [docs/architecture.md](docs/architecture.md#run-a-relay): running the relay.
- [crates/relay-server/API.md](crates/relay-server/API.md): its API.
- [SECURITY.md](SECURITY.md): what protects your car, and what does not.

## Region

Some features assume one part of Canada:

- Fuel prices come from the Nova Scotia regulator, by price zone.
- The climate reminder uses the Environment and Climate Change Canada forecast.
- Amounts are in Canadian dollars.
- The climate reminder's day and time follow Halifax time unless you set `utc_offset_minutes` and `daylight_saving` (North American rules) in the relay's configuration. Dates on the price page are always Halifax time.

The relay's default tank size (`tank_litres`, `gauge_full_litres`) fits the car in [docs/build.md](docs/build.md). For another car, set both.

Elsewhere, set `nserb_url` to an empty string in the relay's configuration to switch off the price download, and `weather_url` for the forecast.

## Licence

[MIT](LICENSE). For data and dependencies from others, see [THIRD-PARTY.md](THIRD-PARTY.md).
