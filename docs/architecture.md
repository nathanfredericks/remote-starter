# How the system works

This page is for anyone who changes, reviews or ports Remote Starter. A mistake here can crank an engine, unlock a car or drain a battery. The software passes its tests on a computer. It has **not** been run in a car, and the cryptography has not been independently reviewed. The code is the authority.

The firmware runs on two boards: the Waveshare ESP32-S3-SIM7670G-4G, version 2, and the LilyGO T-SIM7080G-S3. This branch describes the Waveshare board, which has not been tried yet. The build guide for the LilyGO is [on the main branch](https://github.com/nathanfredericks/remote-starter/blob/main/docs/build.md). What differs is under [Boards](#boards).

See also [build.md](build.md), [checks.md](checks.md) and [SECURITY.md](../SECURITY.md).

Abbreviations: CAN (Controller Area Network, the car's data bus), HS-CAN and MS-CAN (its fast engine bus and slower body bus), OBD (On-Board Diagnostics), APNs (Apple Push Notification service), BLE (Bluetooth Low Energy), LTE (cellular; Cat 1 on the Waveshare board, the low-power LTE-M on the LilyGO), GNSS (satellite positioning), RPM (engine revolutions per minute).

Paths below: `core/` is `crates/rstart-core/src/`, `proto/` is `crates/rstart-proto/src/`, `relay/` is `crates/relay-server/src/`, `fw/` is `crates/firmware-esp32s3/src/`, `kit/` is `ios/Packages/RemoteStarterKit/Sources/RemoteStarterKit/`.

## Parts and links

```mermaid
flowchart LR
  App["iPhone app, widgets, Siri"] <-->|"HTTP and WebSocket, TLS proxy"| Relay["Relay server"]
  Relay -->|"APNs"| App
  Relay -->|"HTTPS"| Public["Fuel price page, weather forecast"]
  Module["Module: ESP32-S3 and SIM7670G"] <-->|"UDP, encrypted, over LTE"| Relay
  Mac["Mac update tool"] <-->|"BLE, updates only"| Module
  Module <-->|"HS-CAN: OBD requests"| Car["Car"]
  Car -->|"MS-CAN: listen only"| Module
  Module -->|"relays and spare key fob"| Car
  Car -->|"wires: brake, START, battery"| Module
```

| Part | What it is |
|---|---|
| `crates/firmware-esp32s3` | Embassy firmware: drivers and boot. Built with `cargo +esp`, outside the workspace |
| `crates/rstart-core` | Hardware-free `no_std` logic, including the module's main loop |
| `crates/rstart-proto` | Wire format, encrypted session, command signatures, BLE fragments |
| `crates/relay-server` | Tokio relay. It is sized for one owner, one car and one process |
| `crates/rstart-sim` | Simulated car running the same main loop against a real relay on localhost |
| `crates/rstart-ble-ota` | Mac tool for BLE updates |
| [`ios/`](../ios/README.md) | SwiftUI app, widgets, controls, Live Activity, Siri |

Outputs go through an MCP23017 port expander over I2C: relays M (master), RUN, ACC, START and the immobilizer bypass, four buttons of a spare key fob, and the cabin sensor supply. See [the wiring drawing](images/wiring.svg). A Wi-Fi uplink exists only in development builds (`wifi-dev` feature), and is on only while parked ([when](../crates/firmware-esp32s3/README.md#wi-fi-development-build)).

### Boards

One Cargo feature picks the board: `board-lilygo` (the default) or `board-waveshare`. Each has one file in `fw/boards/`, with its pins, console, modem, modem supply and cabin input. Only `fw/boards/mod.rs` asks which board it is. All safety rules, the main loop and the protocol are the same code.

| | Waveshare ESP32-S3-SIM7670G-4G, version 2 | LilyGO T-SIM7080G-S3 |
|---|---|---|
| Build | `cargo +esp waveshare` | `cargo +esp build --release` |
| KILL, heartbeat | GPIO 4, GPIO 6 | GPIO 48, GPIO 21 |
| Other pins | [build.md](build.md#pins) | [build.md on main](https://github.com/nathanfredericks/remote-starter/blob/main/docs/build.md) |
| Modem | SIM7670G, LTE Cat 1 (`fw/sim7670g.rs`) | SIM7080G, LTE-M (`fw/sim7080g.rs`) |
| Modem supply | GPIO 21, high is on. Off for 20 s before a start. **Any reset of the ESP32 cuts it** | A power chip (AXP2101), which keeps it on through a reset |
| GNSS and LTE | LTE stays up during a search, which lasts at least 60 s (90 s without a session) | They share one radio. Data waits during a search |
| I2C pull-ups of the expander | Two resistors on the logic board | On the board |
| Cabin sensor | ADC1, works with Wi-Fi too | ADC2, not read in a Wi-Fi build |
| Console | Serial chip, 921600 baud. Printing holds up the safety tick, and a slower console would hold it up too long | The ESP32's own USB, any speed |
| Updates signed with | `RSTART-OTA-W1` | `RSTART-OTA-V1` |
| [Rest while parked](#rest-while-parked) | Written for this board (`CAN_REST`), but switched off (`PARKED_REST`) until its bench checks pass | None |
| GPS antenna supply | GPIO 2, on only during a search, once the [antenna wire](build.md#optional-antenna-wire-on-io2) is fitted. Without it the board feeds the antenna all the time | On only during a search |

The first boot line names the build and the board: `RSTART-BUILD:car, RSTART-BOARD:waveshare`. The Waveshare build switches the modem on only if the chip reports 8 MB of PSRAM, because version 1 of that board has its supply switch on another pin.

### Car to relay session

The scheme is modelled on Noise IK (X25519, BLAKE2s, XChaCha20-Poly1305). It is not Noise itself. The car starts the session, on UDP port 4141 by default.

| Item | Value |
|---|---|
| Protocol | Magic `0xF1`, version 3. Do not change the version 3 bytes |
| Replay and rekey | 64-packet sliding window. New keys after 24 h |
| Relay sessions | Up to 4 per car. A handshake alone replaces nothing: the car's next frame decides |
| Replayed handshake | The relay saves the ephemeral key of every handshake it accepts and never accepts one twice, also after a restart |
| Handshake flood | Handshakes are checked one at a time, apart from the frames of connected cars. At most 64 wait; the rest are dropped, and the car tries again |
| Keepalive | 180 s parked, at most 60 s when active, at least 600 s over the data cap, at most 20 s while a new image is unconfirmed. The battery changes nothing |
| Keepalive repeat | Once, 15 s after one that the relay did not answer. Not over the data cap |
| Dead session | 2 keepalives unanswered, 15 s after the second, an overdue acknowledgement, or 8 failed receives. After a relay restart the car is back within one keepalive interval and about 60 s |
| Reconnect waits | 30 s, 2 min, 10 min, then 2 and 30 min in turns |
| Online in the app | A datagram within 1300 s |
| Data budget per 30 days | Over 40 MB optional telemetry stops. Over 50 MB trips, finished runs and updates stop too. Alerts, commands and the news that the car [sleeps or is awake again](#battery) still go |

The car gets time from the relay (`TimeSync`), from GNSS and, after a deep sleep, from the value saved before it and the length of the sleep.

## Modules

| `core/` | Job |
|---|---|
| `ignition.rs` | Start sequence, takeover, stop, faults, fob presses |
| `hal.rs`, `config.rs` | Driver traits and output rules. All tunable numbers and CAN IDs |
| `can.rs`, `inputs.rs` | CAN decoding, OBD polling, CAN power. Brake, START wire and battery inputs |
| `drive.rs`, `trip.rs`, `idle.rs`, `idle_queue.rs` | Key drives, trips and fill-ups, remote run accounting |
| `power_gps.rs`, `ntc.rs`, `vbat_cal.rs`, `clock.rs` | Battery levels, reminder and parked GNSS, cabin temperature, voltage calibration, time |
| `net.rs`, `session.rs`, `link.rs`, `parked_radio.rs` | Command checks, data budget, session health, link choice, when Wi-Fi is on |
| `live_status.rs`, `snapshot.rs`, `uplink.rs`, `offline_log.rs` | Status pushes, and the flash log with its sender |
| `storage.rs`, `restarts.rs` | Saved state. Crash counting, reduced mode, and whether a rest failed |
| `ota.rs`, `ble_ota.rs`, `ble_window.rs` | Signed updates, BLE update session and window |
| `stop_test.rs`, `testing.rs` | Stop-path tests of test builds, test fakes |

| `core/control/` | Job |
|---|---|
| `mod.rs`, `board.rs`, `boot.rs` | Main loop (`Controller::pass`), driver trait, boot |
| `car.rs`, `ticking.rs` | Outputs, safety tick, `FlashPermit` |
| `commands.rs`, `saves.rs`, `journal.rs` | Signed commands, stored data, unacknowledged alerts |
| `relay_link.rs`, `sending.rs`, `updates.rs` | Modem session, unprompted sends, updates |
| `rest.rs` | Whether a parked module may rest, and for how long |
| `power.rs`, `place.rs`, `bench.rs` | Deep sleep and restart, parked place, bench console |

| `relay/` | Job |
|---|---|
| `relay.rs`, `state.rs`, `effect.rs`, `link.rs` | UDP loop, state changes, effects, sessions |
| `commands.rs`, `cars.rs`, `clock.rs` | Command delivery, cars, time |
| `alerts.rs`, `device_log.rs`, `trips.rs`, `refuels.rs`, `runs.rs`, `parks.rs` | Stored events |
| `fuel.rs`, `inventory.rs`, `records.rs` | Tank contents and value, record types |
| `prices.rs`, `zones.rs`, `weather.rs`, `climate.rs`, `tasks.rs`, `local_time.rs` | Regional data and reminders |
| `apns.rs`, `notify.rs`, `notification_copy.rs`, `push_tokens.rs`, `run_activity.rs`, `lock_screen.rs`, `glance_push.rs` | Push, Live Activity, widgets |
| `api/`, `settings.rs`, `requests.rs`, `ota.rs`, `store.rs`, `config.rs` | HTTP API, edits, update images, storage, configuration |

The app's package `RemoteStarterKit` holds models, relay client, state and screen logic. `RemoteStarterUI` holds the screens. See [ios/README.md](../ios/README.md).

## Safety rules

| Rule | Enforced by |
|---|---|
| S1. KILL (the line that holds the expander in reset) is asserted before anything can energise an output at boot | `KillPin::at_boot` (`fw/failsafe.rs`). The heartbeat and expander drivers require a `KillPin`. The same on both boards. No test, held by types only, and no test checks the pin numbers in `fw/boards/` |
| S2. The 5 ms safety tick runs whenever the module is awake, also while the main loop waits for modem, flash or network. It may rest for at most 5 s at a time while parked, with every output off, KILL held and nothing in progress. A separate watchdog ends a rest that does not end. No output comes on before the tick, the expander and fresh inputs are back | Awake: `Car::guard` and `wait_ticking` (`core/control/car.rs`, `ticking.rs`), also while the modem stops before a restart. On the Waveshare the console runs at 921600 baud for this (no test). Rest: `Controller::may_rest` and `REST_MAX_MS` (`core/control/rest.rs`), `Car::may_rest`, `Car::outputs_ready` (`car.rs`), and `Sleeper` with the RTC watchdog (`fw/rest.rs`, no test on a computer) |
| S3. Nothing writes or erases flash while an output is on or a fob press is queued | `FlashPermit`, `outputs_busy` (`core/control/car.rs`). Before a restart it is asked again after the modem has stopped (`core/control/power.rs`) |
| S4. The command counter is saved before a start is acted on. A command never runs twice | A `Counter` comes only from `Saves::keep_counter` and a start needs one. A higher counter and a single-use nonce are required (`core/net.rs`) |
| S5. At most one fob output is on, never with START, with a gap after each press | `OutputMask::validate_invariants` (`core/hal.rs`), which `fw/mcp23017.rs` asks before every write. Gap kept in `core/ignition.rs` |
| S6. The brake ends every session at once. START needs a fresh RPM of 0 and a fresh speed of 0 | `IgnitionSupervisor::step` (`core/ignition.rs`), and the brake read during the self-test |
| S7. Unknown is unsafe: a stale or missing reading never permits anything | `Option` readings, `can.expire_stale`, inputs start as "brake pressed" |
| S8. An alert, trip or fill-up is acknowledged only after it is stored durably, and removed from the car only after that | The relay's `Answer` needs a `Saved` record (`relay/effect.rs`). The car removes only on acknowledgement |

### Where a rule is narrower than its words

Know these before you rely on a rule.

| Rule | Limit |
|---|---|
| S2 | During a rest a brake tap can go unseen. It only leaves a remembered lock press standing |
| S2 | No full tick runs during the session self-test (seconds), only the brake is read. A signature check holds the CPU, with a tick before and after. Flash writes stop the CPU, hence S3. In a `wifi-dev` build, starting and stopping the Wi-Fi radio hold it too, for a time not yet measured, so both wait until every output is off (`RelayLink::set_wifi`). A join can come with an output on: `build.rs` makes the network's key, so that the module need not compute it then |
| S6 | **A broken or unplugged brake wire reads as released.** The pedal counts as pressed only at 250 mV or more on the pin, filtered for 20 ms |
| S6, S7 | **START does not need a fresh Park reading.** An unknown gear (no frame for 1 s) neither refuses the start nor holds back START. Only a fresh reading other than Park is a KILL |
| S7 | A start is accepted when the engine bus is silent and nothing was read. RPM 0 and speed 0 are required only before START |
| S7 | The fuel check uses the last known level, however old |
| S6 | A listen-only build (`RSTART_HS_CAN_LISTEN_ONLY`) never knows the speed, so START never comes on |
| S8 | With no usable offline log (reduced mode, or it failed to open) an alert is sent once and can be lost. A full alert log drops new alerts. A full trip queue (31) drops the oldest. Telemetry batches are acknowledged without being stored |

### Stop hardware

| Path | Behaviour |
|---|---|
| Heartbeat | A 20 Hz software toggle holds the expander out of reset. It stops if the main loop does not report for 500 ms. The reset line then falls within about 0.6 to 3.1 s ([drawing](images/power-heartbeat.svg)). While the module rests, and between two rests, the heartbeat is stopped and KILL is held low |
| KILL | A pin that pulls the expander reset low. Never driven high |
| Watchdog | 15 s. It has no clock in a sleep, so the RTC watchdog guards each [rest](#rest-while-parked) |
| Read-back | A failed or wrong output write, a reset expander, or an output pin turned into an input ends the session (`ExpanderBusFault`) |

## One remote start

```mermaid
sequenceDiagram
  participant A as App
  participant R as Relay
  participant M as Module
  participant C as Car
  A->>R: POST challenge
  R->>M: ChallengeReq
  M->>R: ChallengeResp (16-byte nonce)
  R->>A: request id and nonce
  A->>A: Ed25519 signature
  A->>R: POST command (signed bytes)
  R->>M: CommandExec (up to 4 sends)
  M->>M: check nonce, signature, counter
  M->>M: save counter to flash, check interlocks
  M->>R: CommandResult (Confirmed, snapshot)
  R->>A: outcome and snapshot
  M->>M: self-test of heartbeat stop and KILL
  M->>C: listen 3 s, then M on and listen
  M->>C: bypass on, 2 s later RUN on
  C->>M: RPM 0 and speed 0, both fresh
  M->>C: START
  C->>M: START wire high
  M->>C: START off after 0.5 s (pulse mode)
  C->>M: RPM above 400
  M->>C: ACC on after 2 s, bypass off after 3 s
  M->>R: TelemetryPush with run state
  R->>A: WebSocket event and Live Activity push
```

`Confirmed` means the sequence has begun, not that the engine runs.

### Refusal

The module refuses a start in this order (`check_start`): `InvalidArgument` (run outside 60 to 1800 s), `FaultLatched`, `CooldownActive`, `AlreadyDriving` (key drive), `AlreadyRemoteRunning`, `AlreadyDriving` (RPM above 400), `CarAwake` (HS-CAN frame in the last 3 s), `LowBatteryLockout`, `FuelUnknown`, `LowFuelLockout` (below 10 %), `BrakePressed`. Gear and START wire are not checked here. Reduced mode answers `FaultLatched` first.

### Sequence

| State | What happens | Time |
|---|---|---|
| `SelfTest` | Heartbeat stop and KILL must each reset the expander. Waits for queued fob presses | Heartbeat stop within 5 s |
| `AwakeCheck` | M off. An HS-CAN frame or a high START wire abandons the start (`StartAbandonedCarAwake`, no latch, no cooldown) | 3 s |
| `MasterCheck` | M on. The expander must answer within 0.5 s. A frame abandons | 3 s |
| `Bypass` | Bypass on. A frame abandons | 2 s |
| `WakeWait` | RUN on. Needs RPM 0, speed 0 and no fob press. RPM above 0 is a takeover. No reply is `CanBusFault` | 0.5 to 10 s |
| `Cranking` | START. Pulse mode (default) releases after 0.5 s, hold mode waits for the engine. The START wire must read high within 50 to 150 ms | Cap 5 s, never over 10 s |
| `PostCrank` | ACC on after 2 s, bypass off after 3 s. The run timer starts when the engine catches | 3 s |
| `RemoteRunning` | Watches stall, brake, speed, gear, fuel and timer | 1 to 30 min, default 15 |

Running means RPM above 400. With no RPM reply while cranking, a battery at 13.2 V or more for 2 s after START also counts. Pulse or hold and the crank cap are not yet confirmed on a car.

There is one crank attempt per command and no retry. A failed attempt KILLs, then a 60 s cooldown follows. If the engine runs anyway, the state becomes a key drive.

### Stop and takeover

| Cause | Result |
|---|---|
| Stop command | KILL. Refused while driving on the key |
| Run timer | KILL, `RemoteStartExpired` |
| RPM below 300 for 1 s, or no RPM and battery below charging for 10 s | KILL, `MidRunStall` |
| No RPM reply for 10 s, 10 min or more after engine start | KILL, `RemoteStartExpired` |
| Fuel below 10 % | KILL, `LowFuelCutoff` |
| Output write failed or expander reset | KILL, `ExpanderBusFault`, cooldown |
| Brake, road speed above 0, fresh gear other than Park, or START wire that fell and rose again | KILL (takeover) |

Extend adds time, but the total from engine start stays within 30 min.

After a KILL the engine is watched for 3 s. If it still runs, the state becomes a key drive, and after a stop or fault `EngineStillRunning` is raised. A takeover never latches a fault; if the engine stops, `UnauthorizedBrakeAbort` is raised. After a takeover of a running engine, if nothing shows the engine is off, the watch lasts up to 10 s and then counts it as a key drive. There is no key sense.

### Latched faults

Only four faults latch: `FailSafeSelfTestFailed` (a self-test step failed), `StartStuck` (START wire high with our output off without having fallen, or high over 15 s before a start), `StartSenseFault` (START wire not high during our request) and `BrakeSenseFault` (two stops in a row on key drives, from 20 km/h or more, with no brake press). A latched fault survives a reboot and sets `needs_repair`. Only `clear` on the bench console of a bench build removes it (`python3 scripts/bench.py clear`). Find the cause first.

### Crash, reduced mode and bad storage

- A panic, exception or stack overflow KILLs first, then restarts.
- The third crash in a row enters reduced mode: no outputs (start, lock, unlock, trunk and panic answer `FaultLatched`), CAN, GNSS and offline log off, and no rests. Link and updates work. A run of 10 min clears the count. A power cycle or a restart after 1 h leaves the mode.
- If the store (`sec_store`) cannot be read at boot, it is not erased, because the counter would return to 0. Every command except `Stop` is refused.

### Battery

| Resting voltage | After | Effect |
|---|---|---|
| Below 12.40 V in the cold, 12.25 V when mild | Each full 24 h of rest | Reminder to charge. Nothing slows down |
| Below 12.20 V | 4 h | One last notice. 1 h later the module switches off (deep sleep) |
| Below 11.85 V | 30 min | No starts (`LowBatteryLockout`), saved in flash. One alert |
| 12.40 V or more, or a key drive | | The lockout clears. A key drive clears it at any voltage |

- The levels are the same all year and on both boards. The level is the highest reading of each 30 s. Readings from the first 30 ms after a [rest](#rest-while-parked) do not count. No level means anything until the voltage reading is [calibrated](checks.md#8-values-still-unproven).
- **Cold** means that the cabin sensor read -5 °C or less in those 24 h, or that no reading is known.
- A run or a drive begins the 24 h again. A failed start does too, but it does not bring a second reminder. No reminder comes during a lockout or after the last notice.
- Keepalives and CAN listens go on at every level until the deep sleep.
- A start is also refused when the last 30 s level is below 11.85 V. A reading under 9 V or over 16.5 V means a broken sense wire: it locks out, but brings no last notice and begins no deep sleep.

**Why 12.20 V.** Published tables for standard and calcium batteries ([Battery University](https://batteryuniversity.com/article/bu-903-how-to-measure-state-of-charge), ACDelco Battery Care Manual) put a rested 12.20 V at about 42 to 44 % charge at 25 °C, 47 to 53 % near 0 °C and 53 to 61 % at -18 °C. That a healthy battery needs about 50 % to start an engine in the cold is an estimate: no tested minimum was found. The sleep slows the drain and does not stop it. With 25 mA for the car itself, an assumption, the car and the module as it is now take about a quarter to a third less, by calculation. Once the module rests, the sleep saves only about a tenth. **It does not guarantee a start.**

#### The last hour

In the hour after the last notice everything works, also a remote start.

- More than 400 rpm, 13.2 V or more, or a level of 12.40 V or more cancels it. A level that hovers around 12.20 V does not, and brings no second notice. Nor does a failed start: the sleep then waits about 30 s for a new level.
- The sleep waits while the car is not parked, or while an output, a fob press, a command, an update or an armed Bluetooth window is in progress. After the START wire was high it waits 10 s, for the alternator. A wire that is always high delays it by 60 s at most.
- Before it sleeps, the module sends a snapshot and a keepalive with `Hibernating`, also above the data cap, every 10 s until the relay answers, for 60 s at most. The app then shows "Car is asleep" and offers no start. That brings no alert.

#### The deep sleep

- **The car takes no commands.** Every 15 min (`HIBERNATE_SLEEP_S`) the module wakes and looks at the battery for about 30 s, 60 s at most, with the modem off. It stays awake only while the battery is charging (13.2 V or more) or at 12.40 V or more. A key start or a drive that ends between two looks goes unseen.
- The sleep is no lockout. A module that wakes because the battery is charged, or that is plugged in again, may start if the other rules allow it. A level below 11.85 V in a look latches the lockout and saves it, without an alert.
- A look that finds nothing new writes nothing to flash. The time since the last save is kept in RTC memory (`SLEPT_S`). If it is lost, the time counts as unknown until the relay or GNSS gives it, and the console prints `sleep: its length was not kept`.
- An alert that the relay does not have yet brings one attempt to connect for each 4 h of sleep (`ALERT_RETRY_S`).
- The first snapshot after every boot goes out at once, also above the data cap. So the app learns that the car is awake again.
- A wake by the timer begins the crash count afresh, so the looks cannot lead to the reduced mode.
- A sense wire that breaks during the sleep does not end it. Mend the wire, then unplug the OBD cable for a moment.

#### The alert

Reminder, last notice and lockout are the same low battery alert. The relay and the app tell them apart by the voltage and the state of the car.

| Alert | Text after "The battery is at", the voltage | Button |
|---|---|---|
| Reminder, the car would take a start | "Start the car to charge it. Make sure it's out in the open first." | **Start Car** |
| Last notice, the car would take a start | "The module switches off in about an hour so the car can still start. Start the car now to charge it. Make sure it's out in the open first." | **Start Car** |
| Either, the car would not take a start | "Drive the car to charge it.", in the last notice after the sentence about the hour | None |
| Below 11.85 V, title "Start locked" | "so Start is turned off. Drive the car to charge it, or the module switches off within a few hours." | None |

Below 11.85 V two alerts come: at 30 min and, with the last notice, at 4 h. If both are due at once, there is one.

Start Car opens the app, which asks for Face ID and sends a 30 min start. The app ignores a tap older than 60 s. It also ignores a reminder older than 24 h and a last notice older than 1 h, counted from its delivery. Apple drops a push with that button if it cannot deliver it within the same time. The car never starts by itself.

### Parked listening

- While parked, the CAN boards are powered for 170 ms every 5 s. The first 17 ms or so pass before they hear anything. The longest gap between two frames of an awake bus was 111 ms on the car this was designed for.
- A frame keeps CAN on until both buses are quiet for 5 s after a listen, or for 60 s after a drive or a session, at most 5 min.
- A command challenge starts one listen.
- While the boards have no power, pull-downs in the ESP32 hold their pins, except the transmit pin of the engine bus. A low level there while the supply falls would send a pulse to the car.
- The cabin sensor is read every 15 min. A parked GNSS fix is taken 15 s after a drive. No position is reported while driving.

### Rest while parked

**No board rests yet.** `PARKED_REST` is `false` in both files of `fw/boards/`. For the Waveshare it may become `true` only after the [sleep tests](checks.md#sleep-tests) have passed. A bench build rests only after `rest on`. The LilyGO, a `wifi-dev` build and a `test-single-path` build never rest.

A rest is a light sleep of the ESP32 for at most 5 s. The modem stays on and connected, and its serial line ends the sleep. So a command takes about as long as without rests, unless a packet is lost or the carrier has forgotten the car.

`core/control/rest.rs` decides at the end of a pass (`Next::Rest`). It rests only if all of these hold:

- The car is parked, and the module is not in reduced mode.
- No output, press, command, cabin reading, update, unconfirmed image or Bluetooth window is in progress. A challenge holds the module awake for 15 s, and an answered command for at least 5 s more.
- CAN is off, the brake is released and the START wire is low, all read for 30 ms since the last wake.
- No GNSS search is due, and no trip waits for its place.
- The last look at the modem brought nothing, and 1 s has passed since the last send. Without a session it rests until the next attempt.
- The next listen, keepalive, attempt or cabin reading is 20 ms or more away. The rest ends there.

An alert or a change that waits for the relay or for flash does not prevent a rest.

**KILL.** Before the first rest the module stops the heartbeat and holds KILL low (`hold_reset`). KILL stays low from one rest to the next. A challenge, a command that uses an output, a cabin reading or any state but parked lets the expander go.

**A command after a rest** waits, ticking, until the expander answers and the inputs have been read for 30 ms, 1.5 s at most. Its counter is saved before that wait. If the expander does not answer, the command is refused as `ExpanderBusFault`.

**The sleep.** Everything that sleeps goes through `Sleeper` in `fw/rest.rs`.

- With the interrupts off it looks once more, and does not sleep if KILL is not low, Bluetooth is on or a byte from the modem waits.
- The RTC watchdog runs only around the sleep. It resets the processor after 15 s, and the whole chip 2 s later if that did not help.
- The bytes that end the sleep are lost. So after each wake the driver first asks the modem whether the connection is still there (`note_wake`), then reads.
- A mark in RTC memory says that a sleep has begun. If a start finds it, or the RTC watchdog caused that start, rests stay off until the next power-up or update. A loss or dip of power does not count. Such a restart does not count towards the reduced mode either. All functions stay.

### Parked current

**Calculated from datasheets, at 12.6 V with good coverage. Nothing is measured.** The keepalive will be set to 80 % of the time that the carrier remembers the car. The second column shows a short one.

| Waveshare module | Keepalive 180 s | Keepalive 52 s |
|---|---|---|
| Never rests, as it is now | 24.5 mA | 25.5 mA |
| Rests | 16 mA | 17.5 mA |
| Rests, with the [antenna wire](build.md#optional-antenna-wire-on-io2) | 11 mA | 13 mA |
| Rests, with the wire and without [R88](build.md#optional-take-r88-out) | 9 mA | 11 mA |

`rstart_sim energy` runs the real main loop through a parked day and week and multiplies the time in each state by the same datasheet values. It gives 24.2 mA without rests, 14.9 mA with them and 10.5 mA in the [deep sleep for a low battery](#battery), where the module is awake 3.2 % of the time. That is an unmodified board, whose GPS antenna keeps its power in the sleep. It leaves out the car's own wakes and some losses, so expect 16 mA, not 14.9.

The goal for a week is **60 mA or less for the car and the module together**, measured at the battery.

### Simulator

`rstart_sim scenario all` and `scenario <n>` run each scenario twice, with a module that never rests and with one that does. Trace files of the second end in `-rest.txt`. `rstart_sim energy` takes about a minute.

```sh
cargo run -p rstart-sim --bin rstart_sim -- energy
```

## Fob presses

| Rule | Value |
|---|---|
| Presses (500 ms on, 500 ms off) | Lock 1, unlock 2 (the second unlocks all doors), trunk 1, panic 1 |
| One at a time | Never two buttons, never with START or within 100 ms after it |
| Queue | 4 commands wait behind the current one. More is `Busy` |
| `Confirmed` | Accepted, not necessarily pressed yet |
| KILL or output fault | Drops the press and the queue |
| Lock, unlock, panic | Accepted in every state except reduced mode |
| Lock state without a body bus | What the module last pressed (`LOCK_FROM_PRESS`), shown as "Locked from the app". Back to unknown on a brake press, a key drive, an expander fault or a restart. Also when the car does not wake within 20 s of the press (it did not hear it), and when it wakes later by itself: the owner's remote, the door switch or a door did that. The module cannot tell which. Not noticed: a change within 20 s of the press or during a remote run |
| Trunk | Parked or cooldown, standing still, gear not known to be out of Park, else `NotParked`. Checked again before the first press |

Standing still means nothing seen moving, and either a fresh speed of 0, or a quiet engine bus with a resting battery. The module cannot tell whether the horn sounds. A second panic press stops it.

## Commands and signing

The app signs each command and the relay never holds the signing key. The signature (Ed25519) covers `"RSTART-CMD-V1"`, device ID, nonce, counter and command (`proto/auth.rs`, `kit/Relay/CommandEncoding.swift`). The counter is milliseconds since 1970 and always rises. Routes are in [API.md](../crates/relay-server/API.md).

| Time limit | Value |
|---|---|
| Nonce valid in the module | 10 s |
| Relay holds a challenge | 90 s. It asks again after 5 s, then every 15 s. After such a repeat also as soon as it hears the car again, unless that is only the late answer to an earlier challenge |
| Relay waits for a result | 15 s, sending 4 times. Never queued. A newer command ends the repeats |
| App: request, challenge, command, upload | 10, 100, 20, 60 s. After 3 s without a final answer it says "Waiting for the car" |

The module answers a byte-identical repeat with the first answer. Otherwise it checks the nonce, device ID, counter and signature, in that order. A start then waits for queued fob presses (up to about 10 of the relay's 15 s). Then the counter is saved, then the command's own checks run. While an output is on, the counter stays in RAM and is saved when idle.

The lists of commands, alerts, faults and refusals are in `proto/auth.rs` and `proto/errors.rs`. Alerts are sent from the flash log one at a time until acknowledged. The relay stores an alert whose number it does not know unread and acknowledges it, with no push and no WebSocket frame. A known alert is pushed only if it is under 10 minutes old. The WebSocket replays nothing, so the app also polls every 60 s.

## Updates

| Rule | Value |
|---|---|
| Manifest | Version, size, SHA-256 and an Ed25519 signature, checked before anything is erased |
| Allowed when | Parked, standing still (not asked in reduced mode), battery 12.2 to 16.5 V, outputs off |
| Board | The signed bytes begin with `RSTART-OTA-W1` for the Waveshare and `RSTART-OTA-V1` for the LilyGO. The other board's update fails the signature check (`InvalidSignature`), before storage is touched |
| Version | Strictly greater than the running one. **The two boards never share a version number.** That is a rule for people: the relay keeps images by number, and no code checks it |
| Slots | Two of 1.5 MiB. The image is checked by SHA-256 before staging |
| Restart | Once parked, idle and still, with pending trips and alerts dealt with. Then in this order: ready, stop the modem (30 s at most, the ticks go on), ready again, save, restart. If the car is in use by then, the restart is called off and a new session follows |
| Confirm and rollback | A decoded relay packet within 120 s of boot confirms. None in time, or a fourth unconfirmed boot, rolls back (`OtaRolledBack`) |

An image names its board (`RSTART-BOARD:...`). `rstart-ble-ota` reads that and signs for that board. An image that names none counts as LilyGO. Flashing over USB checks nothing of this.

- **Over the relay:** upload with `POST /ota`. The relay keeps the newest 2 images in memory. The car fetches 512-byte parts.
- **Over BLE:** the signed `EnableBleOta` command opens a 5 minute window on a parked car. The window closes on timeout, a start, or use or movement of the car. Only update and status commands are accepted. The Mac tool refuses an image not marked as a car build unless told otherwise.

Deploy the relay before you flash firmware that expects new answers from it.

## Rules that exist in two places

Change both sides together.

| Rule | Firmware or protocol | Relay or app |
|---|---|---|
| Command bytes | `proto/auth.rs`, `proto/wire.rs` (signed and sent bytes) | `kit/Relay/CommandEncoding.swift`, pinned by the `command_wire.json` fixture |
| Enum names | `proto/errors.rs` | `relay/api/dto.rs`, `kit/Model/Commands.swift` |
| Notification wording and ids, such as `rstart.category.batteryLow` (sent by the relay) and `rstart.action.start` (only in the app) | | `relay/notification_copy.rs` and `kit/Notifications/NotificationContentBuilder.swift`, pinned by `alert_notifications.json` |
| When the battery reminder offers Start Car: parked, fuel known and 10 % or more, no latched fault, no lockout | `check_start` (`core/ignition.rs`) refuses the start itself | `can_start` in `relay/notification_copy.rs`, `canStart` in `NotificationContentBuilder.swift` |
| Live Activity content | `kit/Live/RunActivityAttributes.swift` | `relay/run_activity.rs`, pinned by `live_activity.json` |
| Run 1 to 30 min, default 15 | `core/config.rs` | `kit/Model/AppSettings.swift`, `relay/run_activity.rs` |
| Fuel needed for a start, 10 % | `low_fuel_threshold_x2` in `core/config.rs` | `FuelReading.startMinimum` in the app, `START_MIN_FUEL_PCT_X2` in `relay/notification_copy.rs` (a relay test compares it with the firmware) |
| Battery: last notice below 12.20 V (`vbat_hibernate_mv`), lockout below 11.85 V (`vbat_critical_lockout_mv`) | `core/config.rs` | `LAST_NOTICE_BELOW_MV` and `LOCKOUT_BELOW_MV` in `relay/notification_copy.rs` (a relay test compares them with the firmware), `hibernateThreshold` and `criticalThreshold` in `kit/Model/Snapshot.swift`. `alert_notifications.json` ties the relay to the app |
| Battery: charged at 12.4 V, update from 12.2 V | `core/config.rs` | `kit/Model/Snapshot.swift` |
| Warm engine 55 °C | `core/config.rs` | `kit/Home/HomePresentation.swift`, `relay/run_activity.rs` |
| BLE window 5 min | `core/config.rs` | `kit/Sheets/FirmwareScreen.swift` |
| Image size 1.5 MiB | `partitions.csv` | `relay/api/control.rs`, `kit/Sheets/FirmwareImage.swift` |
| Tank 51.1 L, gauge full scale 53.3 L | `core/config.rs` `tank_capacity_l_x10` (full scale) | Relay config (both). The app takes the tank size from the relay |
| Time limits | `core/config.rs` keepalives | Relay online window 1300 s must exceed two keepalives. App waits must exceed the relay's 90 and 15 s. `REST_MAX_MS` (5 s, `core/control/rest.rs`) must stay below the time that the car's body bus stays awake (about 7 s), and the RTC watchdog (15 s, `fw/rest.rs`) above it |
| Oil change 8000 km | | `relay/config.rs`, `kit/Sheets/Maintenance.swift` |
| Fill-up at most 300 L and $1000 | | `relay/refuels.rs`, `kit/Model/Trips.swift` |

## Relay storage

The relay writes one JSON object per line, one file per kind, in `data_dir`: trips, fill-ups and their edits, remote runs, fuel balance, device log and alerts, prices, settings, maintenance, weather and push tokens. Each append is flushed to disk. Compaction writes a temporary file and renames it. Bad lines are skipped with a message, but an unreadable file is an error. Each car keeps up to 50,000 records and 10,000 alerts. The latest snapshot, present park, sessions and update images live only in memory.

The module keeps its state, trips and runs in `sec_store` and the offline log in `trk_log` (1 MiB). Existing data must keep loading.

## Run a relay

The relay needs a host that the car can reach by UDP and the phone by HTTPS. Copy [relay.example.json](../crates/relay-server/relay.example.json), edit it, then run this from the repository root:

```sh
cargo run --release -p relay-server -- --config relay.json
```

| Field | Meaning |
|---|---|
| `udp_bind`, `http_bind` | Car and app listeners. Keep HTTP on `127.0.0.1` behind your proxy |
| `server_static_priv_hex` | Relay private key, 32 bytes as hex. The firmware needs the matching public key; [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md#2-make-the-keys) makes and reads both |
| `ios_bearer_token` | App password. Use a long random string |
| `command_ttl_secs`, `challenge_hold_secs`, `online_window_secs` | Time limits above (15, 90, 1300) |
| `default_oil_interval_km`, `max_dedup_window` | Oil interval (8000). Remembered batch numbers (1024) |
| `tank_litres`, `gauge_full_litres` | Tank size (51.1) and the litres that the full gauge range stands for (53.3). Each 1 to 1000 |
| `utc_offset_minutes`, `daylight_saving` | Local time for the climate reminder: minutes from UTC in standard time (-240, from -720 to 840) and daylight saving by the North American rules (`true`). The defaults are Halifax |
| `require_prod_secrets`, `allow_dev_secrets` | Keep `true` and `false` |
| `data_dir`, `zones_path` | Data folder. Price zone map (a built-in copy is used if unreadable) |
| `nserb_url`, `weather_url`, `fetch_interval_secs`, `external_fetch_enabled` | Price page, forecast service, refresh period (60 s or more). Leave a URL field out to use its default; an empty string switches off that download. Set `external_fetch_enabled` to `false` to fetch nothing |
| `devices` | Each car's `device_id_hex` and `device_static_pub_hex` |
| `apns` | Optional. `team_id`, `key_id`, `p8_pem_path`, `bundle_id` (your app's), `sandbox` (`true` for development builds), `apns_timeout_secs`, `jwt_cache_ttl_secs`, `device_tokens`, `endpoint_override` (tests only). Delete the whole block if you have no key: the relay does not start when it cannot read the `.p8` file |

For keys and device IDs see [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md).

- **Put a TLS proxy in front of the HTTP port.** The relay speaks plain HTTP, and the token travels in every request. In the app, enter the `https://` address, for example `https://relay.example.com`. The UDP port is exposed directly.
- Use a strong token and a new private key. Never run the example or development values on a reachable host.
- Back up all of `data_dir`, and keep the config and the `.p8` key private.
- Run without `--config` only for local development. The relay then reads `RELAY_BIND_ADDR`, `RELAY_HTTP_BIND_ADDR`, `RELAY_STATIC_PRIV_HEX`, `RELAY_IOS_BEARER_TOKEN` and `RELAY_DATA_DIR`.
- **Regional limits.** Fuel prices come from the Nova Scotia regulator's page and its six price zones ([data/README.md](../crates/relay-server/data/README.md)). Outside Nova Scotia trips use a manual price. Weather comes from Environment Canada, so it covers Canada only. The climate reminder follows `utc_offset_minutes` and `daylight_saving`. Dates on the price page are Halifax time.

## Add things

Never reuse a reserved tag or number.

**A command:** add the variant and a new tag (`proto/auth.rs`), `write_command` and `read_command` (`proto/wire.rs`), and `run_command` (`core/control/commands.rs`, with the reduced-mode list if it switches an output, and `core/ble_ota.rs` only if BLE should accept it). Add it to `crates/relay-server/tests/command_wire.rs` and run that test with `UPDATE_GOLDEN=1`. In the app change `kit/Model/Commands.swift` (decide the Face ID and unlocked-phone rules), `CommandEncoding.swift`, the mock and the wording.

**A packet:** add the variant, encoding and size limits (`proto/wire.rs`). Handle it in `Controller::on_packet` or send it from `sending.rs`. Handle it in `relay/state.rs`. If the car deletes something on the answer, build the `Answer` from a `Saved` record. Add a simulator scenario and a relay test. Deploy the relay first.

**An alert:**
1. Add the variant and `name()` (no location in the name) in `proto/errors.rs`, and `write_alert`, `read_alert` and the numbers that `unread_alert` skips in `proto/wire.rs`. Check `MAX_ALERT_BYTES` in `proto/log.rs`. Make `core/` raise the alert.
2. Change `notification_copy.rs`, `api/dto.rs` and the `alert_notifications.json` fixture in the relay.
3. Run `UPDATE_OPENAPI=1 cargo test -p relay-server --test openapi`, then `scripts/generate-relay-client.sh`.
4. In the app change `Commands.swift`, `RelayMapping.swift`, `NotificationContentBuilder.swift` and `Localizable.xcstrings` (edit by hand).

## Port it to another car

Record both buses and meter every wire first. Assume no ID, byte, colour or voltage carries over. Do not try a start until the [checks](checks.md) pass on your car.

| File | What to change |
|---|---|
| `core/config.rs` | `CanProfileConfig`: frames, request IDs, gear and Park value, doors, locks, odometer, fuel, gauge full scale (`tank_capacity_l_x10`), timings. `IgnitionConfig`: start mode, crank cap, bypass timing, wake wait, RPM thresholds, fob presses. `PowerGpsConfig`: battery thresholds |
| `core/can.rs` | Decoders in `on_frame` and request framing. Tests carry the Focus IDs |
| `core/ignition.rs` | Start sequence, takeover rules, START wire behaviour, takeover watch times, trunk rule. A manual gearbox or push-button start needs a new design |
| `core/hal.rs` | `OutputMask` and `RawInputs`, if you need other outputs or sense lines |
| `core/inputs.rs` | Brake and START thresholds. A brake wire that switches to ground needs other logic |
| `fw/config.rs`, `fw/can_drivers.rs` | CAN bit rates, crystal, listen-only body bus |
| `fw/boards/` | Pins and modem. Another ESP32-S3 board needs a file of its own there: `mod.rs` lists what it must provide |
| `fw/mcp23017.rs`, `fw/inputs_adc.rs` | Only if the wiring changes: output pins, sense pins, battery divider |
| `fw/failsafe.rs` | Board wiring only. Keep the behaviour |
| Relay config | `tank_litres`, `gauge_full_litres`, `utc_offset_minutes`, `daylight_saving` |
| `notification_copy.rs`, `kit/Copy`, `kit/Notifications`, string catalog | Alert text that names fuse F1, if your emergency stop differs |
| `crates/rstart-sim` (`plant.rs`, `vehicle.rs`) | Simulated frames, so tests match your car |

## Known gaps

**Safety and behaviour**

- A broken brake wire reads as released. Only a gear reading during a session, or `BrakeSenseFault` after two unbraked stops, catches it.
- START does not need a fresh Park reading.
- The gear value while the module powers RUN with the key out is not known. Any value other than Park would KILL every start.
- It is not shown that the bypass trigger leaves the engine bus asleep. If it wakes it, every start ends as `StartAbandonedCarAwake`.
- Every current on this page is calculated from datasheets. None is measured. Powering the CAN boards for a parked listen must be shown not to wake a sleeping bus.
- A new image that dies before the app code counts the boot is never rolled back.
- A BLE command runs before its counter is saved. No start can come that way.
- A fob command answered `Confirmed` can still be dropped.
- A start accepts a silent bus alone, while the trunk rule also wants a resting battery.
- Battery watch, warm-up alert and cabin reading wait during a long modem call.
- While the BLE window is open, a fault in the Bluetooth library may let a nearby stranger restart the module. Outputs drop.
- A damaged item header in flash might make the storage library panic at every boot.
- KILL at boot has no test.
- On the Waveshare board a crash or a watchdog reset cuts the modem's supply without a clean stop. The modem's maker warns that this may damage its flash.
- No board rests yet, and nothing of the rest has run on hardware: the wake by the modem, the watchdog in a sleep, the pin levels, the expander's return and the readings after a sleep.
- On an unmodified Waveshare board the GPS antenna always has power. The modem never sleeps on it.
- If the carrier forgets the car between two keepalives, a command waits for the next one. How long the carrier remembers is not known.
- A restart, a crash or a dip of power forgets the battery's rest, the reminder and the last notice. Below 12.20 V another 4 h, a last notice and an hour follow before the module sleeps.
- The last notice can be missed. If it reaches the relay more than 10 min late, the relay stores it without a push. Without coverage at that moment the module can go to sleep unannounced. The relay hears of it at a later attempt.
- A key start or a short drive during the deep sleep goes unseen for up to 15 min, and that part of the trip is missing. So does a key turn in the few seconds while the modem switches off.
- The modem starts at every look, every 15 min, if an alert is not acknowledged and the length of the sleep is lost as well, or the store cannot be read or written.
- While the car sleeps the relay counts it as offline after 1300 s and sends nothing about it. A relay restart forgets the snapshot, so the app cannot say that the car sleeps until it speaks again.
- A single battery reading of 13.2 V or more begins the 24 h of the reminder again.
- A module in the deep sleep for a low battery does not come back by itself if it can no longer read the battery, or reads less than 9 V.

**What you see**

- Every takeover reports "The brake was pressed", and an aborted run reads "Interrupted".
- Reduced mode and an unreadable store both show as a repair-needed refusal. BLE refusal reasons are coarse.
- The unlocked reminder is checked once per park.
- `FIRMWARE_VERSION` is typed by hand. There is no update progress, the upload ignores the device ID, and the app counts the BLE window itself.
- The Mac tool takes `--counter` by hand. It must be above the phone's last and below the current time in milliseconds.
- A Live Activity cannot be started by push, and events dropped from a full log may never reach the app.
