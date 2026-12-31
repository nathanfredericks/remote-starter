# Instructions for coding agents

Remote Starter is a do-it-yourself remote starter: car module firmware (Rust, ESP32-S3, for two boards), a relay server (Rust) and an iPhone app (SwiftUI). A mistake here can crank an engine, unlock a car or drain a battery. The software passes its tests on a computer. It has not been run in a car, and its cryptography has not been independently reviewed. Say so when it matters. Do not claim more.

The app and the relay are generic, apart from the regional features listed in [README.md](README.md). The firmware and hardware are for a 2009 Ford Focus SE sedan, automatic. CAN (car data bus) IDs, values, pins and timings are specific to that car. The firmware runs on the LilyGO T-SIM7080G-S3 (the default build) and the Waveshare ESP32-S3-SIM7670G-4G, version 2. On this branch `docs/`, the pictures and the case guide describe the Waveshare board. The [main branch](https://github.com/nathanfredericks/remote-starter) has them for the LilyGO. To port, follow [docs/architecture.md](docs/architecture.md#port-it-to-another-car).

## Map

| Path | Contents |
|---|---|
| `crates/rstart-core` | Hardware-free logic, `no_std`, including the module's main loop and the safety rules |
| `crates/rstart-proto` | Wire format, encrypted session, command signatures |
| `crates/firmware-esp32s3` | Drivers and boot, one file per board in `src/boards`. Outside the Cargo workspace. See its [README](crates/firmware-esp32s3/README.md) |
| `crates/relay-server` | Relay. [API.md](crates/relay-server/API.md), `openapi.json` |
| `crates/rstart-sim` | Simulated car against a real relay on localhost |
| `crates/rstart-ble-ota` | Mac tool for Bluetooth updates |
| `ios` | App, widgets and two Swift packages. See [ios/README.md](ios/README.md) |
| `scripts` | Checks, bench console, client generator, provisioning |
| `hardware/enclosure-v2` | Printed case in CadQuery. Positions in `layout.py`, parts in `concept.py`, the cabin sensor's case in `sensor_case.py`, fit and strength in `checks.py`, print files in `plates.py` |
| `docs` | [build.md](docs/build.md), [architecture.md](docs/architecture.md), [checks.md](docs/checks.md) |

## Commands

Run from the repository root.

| When you changed | Run |
|---|---|
| Any Rust | `scripts/check.sh host` (tests, simulator scenarios, lints, format) |
| Firmware, `rstart-core` or `rstart-proto` | Also `scripts/check.sh firmware` (type-checks the builds of both boards, the stop tests only for the LilyGO; needs the `esp` toolchain) |
| Anything that may grow the firmware | Also `scripts/check.sh image` (both boards: fits the update slot, names the right board; needs the `esp` toolchain and `espflash`) |
| A modem or expander driver | `cargo test --manifest-path crates/firmware-esp32s3/tests/modem-host/Cargo.toml`, or `expander-host` in its place |
| `scripts/bench.py` | `python3 -m unittest discover --start-directory scripts` |
| Dependencies | `scripts/check.sh audit` (needs `cargo-audit`) |
| Build an image | In `crates/firmware-esp32s3`: `cargo +esp build --release` for the LilyGO, `cargo +esp waveshare` for the Waveshare. Add `--features bench` and the like to either |
| One simulator scenario | `cargo run -p rstart-sim --bin rstart_sim -- scenario 1` |
| Command bytes, on purpose | `UPDATE_GOLDEN=1 cargo test -p relay-server --test command_wire` |
| Relay API | `UPDATE_OPENAPI=1 cargo test -p relay-server --test openapi`, then `scripts/generate-relay-client.sh` |
| Check the Swift client is current | `scripts/generate-relay-client.sh --check` |
| Swift package code | `swift test --package-path ios/Packages/RemoteStarterKit` |
| App, widgets or `ios/project.yml` | `(cd ios && xcodegen generate)`, then `xcodebuild -project ios/RemoteStarter.xcodeproj -scheme RemoteStarter -destination 'generic/platform=iOS Simulator' build` |

If `macq` is installed, `cargo`, `swift` and `xcodebuild` wait in one build queue shared by every project on the machine. Call them by their plain names, treat waiting as normal, and don't start a second copy. For a simulator, use `macq sim use iphone`, which prints the UDID of the shared one. Run the narrowest check in the table while you work, and `scripts/check.sh` once at the end.

`scripts/check.sh` with no argument runs `host`, `firmware`, `image` and `audit`. Its images trust a published test key. Never flash one.

A `cfg` for the board belongs only in `src/boards/mod.rs`. Shared code uses the names that every board file provides. The case in `hardware/enclosure-v2` is for the Waveshare board. The LilyGO case is on the main branch.

## Safety rules

- S1. KILL is asserted before anything else can energise an output at boot.
- S2. The safety tick (5 ms) runs whenever the module is awake, also while the main loop waits for the modem, flash or the network. It may rest for at most 5 s at a time, only while the car is parked, every output is off, KILL holds the expander in reset, and no command, fob press, update or Bluetooth window is in progress. A separate watchdog restarts the module if a rest does not end. No output comes on before the tick, the expander and fresh inputs are back.
- S3. Nothing writes or erases flash while an output is on or a fob press is queued.
- S4. The command counter is saved before a start is acted on. A command can never run twice.
- S5. At most one fob output is on, never together with START, with a gap after each press.
- S6. The brake ends every session at once. START needs a fresh RPM of 0 and a fresh speed of 0.
- S7. Unknown is unsafe: a stale or missing reading never permits anything.
- S8. An alert, trip or fill-up is acknowledged only after it is stored durably, and is removed on the car only after that acknowledgement.

A change near these needs its test. Where each rule is enforced, and where it is narrower than its words, is in [docs/architecture.md](docs/architecture.md#safety-rules). If a change would weaken a rule, stop and ask.

## Never

- Flash a board, erase its flash or burn eFuses (one-time fuses) unless the user asks for that action.
- Flash one board's image or backup on the other board, or give an image a version number that the other board has used. A module refuses the other board's over-the-air update, but flashing over USB checks nothing, and no code checks the numbers.
- Run anything against a real car, a module fitted to one, or a live relay.
- Commit keys, tokens, `.env` files, `relay.json`, relay data, vehicle identification numbers, logs, locations or real host names. Use `relay.example.com` in examples.
- Edit generated files by hand: `ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/Relay/Generated/*.swift`, `crates/relay-server/openapi.json`, `command_wire.json`, `ns-price-zones-display.geojson` (`scripts/make-zone-display.sh`), and the Xcode project, `Info.plist` and entitlements files that XcodeGen writes from `ios/project.yml`.
- Reuse a reserved protocol tag or number, or break loading of data already stored by the car or the relay.

## Conventions

- Keep code simple and readable. Delete before you add.
- Comments describe the code as it is. No history, dates or change notes.
- Edit `Localizable.xcstrings` by hand. There is no generator.
- In the app UI, never join values with a middle dot, bullet, slash or pipe. Use layout.
- Every number that can change on screen animates, ticking clocks too (`rollingDigits`). Reduce Motion makes it instant.

## Change together

| Thing | Both sides |
|---|---|
| `rstart.action.*` and `rstart.category.*` notification ids, and wording | `NotificationContentBuilder.swift` and relay `notification_copy.rs`, `notify.rs` |
| Command bytes | `rstart-proto` (`auth.rs`, `wire.rs`) and `CommandEncoding.swift` |
| Fixtures in `crates/relay-server/tests/fixtures` (`command_wire`, `alert_notifications`, `live_activity`) | Read by both relay and Swift tests. Run both |
| Pins | `src/boards/*.rs`, the pin table and wiring in `docs/build.md`, and the pictures in `docs/images`. Start no row in `docs/build.md` with `\| GP` except those of the expander table: a test reads them |
| Relay API | `src/api/`, `openapi.json`, then the generated Swift client |

More pairs (limits, thresholds, enum names) are in [docs/architecture.md](docs/architecture.md#rules-that-exist-in-two-places). The steps to add a command, packet or alert are under "Add things" there.

Deploy order: the relay first, then the firmware that expects new answers from it. The new relay must still work with the older firmware.

## Dropped features

Do not propose these again:

- Rear defrost, heated mirrors or seats, hood switch, garage mode, tire pressure, cabin humidity.
- Cancel and timeout controls, hold to start (the control is slide to start), crank retry.
- Engine code screens, live drive map, live tracking, faster updates while the app is open, trip-summary notification.
- External GNSS (satellite positioning) receiver, immobiliser emulation, alarm disarm output, anti-grind relay, key sense.
- CAN commands for lock, unlock or trunk, a panic "off" command or state, a brake-press gesture for the Bluetooth window.
- Movement alert (its number, 6, stays reserved), four-way flashers.

## Definition of done

- The commands above for your change pass. Report any you could not run.
- A change near S1 to S8 has a test that fails without it.
- Paired files, generated files and affected docs are updated.
- Nothing private is in the diff.
- You state what is still untested on hardware.
