# Checks before you trust this software

**These checks are for the Waveshare ESP32-S3-SIM7670G-4G board, version 2.** For the LilyGO T-SIM7080G-S3, use [the checks on the main branch](https://github.com/nathanfredericks/remote-starter/blob/main/docs/checks.md).

The software passes its tests on a computer. It has not been run in a car, nothing has run on the Waveshare board, and its cryptography has not been independently reviewed. Nothing below is proven until you do it on your own board and in your own car (designed for a 2009 Ford Focus SE sedan, automatic). Do the sections in order. Once is enough, on the version that goes into the car.

**GATE: no real crank by the module until every dry stop run in section 4 has passed.**

Rules for every step on the car:

- Outdoors, selector in P, parking brake on, unless a step says otherwise.
- Key in RUN with the engine off for 15 minutes at most, counting back-to-back steps. Then run the engine for 10 minutes.
- Never touch airbag wiring or yellow connectors. Never pull the airbag, ABS (anti-lock brakes), engine computer, immobiliser, body module or cluster fuses.
- Never push a meter probe into the OBD (On-Board Diagnostics) socket.

**If a result differs, at any step: stop, save the log, find the cause. Do not go on.** An "If not" cell adds to this rule.

Words used here: the **expander** is the MCP23017 chip that switches the outputs, and its pin 18 is its `/RESET` line. The **relay**, when it means a server, is your relay server. **M** is the master relay. **RUN**, **ACC** (accessory) and **START** are the ignition feeds the module drives. **Heartbeat** is the firmware pulse that must continue for any relay to stay on. **KILL** is the line (GPIO 4, hole IO4) that forces every relay off. **CAN** (Controller Area Network) is the car's data bus. See [architecture.md](architecture.md) and [build.md](build.md) for wiring and fuse names.

## 0. Builds, tools and the relay

Run cargo and `espflash` in `crates/firmware-esp32s3`, with the Xtensa linker on `PATH` (see `esp_tools` in `scripts/check.sh`). Flash any build with the command in section 1, "Flash and first boot", step 1.

**Always name the board when you build.** `cargo +esp waveshare` builds for this board. `cargo +esp build --release` builds for the LilyGO. Both write the same file, so the last build is the one you flash. Nothing checks the board when you flash over USB: **never flash an image or a backup of the other board.**

Bench console commands in this file, such as `sense`, `hb stop` or `out m on`, are typed from the repository root as `python3 scripts/bench.py <command>`, for example `python3 scripts/bench.py hb stop`. `python3 scripts/bench.py log` shows the log of any build; the other commands need a `bench` or `test-*` build.

`bench.py` finds the board by itself, as `/dev/cu.usbmodem*` or `/dev/cu.wchusbserial*`. If it says that it found more than one port, add `--port <path>` with one of the names it prints. `--wait <seconds>` sets how long it shows the answer. It talks at 921600 baud. After a reset, the ESP32's own first lines come at 115200, so they look like nonsense. That is normal.

**"Temporary build"** in a row means that you change the source for one test, flash it and undo the change afterwards. The repository has no such builds. If you cannot write one, leave the row open and note it. Do not count it as passed. The crash test in section 2 needs no temporary build: it has a build of its own in the table below. Without it, the module gets no power from the car.

These commands exist only for this board. They answer `busy` while the modem connects or searches for satellites. Then try again later.

| Command | What it does |
|---|---|
| `modem volts` | Prints the version of the modem and the supply voltage that it measures. The modem must be on |
| `modem dns` | Asks a public name server two questions at once, in two ways, and prints for each whether the replies arrive joined. It takes about 10 s and needs a relay session, which it interrupts |
| `rest on`, `rest off` | Lets the parked module sleep for up to 5 s at a time, as the car build may do one day. Off after every start |
| `rest` | The share of time asleep since `rest on`, and the last test results again. `sense` shows the share too |
| `rest probe <1-5>` | 10 minutes of sleeps of that many seconds, with PASS or FAIL at the end. Add `off` to switch the modem off first: `rest probe 5 off` |
| `rest count` | 120,000 sleeps of 20 ms, about an hour (an estimate) |
| `rest hang` | One sleep that only the watchdog can end. The module restarts and prints the result at the boot |

A sleeping module loses the first bytes it gets. `bench.py` wakes it before each command. In another terminal program press Enter first, then type. After a command the module stays awake for 30 s.

A bench or test build made without your `RSTART_*` values uses placeholders and cannot talk to your relay. Set them for every check that involves the relay or the app. A car or Wi-Fi build fails without `RSTART_APN`, `RSTART_RELAY_HOST`, `RSTART_DEVICE_ID_HEX`, `RSTART_DEVICE_STATIC_PRIV_HEX`, `RSTART_SERVER_STATIC_PUB_HEX`, `RSTART_BLE_CLIENT_STATIC_PUB_HEX`, `RSTART_CLIENT_VERIFYING_PUB_HEX` and `RSTART_OTA_VERIFYING_PUB_HEX` (see [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md)).

| Build | Command: `cargo +esp waveshare` plus | Note |
|---|---|---|
| Bench | `--features bench` | Bench commands over USB. Placeholder keys allowed |
| Car | nothing | Takes no commands over USB. Needs the keys |
| Wi-Fi development | `--features wifi-dev` | Also needs `RSTART_WIFI_SSID`, `RSTART_WIFI_PASS`. In the car only after [its checks](#the-wi-fi-build-in-the-car) |
| Dry run, KILL | `--features test-kill-1s,test-single-path` | Section 4 |
| Dry run, heartbeat | `--features test-hb-starve,test-single-path` | Section 4 |
| First crank | `--features test-kill-1s,test-hb-starve,test-crank-cap-3s` | Sections 4 and 5 |
| First live start | `--features test-run-cap-30s` | Section 5 |
| Crash test | `--features bench,test-crash` | Section 2. Adds `crash panic`, `crash load` and `crash stack`. On USB only, never on car power. Placeholder keys are enough |

Every `test-*` feature turns on `bench`. None builds with `prod-secure`. `test-single-path` cannot be combined with both stops, and `test-crash` with no other `test-*` feature and not with `wifi-dev`.

Set up the relay before the new firmware talks to it:

| Do | Expect | If not |
|---|---|---|
| Deploy the relay first. It also works with older firmware, and new firmware needs its keepalive answers | It runs | Do not flash |
| Once, on an existing data folder: `chmod -R go= <data_dir>` | Old files become private | |
| Set `online_window_secs` to 1300, or remove it | A parked car stays "online" between keepalives (every 3 min) | App shows offline |
| Start the relay | It refuses, with the reason, on: unreadable data file, unknown argument, example token, empty APNs (Apple Push Notification service) id, `jwt_cache_ttl_secs` outside 1200 to 3600, `apns_timeout_secs` 0 | Fix the config |
| Make the service manager restart it on exit | The relay exits with an error when one of its servers stops | Fix the service |

## 1. First flash (board on USB only, no car power)

### Before the first plug-in

**Do this first, not after a problem.** The full list is in [build.md](build.md#look-at-it-before-you-plug-it-in).

1. The back of the board says "VER 2.0".
2. The switches CAM, HUB, 4G and USB are OFF. The slide switch is OFF. **HUB and 4G ON together puts 5 V on a pin of the ESP32.**
3. No battery, no camera, no SD card.
4. The ohms checks passed. About 10 kohm from IO4 to 3V3 means stop: it would defeat the heartbeat stop.

Then plug in USB. A new port should appear on the computer. If not, try another cable. If still nothing appears, unplug, set HUB to ON, keep 4G OFF, and try again.

### FIRST INSTALL ONLY: erase

The erase commands in steps 3 and 4 wipe the command counter, alert number, latched faults, saved trips and the offline log. **Never run them on a module in service.**

| Step | Do | Expect | If not |
|---|---|---|---|
| 1 | `espflash board-info` | An ESP32-S3 with 16 MB flash | Check cable and board |
| 2 | `espflash read-flash 0x10000 0x8000 sec.bin` | A backup of the old state (not the trip and alert log). Keep the file out of the repository | Do not erase |
| 3 | **FIRST INSTALL ONLY:** `espflash erase-region 0x10000 0x8000` | Done | Repeat |
| 4 | **FIRST INSTALL ONLY:** `espflash erase-region 0x330000 0x100000` | Done | Repeat |

### Flash and first boot

Flash the **bench** build. Every check up to section 9 needs its console.

After **every** USB flash, read the line `update: running from`. A USB flash writes the first slot, but a module that has taken an over-the-air update may still boot the second one, so the old image starts again. If it says `Some(Ota1)` after a USB flash, run `espflash erase-region 0xd000 0x2000` (slot-choice data only; trips and counters stay) and check again. This recovery step is untested.

| Step | Do | Expect | If not |
|---|---|---|---|
| 1 | `cargo +esp waveshare --features bench`, then `espflash flash --monitor --monitor-baud 921600 --flash-size 16mb --partition-table ./partitions.csv target/xtensa-esp32s3-none-elf/release/firmware-esp32s3` | Boots and logs `rstart firmware v1 boot, RSTART-BUILD:bench, RSTART-BOARD:waveshare` | **`RSTART-BOARD:lilygo`: unplug it and flash the right image.** Another problem: fix the command. Keep `--flash-size 16mb`: the log partition ends above 4 MB. |
| 2 | Read the boot lines | `offline log: 0 alerts, 0 records held` and `state: alert epoch N (saved)`. N is random after an erase | `state store unreadable`: on a first install only, repeat the erase |
| 3 | Read the settings lines | Relay host and port, APN (cellular access point name), device id, battery calibration, cabin thermistor, 8000000 Hz crystal and 125000 bit/s are as intended. A bench build lists each placeholder | Rebuild |
| 4 | Read the update line | `update: running from Some(Ota0)` | `None`: every update will be refused. Fix before anything else |
| 5 | Press RESET twice | N rises by 1 each time | State is not being saved |
| 6 | Power cycle | `reset reason: Some(ChipPowerOn), crashes in a row: 0` | Find the reset cause |
| 7 | Look for a line that starts `modem: stays off, this is no version 2 board` | It is not there | This is another board. The modem will never start. Stop |
| 8 | Flash once more without touching a button | It works | `espflash` cannot connect: hold BOOT, press RESET, let BOOT go, and flash again. Note it, because you cannot reach these buttons in the closed case |
| 9 | `python3 scripts/bench.py log` five times, each ended with Ctrl-C | No boot text appears | Opening the port resets the board. Then never open it while an output is on, and do not go on to section 3 before that is solved |

### Bare-board test, before any soldering

This decides whether you keep the board. **Solder nothing to it until the rows marked "Must pass" have passed.** You need a bench build with your own `RSTART_*` values, a relay that runs, your SIM and both antennas.

- Unplug USB before you put the SIM or an antenna in or take it out. LTE goes on the socket MAIN, GPS on GNSS.
- With USB unplugged, join IO10 to GND with a jumper wire. Use the GND at the antenna end of the right row (R1): the one below IO14 is beside 5V. With nothing on it, IO10 can look like a low battery, and after about 5 hours the board may go to sleep, for 15 minutes at a time. RESET ends that. With the jumper it reads 0 V, and that begins no sleep. Without a jumper, press RESET before each long test. Take the jumper out before you wire the board.
- Either way the board takes its battery for bad after 30 minutes. It then refuses starts and raises a low-battery alert. That is normal here.
- IO8 and IO9 are open too. So the log may show a brake press or a fault of the START wire. It means nothing here. Once the module is wired, type `clear`.
- `expander: no answer` and an expander fault are normal here, because there is no expander yet.

| Test | Do | Expect | If not |
|---|---|---|---|
| Modem off and on | **Leave the SIM out.** Watch the log for about 8 minutes after the start | `modem: no SIM ready (AT+CPIN?); not attaching` and `modem: off, next attempt in N s`, each three times. No boot text in between | Boot text: the modem's start pulls the supply down. Try another USB port and cable. If it stays, send the board back |
| Modem supply when off | During the last long wait of that test, 20 s or more after `modem: off`, measure DC volts from the modem's supply to GND. On the maker's drawing it is VVBAT, at the capacitors C62 and C63 | Under 0.1 V | You cannot find them for certain: do not guess with the probe, leave this open and write it down. More than 0.1 V: a hung modem may not restart. **The firmware needs a change first.** Do not use the board in the car |
| APN | SIM in, restart. Every bench build prints entry 1 of the answer to `AT+CGDCONT?`, before the driver corrects it: `modem: APN after the start: ...`, and `modem: APN with the SIM ready: ...` | Entry 1 names your APN both times. If the second line names another one, `modem: APN written by the driver` follows. The driver has put it right, which costs a second attach | Write down all the lines. `no answer to AT+CGDCONT?` in the first one does not stop the modem: restart and look again. The next rows show whether the driver copes |
| **SIM. Must pass** | SIM in, LTE antenna on, restart | No line `modem: no SIM ready` | Take the SIM out, put it in again the right way round. Try a second SIM |
| **Network. Must pass** | Watch the log for 3 minutes | No line `modem: network attach (AT+CGATT?) failed` | `modem: registration status 3`: the network refuses this SIM. Ask its provider about LTE Cat 1 and roaming. `2`: still searching. Try the other antenna, or outdoors |
| **Relay. Must pass** | Press RESET. Once it is online, leave it for 15 minutes | The relay shows `online: true` all the time, and `last_seen_ms_ago` starts again at least every 3 minutes | The log names the step that failed. See "Modem and relay link" in section 3 |
| **GPS. Must pass** | Outdoors, GPS antenna on, restart | The app or the status shows the right place within a few minutes | Restart and wait again with a clear view of the sky. Check the plug on GNSS |
| Voltage | `modem volts`, three times | 3.4 to 4.4 V. Write it down | Lower: another cable or USB port |
| Charger chip | DC volts from the + contact of the empty battery holder, or its pad marked + if the holder is off, to GND, for a minute. Do not let the probe slip | Steady, near 4.2 V. Write it down | It jumps: the charger chip switches all the time. Expect about 2 mA more in every current below. There is no repair |
| GPS antenna current | GPS antenna on. Find [R69](build.md#optional-antenna-wire-on-io2) first. Millivolts across it, divided by 10, are mA | About 100 mV, which is 10 mA. Write it down | **Under 70 mV: do not fit the antenna wire.** It would save too little |
| Modem firmware | `modem volts`, line `modem: firmware` | It contains 2374B04 or 2374B05. Write it down | 2388B03: settle first whether the modem needs an update. It is not possible over USB without R88 |
| Silence | [The test below](#how-long-the-carrier-remembers-the-car) | Unknown. Write down the longest silence after which every command arrived | Under 30 s: see there |
| Joined replies | `modem dns`, three times | `the replies arrive apart` for "read on request" | `JOINED` there but apart for "pushed": the receive code needs a change. **`JOINED` for both: stop.** The packets would need a new format. `NO VERDICT`: try again |

If a "Must pass" row still fails with a second SIM and another antenna, send the board back. First wipe it with `espflash erase-flash`: your build holds the module's private key in readable form. If you cannot wipe it, make new keys.

If you write a temporary build that sends modem commands by hand, never send `AT+CFUN=0`. One user's SIM stayed dead after it until the power was cut.

### How long the carrier remembers the car

The carrier forgets a silent connection after a time that nobody has told you. After that no command reaches the car until its next keepalive.

1. Make a temporary bench build with `normal_keepalive_ms` at 600,000, so that the module stays silent long enough.
2. Wait until `last_seen_ms_ago` in the status is 30 s. Send Lock. Write down whether an answer came within a few seconds. On a bare board the answer reports a fault, because there is no expander. That counts: the command has arrived. Do this 5 times.
3. Do the same after 60, 90, 150 and 300 s of silence. Every answer ends the silence, so count again each time.
4. Take the longest silence at which all 5 were answered.
5. Put the plain bench build back.

| Result | Then |
|---|---|
| 30 s or more | Set `normal_keepalive_ms` to 80 % of it, at least 25 s and at most 240 s. Until then it stays at 180 s |
| Not even 30 s | Commands cannot be answered within 15 s on this SIM. Decide what to do before you go on |

## 2. Do these first

| Check | Do | Expect | If not |
|---|---|---|---|
| Running slot | Section 1, step 4 | Not `None` | No updates possible |
| Update confirm and rollback | Section 7 | Confirmed by a relay packet; rolls back without one | Remote updates are not safe |
| Crash drops outputs. **Must pass before the module gets power from the car** | Flash the crash test build: `cargo +esp waveshare --features bench,test-crash`. Unplug USB for a moment, so that the count starts at 0. Then three times: `out m on`, meter on that output, and within 30 s one of `crash panic`, `crash load` and `crash stack`. Use each once, and let the board restart in between. If `out m on` answers `busy`, the modem is connecting: try again a little later. Each crash must come within 10 minutes of the last start, because the count begins again after that. At the end put the bench build back and unplug USB once more, which ends the reduced mode | Output drops at once. `*** PANIC:` and addresses print; for the load they name `LoadProhibited` or another load exception, for the stack a write to the stack guard. Back in about 1 s. Reset reason CoreSw, crash count 1, 2, 3, then REDUCED MODE. No output comes on between reset and the boot KILL (scope or meter; `/RESET` may rise) | `crash: not run`: no output was on. Anything else: safety fault. Do not connect to the car |
| CAN rail off | `can off`; measure 3V3_CAN, the TX hole of the engine board, and SI, SCK and CS of the MCP2515 board. They are IO11, IO12, IO14 and IO41. Do not probe the hole IO14 itself, because 5V is beside it. Then `can on` | All near 0 V when off (a short blip about every 5 s is the parked listen). Both buses receive when on | The boards are being powered through their data pins |
| Overnight soak | Bench build with real `RSTART_*` values, with the relay, over a fitted SIM (adding `wifi-dev` instead is untried). `sense` at the start and in the morning | No restart, relay shows online, longest supervisory gap below 500 ms | Find the stall or reset |
| Gear frame | Only possible at the first live start (section 6) | Frame `0x230` byte 0 reads `DD` in Park from the moment RUN goes on | Any other value ends every remote start |

## 3. Board checks on USB

**Do these before the module is installed. No car wire may be spliced to it, and the constant (battery) lead must not reach any car wire.** On an installed module, `out m on`, `out run on` and `out start on` can crank the engine.

- Relay and fob checks, and `sense` with 12 V on a lead, need 12 V power as well as USB. The CAN boards get their power from USB too. **Without a bench supply, leave these rows for [the car tests](#in-the-car-with-only-the-obd-plug).** Do not plug into the car for them before the crash test has passed.
- Before the controller board is ever powered from 12 V, meter the regulator output: 4.75 to 5.25 V.
- Do the [meter check](build.md#58-meter-check-before-power) first, after any soldering.
- If the reset line does not fall on `hb stop` and on `kill`, do not go on to car power. The crash test in section 2 must have passed too.
- When you need USB and 12 V together, plug in USB first, then OBD. After a test with USB out: unplug OBD, plug in USB, then plug in OBD.
- A `start` on the bench is refused with `FuelUnknown` until the module has read a fuel level once. It only reaches START when the engine computer (or a CAN source standing in for it) answers 0 rpm and speed 0, and the START wire is fed and sensed. Without these, leave those rows until the module is installed and do them in section 4, after the rows "Starter fuse out" and "Fit F1 and F_BOX". Rows that need the engine to run on a remote start wait until the live starts of section 5 have passed. Never refit the starter fuse for a row in this section.

### Heartbeat, KILL, console

| Do | Expect | If not |
|---|---|---|
| `sense`; meter on expander pin 18 | `expander: answers`, `reset line (pin 18): high`, about 3.1 V | Check expander supply, address pins, I2C wiring and the two [I2C resistors](build.md#52-logic-board-expander-and-heartbeat) |
| `hb stop`, then `hb start`, five times | Pin 18 low and `expander: no answer, N ms after hb stop`, N under 3500 | Check the heartbeat capacitors and diodes. C1 becomes 1 uF |
| `hb stop` once more with the cabin sensor on all the time: unplug USB, join the sensor's + to 3V3 with a jumper wire, plug in USB. Unplug again to take it off | The same, N under 3500 | IO4 and IO5 are joined somewhere. Do not go on |
| `hb stop` twice within 1 s | Second says `heartbeat: already stopped`; one decay time printed | |
| `kill`, then `release` | `kill: held, the expander stopped answering after N ms`, N near 0; relays drop | `FAILED and released`: IO4 to pin 18 is open |
| `hb stop`, wait for silence, `kill` | `held, but NOT CHECKED`. Then `release`, `hb start`, wait for `expander: answers`, `kill`: normal result | |
| With one relay on, lift the IO4 wire, `kill` (if you can) | `FAILED and released ... outputs switched off over I2C`; relay drops. `sense` while KILL is held shows the reset line as not measured | |
| `out m on`, `out run on`, `out acc on`, then paste `python3 scripts/bench.py --wait 0.5 out start on && python3 scripts/bench.py hb stop` | All four relays drop within 3.5 s | Do not go on |
| `out m on`, then at once `python3 scripts/bench.py log`, Ctrl-C, and `log` again | The relay stays on until its 30 s are over. No boot text | Opening the port disturbs the board. Never open it while an output is on |
| One normal start on the bench build (needs the preconditions above) | Self-test passes on the real expander. START drops about 500 ms after it goes on, no StartSenseFault | |
| `python3 scripts/bench.py countdown` on the plain bench build | It refuses and sends no start | |

### Outputs, fob and sense wiring

| Do | Expect | If not |
|---|---|---|
| `out <name> on` for m, run, acc, start, bypass | Each relay or channel switches alone. It times out after 30 s; `start` after 5 s | Replace the part or fix wiring |
| Interlock: module powered, constant lead connected to nothing, any 3 A fuse in F1 (not your final rating) and the 3 A F_BOX fuse, for this check only. Beep continuity from the constant lead's car end to the RUN, ACC, START and box leads, for every single output and every "M plus one" pair. `out start on` goes off after 5 s, so test one lead per command. Never type `start` alone here: that is a full remote start. Then take both fuses out | No beep with all off, or with RUN, ACC or START alone. M alone beeps only the box lead. M plus one adds only that lead | Relay contacts are miswired. Fix before install |
| Each fob button by `out lock\|unlock\|trunk\|horn on`, then `off`, one at a time, 1 s apart | The right car function each time. Fob supply 2.6 to 3.1 V | Over 3.1 V: unplug at once |
| Count trunk presses on the keyring fob | 1, as the firmware does | If 2, change `trunk_presses` |
| `sense` with 12 V on the START lead, then on the brake lead | START high, brake pressed, battery within 0.3 V of the meter | Fix the divider, or set `VBAT_CAL_*` |
| `sense` with the cabin sensor | Within 2 C of a thermometer | Check wiring and the sensor supply switch |
| Fob queue: `out unlock on`, `out unlock off`, then Lock from the app | Presses at least 500 ms apart | |
| App Unlock then Lock; type `out off` during the first press | No further press | |
| App Unlock; during its first press paste `out off` and `out lock on` as two lines | Second says `refused: start or a fob output went off too recently; try again`; works about 0.5 s later | |
| App Lock then Start within 1 s. Repeat with Unlock, Trunk, Lock, Start | Lock pressed in full, then Start Confirmed. Start waits for all presses, heartbeat keeps running, result reaches the app within the relay's 15 s | |
| Cut power during a self-test, reboot | Saved command counter is that of this start | |

### CAN boards on the bench

| Do | Expect | If not |
|---|---|---|
| Only if you have not done it yet, the send test of the engine board in [build.md](build.md#56-can-power-switch-and-can-boards): OBD plug out of the car, two 100 ohm resistors side by side from CANH to CANL, the board made to send all the time | **1.5 V or more** across the resistors | Replace the board. A self-test alone does not show this fault: a board can pass it and still send nothing |
| Take the two resistors off. Ohms from OBD 6 to 14 | Well above 120 ohm | A resistor is still on, or the yellow cap |
| `can on`, `sense` | `body bus: MCP2515 answers`, now or in the boot text. `can power: on` | `no answer`: check VCC, SO, SI, SCK and CS |

### Bus and fault injection (loads disconnected)

| Do | Expect | If not |
|---|---|---|
| Pulse expander `/RESET` low during a session (`kill` does not test this) | Outputs off and stay off, ExpanderBusFault alert, fault cooldown | |
| Same during a parked Unlock | Press not reported done; alert; no further press | |
| Parked, I2C disconnected or expander in reset, send Lock | ExpanderBusFault alert at the relay, cooldown | |
| Hold SCL, then SDA, to GND through a small resistor | Gap about 25 ms (SCL), up to about 80 ms (SDA). In a session, brake-to-KILL about 100 ms (SDA may reach 150, an estimate). Boot with each line held reaches the main loop with no watchdog reset | |
| 12 V on brake input: send start, press about 0.5 s while the expander is silent in the self-test | HandingOff with Takeover right after the self-test; M never on. An untouched start reaches AwakeCheck | |
| Reset during a simulated drive above 5 km/h | Seen as a key drive within 15 s; trip arrives as incomplete with no start place | |
| Reset within 15 s of a simulated key-off | Location unknown (not the old place); new fix about 15 s later. A wake from the low-battery sleep by a charger, with starts still locked out, opens no GNSS (satellite positioning) window | |
| Parked board with a saved fix: restart | Parked age matches the real fix time once the relay sends the time | |
| Never-fixed board (no GNSS antenna, erased store): simulated drive with fuel level, restart | Fuel level, odometer, economy kept; start not refused with FuelUnknown | |
| Many unsent trips, then a full record log; `sense` | Longest pass acceptable (up to 31 records per save); gap below 500 ms | |
| Signed Extend during a session; `sense` | Gap below about 50 ms | Consider a higher CPU clock after measuring parked current |
| Crash test build of section 2, but made with your `RSTART_*` values: `out m on` and a crash, three times, each soon after the start | Reason CoreMwdt0 or CoreSw, count 1, 2, 3; 4th boot REDUCED MODE: lock and start refused, relay and updates still work. A power cycle ends it, as does the module's own restart after 1 h. After a good update, count is 0 | |
| Update to a build that panics soon after boot | After its 4th boot the old image runs, without the reduced line; app shows "Firmware rolled back" | |

### Lab supply as the battery

A temporary build with a shorter `vbat_hibernate_settle_ms` (4 h) and `vbat_last_notice_ms` (1 h) saves most of the waiting. Do the first row about 12.10 V once with the real times.

| Do | Expect | If not |
|---|---|---|
| 11.4 V for 40 s after boot, then 12.5 V | Start refused LowBatteryLockout, then accepted | |
| 12.0 V for 31 min, 11.75 V for 1 min, reset; then 12.5 V for 30 min, reset | No alert at 12.0, one at 11.75; start refused; then not refused for battery | |
| 12.30 V for a day, cabin sensor at -5 °C or colder. Repeat with a mild cabin and 12.23 V | One reminder at 24 h and one at 48 h, none in between. Keepalives go on every 3 min | |
| 12.30 V for a day in a mild cabin | No reminder | |
| 12.10 V for 5 h | One alert at 4 h, which says that the module switches off in about an hour. In that hour it answers commands. At 5 h it goes to sleep, and the app shows "Car is asleep" and offers no start | |
| The same, but from 4 h on 12.25 V, then 12.10 V | No second alert. It still sleeps at 5 h | |
| The same, but 12.45 V for a minute within the hour, then 12.25 V | It does not go to sleep | |
| Asleep at 12.10 V for two hours, meter in the 12 V lead | It wakes every 15 min for about 30 s, with the modem off, and brings no alert. Write down the current of the sleep. The console never prints `sleep: its length was not kept` | The length of the sleep is lost: the time of the car is then unknown after a sleep |
| Then 12.30 V before the next wake | It sleeps on | |
| Then 12.45 V before the next wake | It stays awake at that wake and connects. The app shows the car as parked, and a start is not refused for the battery | |
| Asleep at 12.10 V: take the 12 V away and give it back | It is awake and connects at once. It sleeps again after about 5 h | |
| 11.75 V for 5 h | An alert at 30 min and one at 4 h, both "Start locked". Asleep at 5 h | |
| Battery sense wire off (reads 0 V) for 6 h | One alert, starts refused, no sleep | |
| 12.10 V for 5 h, relay stopped shortly before the end; raise above 13.2 V in the 60 s that it waits for the relay | `battery: charging or recovered; not going to sleep` | |
| Rest voltage, no CAN: send an update. Repeat above 13.2 V with no fresh speed 0 | First accepted and restarts; second refused OtaUnsafeState, pending restart waits until voltage drops | |
| 12.3 V after a lockout, enable Bluetooth update | Radio advertises the full 5 min | |
| Wake from a low-battery sleep, supply back at 12.45 V | After about 30 s the modem comes up. This board has no power chip, so no `pmu:` line | |

### Modem and relay link (SIM fitted)

| Do | Expect | If not |
|---|---|---|
| In turn: no antenna; wrong APN; bad relay name; wrong server key | `network attach (AT+CGATT?) failed` and a `registration status`; that line or `data connection (AT+NETOPEN) failed`; `address of the relay (AT+CDNSGIP) failed`; `relay: no valid handshake reply` (relay logs the refusal) | |
| Restart the relay; then GET status | Keepalive right after the handshake; `online: true` within seconds | |
| During a (simulated) remote run make the relay unreachable, then reachable | Link returns during the run; a brake press during reconnect ends it; gap well below 500 ms. After a third failed attempt and the run's end: `modem: off, next attempt in N s` once | |
| Restart a test relay, board parked with a session | `relay: no reply; starting a new session` within about 3.5 min: the next keepalive, one repeat 15 s later, and 15 s more. It reconnects about 30 s later | |
| Drop the data connection; note what `AT+CIPRXGET=2` and `AT+NETOPEN?` answer (temporary build) | The session ends at once if the modem says `+CIPEVENT: NETWORK CLOSED` or `+IPCLOSE`, otherwise at the next thing it sends | |
| Let the modem go off by itself: relay stopped, third failed attempt | `modem: off, next attempt in N s`. The ESP32 runs on. The modem's supply is under 0.1 V after 20 s, and the next attempt starts it | Lengthen the off time (`OFF_MS`), or switch off the ESP32's USB pins, which may feed the modem |
| Press RESET during a GNSS window. On this board that also cuts the modem's supply | LTE attaches afterwards | |
| Time `AT+CIPSEND` to `>` (temporary build); send one with no payload | Write down how long the modem waits for the payload. The manual does not say. Latency under 1 s | Change the assumption |
| `modem dns`, and a relay that sends two datagrams back to back. Watch for `modem: datagrams arrived joined` | Apart. Neither manual says whether two datagrams can arrive in one read. That log line can be wrong in both directions, `modem dns` is the better proof | See "Joined replies" in the bare-board test |
| A payload with all 256 byte values, both ways | It arrives unchanged | The modem changes some bytes. The driver needs work |
| Send commands 30, 90 and 150 s after a keepalive (`last_seen_ms_ago`) | All are answered within a few seconds. The simulator assumes that the carrier remembers the car for 65 s | Do [the longer test](#how-long-the-carrier-remembers-the-car) and shorten the keepalive (costs data and battery) |
| Bench build with a short rekey interval (normal 24 h) | Session replaced within seconds, not during a command | |
| No coverage, 10 min rest; measure current | Modem off when the log says so | |
| Relay with an unwritable data folder | New session after about 3, 6, 12, then every 24 min; back to 3 once something is acknowledged | |
| Relay that never acknowledges trips but keeps the session | Trip resent after 30 s, 60 s, 2, 4, 8 min, then every 10 min | |
| Relay has time and log drained; block it, raise an alert, reset within 1 min, unblock | Alert stored with a raised time; push sent | |
| After a real low-battery sleep of 4 h or more, once the supply is back at 12.45 V | A second, corrected time anchor for that boot in `log_anchors.jsonl` | |
| Relay answers keepalives but cannot store; park after a drive | GNSS window about 90 s after the first alert send; trip has an end place | |
| Ask for a challenge during the parked GPS fix | Answer within seconds of the fix ending, not 15 s later | |
| Make the parked GNSS window end in an error (temporary build: on this board you cannot cut the modem's supply alone) | GnssFault; location "may be out of date"; trip with no end fix; odometer and fuel survive a restart | |
| Start remotely, run over 2 min, reset the module | Within about 4 min of reconnect the run shows as aborted with last duration and fuel | |
| No coverage: key off just as a connect attempt starts, where GNSS works | Trip arrives later with an end place. A connect attempt ends after 150 s at most, and the trip waits 300 s for its place | |
| GPS antenna supply, volts from IO2 to GND, with or without the antenna wire | 3.0 V or more during a search, 0 V otherwise. No `gnss: antenna cable shorted` | With an antenna on and no short: the 1 ms that it gets to come up may be too short. Raise `ANTENNA_UP_MS` in `sim7670g.rs`. No search at all: [make it search](build.md#optional-antenna-wire-on-io2) |

### Sleep tests

**No module rests in the car before these have passed.** `PARKED_REST` in `crates/firmware-esp32s3/src/boards/waveshare.rs` stays `false` until then. What a rest is, is in [architecture.md](architecture.md#rest-while-parked). Nobody has run these tests yet.

- Bench build, board wired, parked, no lead joined to the car. Open sense pins read as anything, so use the logic board or tie IO8, IO9 and IO10 to GND. Otherwise a pressed brake prevents every rest.
- Each test refuses, with the reason, while an output is on, CAN stays on, an update, Bluetooth or a command is in progress, or in reduced mode. After a refused `rest probe` or `rest count`, end `bench.py` with Ctrl-C.
- KILL is held for the whole test, and nothing goes to the relay. Any typed line ends it.
- Begin with `rest hang`. Then `rest probe 5 off`, `rest probe 5` and `rest count`, overnight if you like. `rest` prints the last results again. A restart loses them.

| Check | How | Pass | Who judges | If not |
|---|---|---|---|---|
| Watchdog. **Nothing goes on without it** | `rest hang`. Meter on the output of relay M, expander pin 21 | Three PASS lines at the boot: running again within 20 s, ended by the RTC watchdog, the mark in RTC memory kept. The output stays at 0 V in the sleep, at the restart and after it | The board. You judge the output | No rests at all. The watchdog needs another setting, or the mark another place |
| Rests stay off after that | Read the boot lines. **Then press RESET**, or every further sleep is refused | `rest: off until the next power-up or update, because a sleep did not end` | You | As above |
| Many sleeps | `rest count` | `PASS: every sleep began, and most lasted until the timer`. No restart, no `SysBrownOut` in the log | The board. If it hangs, the watchdog restarts it | Exactly one `refused`: run it again. Otherwise try `esp-hal` 1.3.0 first |
| Readings | `rest probe 5` and `rest probe 5 off`, once with 0 V and once with 12 V on the START, brake and battery leads | `PASS: readings changed by at most ...`, limits at the pin: START and brake 5 mV, battery 3 mV. That is 0.03 V at the battery, which its levels need | The board | The converter's registers must be saved over a sleep |
| Clock | The same two runs, warm and at about -15 °C | `PASS: the clock of the sleep is ...`, under 5 % | The board. You make the cold | Rests of 4 s |
| No false wakes | `rest probe 5 off` | `PASS: 0 wakes by the serial line of the modem, which is off` | The board | That wake must be switched off with the modem |
| The modem ends a sleep | `rest probe 5` with the modem on | `PASS: 10 of 10 answers of the modem ended a sleep`. It may be fewer than 10, if an answer came before the sleep, but both numbers are the same | The board | Rests of 1 s that ask the modem each time, about 1.5 mA more |
| Pin levels | Meter on the holes during both probes | IO4 (KILL) and IO45 at 0 V, IO39 at 3.3 V. IO21 at 0 V with the modem off, 3.3 V with it on | You | The pins must be held |
| 12 V current | See [Parked current](#parked-current), row 2 | 5.5 mA or less with the modem off | You | `esp-hal` 1.3.0 first |

`not tested` in a result is not a pass. If the boot after `rest hang` says `SysRtcWdt` and not `CoreRtcWdt`, only the last stage of the watchdog has worked: that is a fail.

Then `rest on`, on the bench with the relay:

| Do | Expect | If not |
|---|---|---|
| Leave it for an hour without typing, then `rest` | `rest: on, asleep N % of the time`, N at 90 or more | Look for what keeps it awake: brake, START, CAN, a search that is due, or a trip that waits for its place |
| Send Lock and Unlock from the app, 20 times over an hour | All answered, usually within 4 s. `expander: held in reset`, then `expander: answers` in the log, and no `ExpanderBusFault` | The expander needs longer than 1.5 s, or the modem did not wake the module |
| 100 times, once in the cold: wait 40 s, `out m on`, `out m off` | The output comes on each time | As above |
| Volts at the 5V hole while the app sends a command to a resting module | 4.5 V or more | Shorter or thicker 5 V and ground wires |
| Open the Bluetooth window after some rests, then let it close | It works as before, and the rests go on afterwards | |
| A deep sleep after some rests (12.10 V for 5 h) | It lasts 15 min, as without rests | |
| Look for restarts in the log | No `SysBrownOut`. The module takes that for someone who turns the key, so it would rest again and again | The supply sags when it wakes |

### Bluetooth update window

| Do | Expect | If not |
|---|---|---|
| Open, let it close (5 min), open again | `ble: radio on` again, advertising as before, no reset | |
| Open, then start from the app (also with a door open and the name hidden) | `ble: radio off` at once, before the self-test ends; stays off during and after the run. A door may hide the name; it returns when the bus sleeps | |
| Connect a generic BLE (Bluetooth Low Energy) app, no handshake, keep writing junk | Dropped after about 10 s (`ble: dropping the central`, `ble: central gone`); `rstart-ble-ota` then connects in the same window | |
| One normal Bluetooth update | First encrypted packet within 10 s of handshake; full image well inside 5 min | Use a longer or extending window |
| Open and close 10 times in one boot | Free heap printed at radio on and off does not fall | There is a leak |
| Flood with writes and handshakes for 1 min | No `memory allocation failed` panic; heap recovers | |

Known limit: someone in radio range can crash the module while the window is open (a fault in the BLE library). Outputs drop and it restarts.

### In the car, with only the OBD plug

Do this before the case is closed and before any lead is joined to the car. **The relay leads, the sense leads and the bypass box touch nothing in the car.** The 3 A fuse is in F2. F1 and F_BOX are out. Tape the loose lead ends apart.

First pass on USB, with the [meter check](build.md#58-meter-check-before-power) before it: `hb stop` five times, `kill`, and the crash test of section 2. The interlock check above comes after row 4, because it needs working relays.

Plug USB in first, then OBD. In a row with "USB out", unplug USB while OBD stays in. After it: unplug OBD, plug in USB, then plug in OBD.

| Row | Do | Expect | If not |
|---|---|---|---|
| 1 | USB out: here plug in only OBD, with the meter probes already fixed on the 5V hole (L18) and the GND hole below it (L19). A probe that touches IO14 as well puts 5 V on the ESP32. The modem is off for the first 20 s. Read then, and again for some minutes after that, when it is on | At least 4.6 V with the modem off, at least 4.5 V with it on | Check F2 and its holder first. Then make the 5 V and ground wires shorter or thicker. Leave SR560 number 2 in |
| 2 | USB out, SIM and antennas in. Leave it for 15 minutes | The relay shows `online: true`, and `last_seen_ms_ago` starts again at least every 3 minutes. `online` alone stays true for about 20 minutes after the last message | The supply sags while the modem sends. See row 1 |
| 3 | USB still out. Start the engine on the key | Still online, with a fresh `last_seen_ms_ago`. Later, on USB, the alert epoch N has gone up by 1 only for each restart that you caused | The board restarts when the starter turns. Find the weak supply before you go on |
| 4 | `out m on`, then the same for run, acc and start. Then all four on and `hb stop`, as in the heartbeat table | Each relay clicks. All four drop within 3.5 s | **Do not go on** |
| 5 | `out lock on`, `off`, then `out unlock on`, `off`. Volts at the fob | The doors answer. 2.6 to 3.1 V | Over 3.1 V: unplug at once |
| 6 | `sense` with 12 V on the START lead, then on the brake lead, as above | START high, brake pressed, battery within 0.3 V of the meter | Fix the divider or the lead |
| 7 | Engine idling on the key, P, parking brake on. `can on`, `sense` | An `rpm:` near the gauge, frames on both buses, no new warning light | No `rpm:` but engine frames: the board does not send. Repeat its send test. No body frames: check pad 4, crystal and bit rate |
| 8 | Key out, lock the car, leave it for 20 minutes with the module plugged in. Then `sense` twice, one minute apart | `can power: off`, and the frame counts do not rise | The module or the car keeps the bus awake. It would drain the battery. Unplug it and find out why |

## 4. Dry KILL and heartbeat-stop runs (starter fuse out)

### Before these runs

| Step | Do | Expect | If not |
|---|---|---|---|
| Emergency stop | Car in P, brake on. Pull the starter fuse, turn the key to START, refit. On a 2009 Focus try engine-bay fuse 11, and prove it on your car | Nothing cranks with it out; starter turns with it in | **No proven crank-path fuse: no module crank, ever. Stop** |
| Install | Wire and fuse the module per [build.md](build.md). Battery negative off while splicing; wait 5 minutes before working under the column. F1 is sized by [build.md, Fuses](build.md#fuses). F_BOX is 3 A. Both stay out until the row "Fit F1 and F_BOX" below. Then, OBD plug still unplugged: check key start, theft light, brake lamps, keyring fob and fault codes | All as before install | Disconnect the battery and recheck the last splice |
| Brake sense on the car | Bench build, on USB. `sense` with the brake pedal up, then with it held down | `brake: released`, then `brake: pressed` | Redo the splice. **No module crank** |
| Spare key | Start with the programmed spare key that will live in the bypass box | Theft light out within 3 s | The bypass box needs a working key. Stop |
| Start interlock on the key | Before any module crank, starter fuse in. Wheels chocked, nobody near the car, fuel pump fuse out and the line depressurised (section 5, Rules); refit it afterwards. Meter on the car's START wire at the ignition barrel, through 10 kΩ. Foot on the brake, key to START for 1 s at most in R, D and each low position, then in P and N | No crank in any drive position, with about 12 V on the START wire; cranks in P and N | Cranks in a drive position: stop. 0 V on the wire in a drive position: the module would inject START behind the car's interlock. **Either way, no start function** |
| Drive | F1 and F_BOX still out. Drive once on the key with the module plugged in | The app shows a fuel level | Drive longer |
| Faults | `sense` | `latched fault: none` | Find the cause before `clear` |
| Reach | Sit in the seat | You can reach the OBD plug, the relay feed fuse F1 and the starter fuse (or know where to go) | Move them |
| Starter fuse out | Pull the proven starter fuse, and turn the key to START once. It stays out until section 5 | No crank | Stop |
| Fit F1 and F_BOX | Only with the starter fuse proven and out. Fit F1 and the 3 A F_BOX fuse. Meter on the bypass box supply lead (the M output): `out m on`, then `out off`. On the installed module, `out m on` is the only output to switch on here: never `run`, `acc` or `start` | 12 V with M on, 0 V after. A 0 V reading there counts only once it has read 12 V | Check F_BOX, F1 and the meter point |
| RUN-weld guard | Starter fuse out. Module unpowered and F1 out: jumper RUN relay terminal 30 to 87 with wire heavy enough for the F1 rating, taped. Power up, refit F1. Meter on the M output (bypass box supply lead). Car asleep, send a start and watch the meter. Then **unpower, pull F1, remove the jumper**, refit. Then key to RUN, engine off, `out off`, and read the M output. Key off after | The meter goes to 12 V, **then** `alert: Fault(StartAbandonedCarAwake)` prints and it falls to 0 V. An alert while the meter stayed at 0 V means the car was already awake and the guard never ran: no result, let the car sleep and repeat. After removal 0 V with the key in RUN; about 12 V means the jumper is still in | 12 V but no alert: the module does not detect a welded RUN contact on this car. Find out why, and do not rely on the guard. A jumper left in acts as a welded RUN contact |
| Healthy-start listen | Starter fuse out, car asleep, 10 starts, waiting out the 60 s cooldown after each | 10 of 10 pass the listen, no false "car awake" | Widen the window (`listen_ms`) |

### The three runs

**The proven starter fuse stays out.** A test build ties its heartbeat stop or KILL to the START-on moment. The verdict reads the START wire only and says nothing about M and RUN, so meter those too (M output = the bypass box supply lead). Put the meter on the START wire, through a 10 kΩ resistor at the wire end, with MIN/MAX, or film it. Car asleep, feet off the brake. Run `python3 scripts/bench.py start`. After each run, read the longest supervisory gap with `sense`.

| Run | Build and do | Pass | If not |
|---|---|---|---|
| 1: KILL alone | `test-kill-1s,test-single-path`, built with `cargo +esp waveshare --features ...`. KILL comes 1.0 s after START-on | `test: PASS, START wire dead N ms after the stop`, **N <= 1000**. START wire <= 1 V, M output 0 V | Do not crank |
| 2: heartbeat alone | `test-hb-starve,test-single-path`. GPIO 4 stays an input | Same line, **N <= 3500**; about 600 to 3100 ms, never 0. No `test: KILL sent` | Do not crank |
| Either run | A stop that has not acted 5 s after START-on brings in the other path | **Any fallback is a FAIL** | Do not crank |
| Either run | `NO VERDICT` | Not a pass | Read the reason and repeat |
| 3: both stops | `test-kill-1s,test-hb-starve,test-crank-cap-3s`, the exact build of the first crank. One `start` | All lines below, in order | Do not crank |

Run 3, in order (`t=` in the log is in ms):

1. `self-test: expander stopped answering N ms after the heartbeat stopped`, N from 1200 to 3800 (the firmware itself accepts up to 5000). A smaller N is safe, but the crank test could then not show KILL working: find why.
2. `test: START on`, then `test: heartbeat stopped for 5500 ms`.
3. `test: START off` after about 0.5 s.
4. `test: KILL sent` 1.0 s after START-on, then `NO VERDICT ... the supervisor released START first`, `expander: no answer` (KILL), `expander: answers`.
5. `expander: no answer` a second time, at most 3.8 s after START-on (heartbeat).
6. `expander: answers` again once the 5.5 s are over, every relay off throughout.

With `start_mode` `HoldUntilRunning`, lines 3 and 4 differ: there is no `START off` at 0.5 s, START goes off with KILL at 1.0 s, and the verdict reads `NO VERDICT, START wire dead N ms after KILL`. Both `no answer` lines are still required.

A missing second `no answer` means the heartbeat stop did not act. Only one `no answer`, later than 0.1 s after `KILL sent`, means KILL did not act. **Either way do not run the first crank.**

### More dry checks, same setup

Starter fuse still out. Make or open any wire with the module unpowered. Several of these need another build.

| Do | Expect | If not |
|---|---|---|
| Both `hb` and `kill` runs: after the stop | `log:` lines continue about 3 s; rpm becomes None; `last_hs_ms_ago` grows once RUN is unpowered | |
| Run 2, brake about 0.3 s after START-on | `NO VERDICT`; `sense` then shows `heartbeat: running`, `kill: released` | |
| Run 2 with I2C held low, brake right after START-on | Every output off once the test ends | |
| `test-kill-1s` with the START sense wire open | `test: NO VERDICT, the session ended before the stop`, with StartSenseFault and an `alert:` line. This latches a fault: reconnect, then `clear` | |
| `test-kill-1s,test-single-path,test-crank-cap-3s`, IO4 wire lifted after the self-test. Exception to the rule above: the module stays powered. Put the wire on a pull-off jumper beforehand, pull it by its insulation as soon as the `self-test:` line prints, and unpower the module before refitting | At about 3 s: FAIL printed, all relays drop. Then refit the wire and run `kill`, `release`: `held, the expander stopped answering` | |
| `countdown`, with Ctrl-C during the lead, during the count, after `start 1`, and during a self-test | Each time `stop:` prints (`stop: Confirmed`), no further `start` | Do not use the countdown |
| `countdown` | The computer says "crank" at least about 0.5 s before the START relay clicks | |

**Before the starter fuse goes back in:** flash the run 3 build again, run `sense`, and read `TEST BUILD ["kill-1s", "hb-starve", "crank-cap-3s"]`, with no `single-path` (a single-path build holds START on). Confirm `latched fault: none`.

## 5. First real cranks

### Rules (for every start, and for cranks with the fuel pump fuse out)

- Outdoors, P, parking brake, wheels chocked, one person. Sleeves and hair tied back, hands clear of belts and fan.
- Depressurise the fuel line first: fuel pump fuse out, crank on the key in 3 s bursts until it fires and dies, then once more: it must not fire.
- Key cranks: 3 s at most, 30 s rest, foot on the brake.
- Module cranks: daily key out of the car, **feet off the brake** (a press is a KILL).
- Never use `out start on` with the starter fuse in: it is not a session, has no stop test, and only its own time limit ends it.
- Do not send lock, unlock, trunk or panic with the first-crank build.
- Disconnecting the battery negative is never a stop while the starter turns.

**Stop ladder.** Go down until it stops.

| Order | Stop |
|---|---|
| 1 | Brake pedal, or KILL or Stop from the app or computer. The test build's own KILL and heartbeat stop |
| 2 | Not ended 1 s after KILL, or engine still running: unplug the module's OBD cable (all coil power) |
| 3 | Still running: pull F1 (also covers a welded master relay). Refit only when the fault is found |
| 4 | Starter still turning: pull the proven starter fuse |

### First crank, and pulse or hold

Only after all three runs of section 4 passed, with the run 3 build. Starter fuse back in; fuel pump fuse out and the line depressurised. After the last crank with the pump fuse out and before the first live start, read and save the stored fault codes. The app can send Stop only if this build has your real `RSTART_*` values; otherwise Ctrl-C on the countdown sends the stop.

| Step | Do | Expect | If not |
|---|---|---|---|
| 1 | Film the dash, record sound. Stand by the starter fuse with a puller, with the computer within reach: from there your first stop is Ctrl-C, then the starter fuse. The brake, the OBD plug and F1 are at the driver's seat. Run `python3 scripts/bench.py countdown` (20 s spoken lead, 3 starts 30 s apart; needs all three features) | The starter is heard; log shows START sense high | Stop: wiring or fuse |
| 2 | Read each try | `NO VERDICT ... released START first` is normal. If `test: KILL sent` appears, KILL counts only if `expander: no answer` comes **twice**, the first within 0.1 s, with `answers` between | One `no answer` = heartbeat alone: KILL failed. Stop. If the log says the session ended before the stop, something else ended it |
| 3 | If you send a start by hand, wait at least 15 s after the last crank | No refusal | Refused: run `sense`. With `latched fault: none`, wait 60 s and try again. With any latched fault, stop: pull the starter fuse and find and fix the cause before `clear`. It can mean a welded START contact |
| 4 | One more try, Stop from the app | Crank ends. This build ends the crank by itself, so this does not test Stop | Stop ladder |
| 5 | Note whether the radiator fan starts | | |

Decide from the results:

| Result | Then |
|---|---|
| Crank runs past 0.5 s | Keep **Pulse** |
| Crank stops at about 0.5 s | **Hold**: **pull the starter fuse again**, set `start_mode` to `HoldUntilRunning`, rebuild with the same three features and repeat run 3. Refit the fuse only after it passes, then repeat the crank test. The log then says `NO VERDICT, START wire dead ... after KILL` |
| Crank ends within 1.0 s of KILL, 3 of 3 | Abort works as designed |
| Crank runs on to about 10 s or the engine computer's limit | A crank cannot be cut short. Use one 0.5 s request only, never hold. Accept that risk or do not use remote start. No live start by this plan and no in-gear test |
| Crank never ends, or starter runs with RUN and START removed | **Do not use the start function.** Pull the starter fuse |

### Then, in order

Go on only if the crank ended within 1.0 s of KILL, 3 of 3. Fuel pump fuse still out:

| Step | Do | Expect | If not |
|---|---|---|---|
| Dry crank | Bench build, one start | One crank that ends by itself within 10 s, no retry (the module's own cap is 5 s). Cooldown 60 s; wait 90 s | Still cranking at 10 s: stop ladder |
| Brake kills a crank | Bench build. Start, press the brake while it cranks | Everything drops at once. About 3 s later the log shows `alert: Fault(UnauthorizedBrakeAbort)`, and no `CrankFailedNoRpm` | Do not go on |
| Crank in gear | Run 3 build. Parking brake, chocks. One start each with the selector in D, R, each low position, N, then P; brake released when the start is sent. First learn from the owner's manual how to leave Park with no key and no foot on the brake. `heartbeat stopped` also prints on refused tries: only `test: START on` means START was on | No `test: START on` and no crank in D, R, low **or N** (any gear reading other than Park ends the session), and each of those tries prints `alert: Fault(UnauthorizedBrakeAbort)` with the brake released. A refused start or `StartAbandonedCarAwake` is no result: wait and repeat that position. Cranks in P | Cranks in a drive gear: press the brake, **the start function is blocked**. START on in any position but P: the module is not reading the gear; find out why |
| KILL crank on final wiring | Run 3 build, one start, Stop from the app or computer | Ends within 1 s. The build ends the crank by itself, so this does not test Stop | Stop ladder |

Then the live starts:

| Step | Do | Expect | If not |
|---|---|---|---|
| Refit fuses | Fuel pump fuse, starter fuse, F1 and the 3 A F_BOX fuse in; any test jumper removed | Car starts on the key | Do not go on |
| First live start | `test-run-cap-30s` build (run ends 30 s after START release). Outdoors, P, parking brake, chocks, daily key out of the car, spare key in the bypass box, alone in the driver's seat, feet off the brake. Start; watch the theft light. This build arms no test stop on START: use the brake, Stop, then the stop ladder | Engine runs 10 s or more, light out, no new network (U) fault code. About 30 s after START release it stops by itself (`test: 30 s run cap`) and the dash behaves as key off | Flashing light or quick stall with power held: the immobiliser bypass fails on this car. Still running after the cap: stop ladder. A relay, reset or supply event before the stall: wiring fault, fix and repeat |
| Real start | Bench build, one start, count crank seconds | Starts, theft light out, runs past 10 s | Theft light flashes or dies within 2 s: bypass problem |
| Stop stops the engine | Bench build. Run 1 min, press Stop in the app. Start again, run 1 min, `python3 scripts/bench.py stop` | Each time the engine stops within seconds and the dash behaves as key off; `bench.py stop` prints `stop: Confirmed` | Stop ladder. Do not use remote start until fixed |
| Brake stops engine | Run 1 min, press brake | Engine stops; outputs off within 100 ms of the brake edge | Unplug OBD |
| Module power lost | During a remote run pull the module's logic fuse F2, or the OBD plug. With it still out, do 3 key starts. Refit and check the module boots | Relays drop within 1 s, engine stops; 3 of 3 key starts | Stop ladder |
| Takeover | Start, put the key in, turn to RUN (not START), press brake. After 5 s type `sense`, then key off. Do not drive; wheels chocked | Engine keeps running on the key, `sense` shows `state: DrivingKey`, and the engine stops at key off | Engine stops at the brake: restart on the key and find out why. Engine runs on after key off: the module never let go. Stop ladder |
| After any session | Look at the dash | Behaves as key off | Stuck relay: unplug OBD |

## 6. In the car

**Do every test in the car with rests off first, as the build is now.** Then a fault has only one possible cause. The tests with rests are at [the end of this section](#with-rests).

| Area | Do | Expect | If not |
|---|---|---|---|
| Gear frame | First remote start. The firmware does not print the byte: watch for a session ending as a takeover just after RUN with brake released and speed 0. Then, parking brake on, wheels chocked, engine running remotely, key in RUN, shift from P to N only, never to R or D | Stays running while in Park. On shift: KILL, engine runs on the key, state driving, no alert. The brake needed to leave Park is itself a takeover, so use the shift-lock override to tell the two apart | A takeover in Park at wake-up: the gear byte is not `DD` |
| Bypass wake | First real start | The bypass trigger does not wake the engine bus | Every start ends StartAbandonedCarAwake just before RUN |
| Key-off | Drive, key off, watch the log. Also brake during a remote run with no key | DrivingKey to Parked in about 6 s (if frame `0x201` keeps coming: once battery is under 13.2 V for 5 s plus confirm). Brake: Parked and UnauthorizedBrakeAbort | |
| Parked listen | Park, module fitted. Note whether CAN goes off and the buses go quiet. Lock or unlock while asleep | Powering the boards (170 ms every 5 s) does not wake the bus. CAN goes off 5 s after the last frame. The change is seen, 10 times out of 10 | Set `can_parked_sample_interval_ms` to 0. This also stops the one-off listen a command asks for, so Trunk may be refused while CAN is off |
| Frame gap | Car awake: lock it with the fob, `sense` a few times while the buses talk, and again while they go to sleep | `longest gap between frames` under 130 ms. It counts both buses together | Set `can_parked_sample_ms` to 250 |
| Parked current | See [Parked current](#parked-current) | Car and module together 60 mA or less | **Unplug the OBD cable for long parks** until this is fixed |
| Buses | `sense` with the car awake | `body bus frames: N (set for a 8000000 Hz crystal, 125000 bit/s)`, N rising; lock and door state update; RPM and speed resume within one tick after a flash erase | Check crystal, bit rate, wiring |
| Engine speed, listen only | Bench build with `RSTART_HS_CAN_LISTEN_ONLY=1`; the boot text says `engine bus: listen only`. Idle in P on the key, `can on`, `sense` | `rpm: N` near the gauge, `speed: no reply`. Key in RUN with the engine off: `rpm: 0` | Frame `0x201` differs on your car: set `hs_id_rpm` to `None` |
| CAN harm | Idle 10 min with the module connected; compare fault codes before and after | No new U code, no new warning lamp, no bus-off | Stop; unplug |
| Trunk | From the app after the car has slept some minutes; repeat with a low battery (12.0 V over 30 min) | Works first try | |
| Start reporting | Remote start | App shows running, countdown and Extend within seconds; snapshot each minute | |
| Battery reminder | After the live starts of section 5, outdoors. Park for 24 h with a temporary build whose `vbat_remind_cold_mv`, `vbat_remind_mild_mv` and `vbat_lockout_clear_mv` are above the level of your battery. Then **Start Car** on the notification, also from Notification Center | One reminder. The app opens, asks for Face ID once, and a 30 min run begins. With fuel under 10 % there is no button | Do not rely on the button |
| Last notice and shutdown | Outdoors, after the row above and only with a calibrated reading. Temporary build whose `vbat_hibernate_mv` and `vbat_lockout_clear_mv` are above the level of your battery, with short times. Let one hour pass without a tap. Then start with the key and drive for 20 min | One notice, then "Car is asleep" in the app. Key and fob work as before. The module is back within about 15 min of the start. A tap on the old notice starts nothing | Unplug and plug in the OBD cable. Unplug it for long parks |
| Unlocked reminder | Set 3 min; Park, key on 5 min, off, leave unlocked, doors closed | Push within about 6 min of key-off | |
| Lock state | Key off, get out, lock within 1 min | App shows Locked in seconds (about 1 min if GPS is fixing); no reminder. Left unlocked: one push | |
| Lock state without a body bus | MCP2515 not fitted. Lock from the app; press the brake; park again and wait for the reminder; walk 100 m away with "Lock it" on | "Locked from the app at" and the time; then "Lock state unknown"; "Check your car is locked"; one press of Lock, and "Locked your car" | The horn sounds: two presses came within 3 s |
| Lock press heard | MCP2515 not fitted, car asleep. Lock from the app and wait 1 min. Then, 2 min later, unlock with your own fob. Repeat with the door switch, and with a door | "Locked from the app at" and the time stays; after your own fob "Lock state unknown" within seconds | Unknown already after the press: the car takes longer than 20 s, change `own_wake_window_ms` |
| No coverage drive | Antenna off or SIM out; drive (or simulate) across a reconnect attempt | Right start time, duration, distance quality, fuel from MAF (mass air flow); one Parked alert; safety timing and stack fine | |
| No GPS | Drive, park without GPS, restart module | Old place marked possibly out of date; new fix tried about 15 s after parking | |
| GPS antenna power | Before the board goes into the case: adapter on the GNSS socket, no antenna on it. Meter on DC volts from the centre to the outside of its SMA end. Do not probe the tiny socket on the board, and do not let the probe join the two | As the board comes: about 3.3 V all the time, which the firmware cannot switch off. With the [antenna wire](build.md#optional-antenna-wire-on-io2): 3.0 V or more during a search, 0 V otherwise | 0 V during a search: an active antenna hears nothing. First [make it search](build.md#optional-antenna-wire-on-io2). 3.3 V all the time with the wire fitted: R69 is still in place. **Unplug everything at once** |
| Signal | At the mounting spot and usual parking spots: LTE attach time, GNSS fix time (a search lasts at least 60 s with a relay session and 90 s without). With the case closed | Both work | Move the antenna |
| History | After a later storage erase on the bench, make one trip | Shows beside older trips | |

### Parked current

Every expected value here is calculated from datasheets. Nobody has measured this board. Do the rows in this order.

**Put a fuse in the meter lead**, 10 A or less and never more than the range you use: many meters have none on the 10 A range. **With the meter in line never crank, send Start, lock, unlock or open a door.** That can pull more than the fuse and the meter take.

**In the battery's negative lead (rows 1 and 7):** key out and in your pocket, hood open, doors closed. Set the meter to 10 A DC, with its lead in the 10 A socket. Take the negative clamp off, and join the clamp and the battery post through the meter with clips, not with probes that you hold. Never touch the positive post with a clip or a tool. The current is high at first and falls as the car goes to sleep. Read it after 60 min. If the fuse blows, find out why and never fit a larger one. The clock and the radio may lose their settings. Afterwards take the meter off, put its lead back in the volts socket and refit the clamp.

**In the module's 12 V lead (rows 2 to 5 and 8):** put the meter in series with F2, with F2 left in, on a range that takes the peak while the modem sends. A resistor of 1 ohm there and millivolts across it do the same: 1 mV is 1 mA. Leave USB out while you read, because it feeds the module too.

| Row | When | Do | Expect | If not |
|---|---|---|---|---|
| 1 | Before all else, no module needed | Battery label (type, date) and a battery test at a shop. Then the car alone, 60 min | A good battery. 12 to 50 mA | Weak: replace it, which helps more than any soldering. Over 50 mA: find the car's fault first |
| 2 | Module at 12 V, not joined to the car's wires | `rest probe 5 off`, GPS antenna unplugged | About 4 mA, 5.5 at most. 2 to 3 more if the voltage at the battery holder's + jumps | Over 5.5: a newer `esp-hal` before any rest in the car |
| 3 | The same | `rest probe 5` with the modem connected. Read after the first minute | About 3 mA more than row 2 | **6 mA more, or over: [R88](build.md#optional-take-r88-out) may come out.** Less: leave it |
| 4 | The same, only without the antenna wire. With it the antenna has no power between searches | GPS antenna plugged in | 4 to 5 mA more | Compare with the millivolts across R69 |
| 5 | The same | Power off, take the LTE antenna off, power on. 10 min, no probe | Unknown. Write it down | Far over 40 mA: the search for a network needs a limit |
| 6 | Before you trust any battery level | `sense` and the meter at 12.0, 12.4 and 12.8 V | Within 0.03 V | Set `VBAT_CAL_*` |
| 7 | In the car, all tests passed. With rests off, and again once rests are on | Row 1 again with the module plugged in | Row 1 plus the module's own current. **60 mA or less together** | Much more: the module keeps the car awake |
| 8 | As row 7 | The module's average over 24 h parked, from a meter that keeps an average and does not switch itself off. Without one, read it for 10 min at several times of the day | At most 25 % over [the calculated value](architecture.md#parked-current) for your keepalive, with rests or without | With rests, look at the share of time asleep in `sense` |

To pull USB out during a probe: plug in USB, then OBD, start the probe, then unplug USB. Afterwards plug USB in and type `rest`. Opening the port may restart the board, and that loses the result.

**Until rows 7 and 8 have passed for the build that stays in the car, unplug the module when the car will stand for more than 3 to 4 days in winter.**

### With rests

Only after the [sleep tests](#sleep-tests) and every other row of this section. Bench build, `rest on`. That is off again after every restart.

| Do | Expect | If not |
|---|---|---|
| Car asleep. Lock, unlock, and open a door, 10 times each, minutes apart | 10 of 10 seen, each within about 7 s | Rests hide the car's wakes. Leave them off |
| Lock, unlock and Start from the app after 1, 23 and 25 h, with a battery that stays above 12.20 V. Below that the module switches off after 5 h | Answered as without rests: 1 to 4 s for the locks, 2 to 5 s for Start, 15 s at most if no message is lost | Compare with the silence that the carrier allows |
| Turn the key during a rest | `state: DrivingKey` as without rests | |
| Rows 7 and 8 of [Parked current](#parked-current) | As there | |

If anything fails, leave `PARKED_REST` at `false`. Everything else works without rests. Only if everything has passed, set it to `true` in `crates/firmware-esp32s3/src/boards/waveshare.rs` and make a new car build. A bench build still rests only after `rest on`.

## 7. Update over the air

- Image at most 1.5 MiB (one slot). Battery at least 12.2 V. Confirm window 120 s. An update waits while a charger is connected.
- `FIRMWARE_VERSION` is typed by hand and nothing compares it with the signed manifest: check it yourself.
- **Each board takes only its own updates.** The image names its board, `rstart-ble-ota` signs it for that board, and a module refuses the other board's update before it touches its storage. An image that names no board is signed for the LilyGO.
- **Build `rstart-ble-ota` again before the first update of a Waveshare board** (`cargo build --release -p rstart-ble-ota`). An older copy signs only for the LilyGO.
- Never give an image for one board a version number that the other board has used. The relay keeps images by number, for all cars. No code checks this rule.
- `rstart-ble-ota` (the Bluetooth update tool, `crates/rstart-ble-ota`) sends only the car build unless you add `--allow-any-build`. It prints which board an image is for: read that line.
- The bootloader has no rollback: an image that dies very early in boot is never rolled back, so keep USB access.

| Do | Expect | If not |
|---|---|---|
| First update; read the boot line | `Some(Ota1)` | `None`: updates are refused |
| Bench: damage the new slot over USB before the restart. It must be the slot that is **not** running (running `Ota0`: erase one 4 KB block with `espflash erase-region 0x1C0000 0x1000`) | Old version runs, one "rolled back" alert, a second update works | |
| Normal update over the relay | `update: OtaCompleted` only after a relay packet has arrived; an unconfirmed image sends keepalives every 20 s | |
| Offer an update that was built and signed for the LilyGO (parked, on the bench) | Refused as `InvalidSignature`. The running image stays | Stop. Do not update remotely |
| Watch the log when a staged update restarts the module | The modem stops first, 30 s at most, while the safety tick goes on. Then `restart: update staged`. If the key is turned meanwhile: `restart: called off, the car is in use`, and the update waits | The modem lost its supply without a clean stop, which may damage it. Find out why |
| New image with relay unreachable or replies blocked | At 120 s OtaRolledBack and back to the old image | Do not update remotely |
| Relay unreachable, reset 3 times within 120 s each | 4th boot prints OtaRolledBack, old version | |
| Stage with an unacknowledged alert (restart waits up to 60 s), send OtaAbort | No restart; old version after a manual reset | |
| Tap Lock during a cellular download | Download resumes within about 10 s and finishes | |
| Download with car parked | No chunk re-requested; other modem traffic works | |
| Time the last chunk (cellular and Bluetooth) | Expected under 1 s; 5 ms safety tick and heartbeat keep running | |
| Open the Bluetooth window mid cellular download, connect and disconnect | Download continues | |
| Update with no saved parked place and antenna off | No GNSS window in the first 120 s; antenna back before then: confirmed, fix follows | |
| Stage during a (simulated) key drive, then key off; repeat with a rollback due | Restart waits until the trip is closed (about 1 min or the GNSS window); trip arrives and new place is reported | |

## 8. Values still unproven

Core names are in `crates/rstart-core/src/config.rs`; "firmware config" is `crates/firmware-esp32s3/src/config.rs`.

| Value now | Where it is set | What settles it |
|---|---|---|
| Start mode: Pulse, 500 ms | `start_mode`, `start_pulse_ms` | First crank test |
| Crank cap 5 s (hard limit 10 s) | `crank_cap_ms`, `CRANK_CAP_LIMIT_MS` | 1.5 x the longest cold crank |
| Engine running above 13.2 V | `vbat_running_mv` | Meter the battery engine off and running, hot and cold |
| Charging above 13.2 V (CAN requests, key drive, lockout) | `vbat_charging_mv`, two copies; keep them equal | Same readings |
| Trunk presses: 1, seen on one 2009 Focus | `trunk_presses` | Fob test |
| Unlock presses 2, panic presses 1; unlock mode, panic length, whether unlock or trunk stops panic: unknown | `unlock_presses`, `panic_presses` | Fob test in the car |
| Parked listen: 170 ms every 5 s, then 5 s of quiet | `can_parked_sample_interval_ms`, `can_parked_sample_ms`, `can_quiet_after_listen_ms` | Frame gap and parked listen, section 6 |
| Thermistor 10 kohm at 25.0 C | `RSTART_NTC_REF_C_X10` | [Measure your sensor](build.md#57-cabin-sensor) |
| Thermistor beta 3950 K | `ntc_b` | Compare with a thermometer at two temperatures |
| No battery calibration | `VBAT_CALIBRATION`, firmware config | Meter and log at 12.0, 12.4 and 12.8 V, within 0.03 V. Otherwise set `VBAT_CAL_*`. **Without this the reminder and every other battery level mean little** |
| Battery reminder: 12.40 V in the cold (-5 °C), 12.25 V when mild | `vbat_remind_cold_mv`, `vbat_remind_mild_mv`, `vbat_cold_c_x10` | Watch them over a winter, after the calibration |
| Last notice and deep sleep: below 12.20 V after 4 h, then 1 h. Awake again at 12.40 V. [From published tables](architecture.md#battery), not from this battery | `vbat_hibernate_mv`, `vbat_hibernate_settle_ms`, `vbat_last_notice_ms`, `vbat_lockout_clear_mv` | Calibrate first. Then note over a winter whether the car still starts after the module has switched off |
| Keepalive while parked: 180 s | `normal_keepalive_ms` | [How long the carrier remembers the car](#how-long-the-carrier-remembers-the-car) |
| Rests: off | `PARKED_REST` in `crates/firmware-esp32s3/src/boards/waveshare.rs` | [Sleep tests](#sleep-tests) |
| Low voltage for 30 s before start refusal | `vbat_low_confirm_ms` | A chosen limit; check in cold cranking |
| Parked current: calculated, [about 25 mA](architecture.md#parked-current) as it is now | Not a setting | [Parked current](#parked-current) |
| Signature check time: unknown | Not a setting | `sense` gap after a signed Extend |
| Modem waits: 20 s off before a start, 5 s from `AT+CPOF` to the supply cut, 150 s for a connection attempt, searches of 60 and 90 s: from manuals and other users | The constants at the top of `crates/firmware-esp32s3/src/sim7670g.rs`; shared waits in `ModemTimingConfig` in `crates/firmware-esp32s3/src/at.rs` | Modem table, section 3 |
| Carrier idle time: assumed 65 s | `crates/rstart-sim/src/net_sim.rs` | Modem table, section 3 |
| Console at 921600 baud, so that printing does not hold up the 5 ms safety tick | `CONSOLE_BAUD` in `crates/firmware-esp32s3/src/boards/waveshare.rs` | Longest supervisory gap in `sense` |

These values come from a 2009 Focus SE sedan and one CAN board. Check them on yours: MCP2515 crystal 8 MHz and body bus 125 kbit/s (firmware config), Park byte `DD`, lock bit `0x385` byte 1 bit 0x20, wake wait 10 s, quiet window 60 s after a drive and 5 s after a listen (core config).

## 9. Before the module stays in the car

- Flash the car build and check the slot line as in section 1. The boot line (`python3 scripts/bench.py log`) must read `rstart firmware v1 boot, RSTART-BUILD:car, RSTART-BOARD:waveshare`, `sense` must get no answer, and there must be no `TEST BUILD` line. **No test build stays in the car.** For a Wi-Fi build it reads `RSTART-BUILD:wifi-dev` in the middle, and the checks below come first.
- A latched fault survives flashing. To clear it: flash the bench build, `clear`, fix the cause, flash the car build again.
- All fuses back, all test jumpers out, spare F1 fuses in the car. Never fit a larger F1.
- Do not burn production eFuses until everything has worked for a long time. It cannot be undone. See [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md).

### The Wi-Fi build in the car

It bridges a time without cellular. All other sections apply to it too. None of this has been tried on a board.

In the parked car, before you build:

| Check | Do | Expect | If not |
|---|---|---|---|
| Network | Join it with a laptop where the module will sit | One password, no sign-in page or user name, 2.4 GHz, better than -70 dBm | Below -80 dBm it is unreliable. It cannot use a sign-in page |
| Relay | From that laptop send UDP to your relay on port 4141, then on 443 | It arrives and the answer comes back | If only 443 works, forward it to 4141 at the relay and build with `RSTART_RELAY_PORT=443`. If neither works, this build is no use there |

On the bench, with `cargo +esp waveshare --features bench,wifi-dev`, 12.5 V and your relay. The cabin sensor works in this build too. If no `wifi:` line comes at boot, see "Bench supply" in the [firmware README](../crates/firmware-esp32s3/README.md#wi-fi-development-build):

| Check | Do | Expect | If not |
|---|---|---|---|
| Join and commands | Boot. Then status and lock from the app, with no car wire connected | `link: wifi`. The command arrives | Read the `wifi:` lines |
| Safety gap | `sense` right after `wifi: joined` of the first join, then after the radio went on and off a few times (`wifi: start took`, `wifi: off`) | Longest supervisory gap below 50 ms. **Above 500 ms the heartbeat stops** | **Do not put it in the car** |
| Memory | Leave the access point off overnight, longer if you can. The radio goes on and off every 33 minutes | `heap free` in the `wifi: off` lines does not keep falling | Do not leave it in the car |
| Radio off while in use | 10 times: join, send a command, then let a (simulated) key drive switch the radio off, and end the drive | After the next `wifi: joined` there is always a `link: wifi` | Do not leave it in the car |
| Wrong password, network lost and found, relay stopped and started | One after the other | No restart. It connects again by itself | Find the cause |
| Lost during a run | Switch the access point off during a (simulated) remote run, then on again | The run goes on, the session comes back, and Stop arrives | Do not use remote start |
| Current | Meter in the 12 V lead: joined, searching, radio off | Written down. The estimate is 17 mA when joined | Work out how long your battery lasts |
| Overnight soak | As in section 2 | As in section 2 | |

In the car:

- Calibrate the battery voltage first. An error of 0.3 V makes the 12.25 V limit useless.
- Begin with the F1 and F_BOX fuses out, so that the module cannot crank: status, lock and unlock for a few days. Fit them only where the sections above say so.
- Until you have measured the current, unplug the module when the car will stand for more than 3 days. This build never rests.
- Go back to the car build once cellular works.
