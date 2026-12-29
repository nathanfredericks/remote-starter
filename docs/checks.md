# Checks before you trust this software

The software passes its tests on a computer. It has not been run in a car, and its cryptography has not been independently reviewed. Nothing below is proven until you do it on your own board and in your own car (designed for a 2009 Ford Focus SE sedan, automatic). Do the sections in order. Once is enough, on the version that goes into the car.

**GATE: no real crank by the module until every dry stop run in section 4 has passed.**

Rules for every step on the car:

- Outdoors, selector in P, parking brake on, unless a step says otherwise.
- Key in RUN with the engine off for 15 minutes at most, counting back-to-back steps. Then run the engine for 10 minutes.
- Never touch airbag wiring or yellow connectors. Never pull the airbag, ABS (anti-lock brakes), engine computer, immobiliser, body module or cluster fuses.
- Never push a meter probe into the OBD (On-Board Diagnostics) socket.

**If a result differs, at any step: stop, save the log, find the cause. Do not go on.** An "If not" cell adds to this rule.

Words used here: the **expander** is the MCP23017 chip that switches the outputs, and its pin 18 is its `/RESET` line. The **relay**, when it means a server, is your relay server. **M** is the master relay. **RUN**, **ACC** (accessory) and **START** are the ignition feeds the module drives. **Heartbeat** is the firmware pulse that must continue for any relay to stay on. **KILL** is the line (GPIO 48) that forces every relay off. **CAN** (Controller Area Network) is the car's data bus. See [architecture.md](architecture.md) and [build.md](build.md) for wiring and fuse names.

## 0. Builds, tools and the relay

Run cargo and `espflash` in `crates/firmware-esp32s3`, with the Xtensa linker on `PATH` (see `esp_tools` in `scripts/check.sh`). Flash any build with the command in section 1, "Flash and first boot", step 1.

Bench console commands in this file, such as `sense`, `hb stop` or `out m on`, are typed from the repository root as `python3 scripts/bench.py <command>`, for example `python3 scripts/bench.py hb stop`. `python3 scripts/bench.py log` shows the log of any build; the other commands need a `bench` or `test-*` build.

A bench or test build made without your `RSTART_*` values uses placeholders and cannot talk to your relay. Set them for every check that involves the relay or the app. A car or Wi-Fi build fails without `RSTART_APN`, `RSTART_RELAY_HOST`, `RSTART_DEVICE_ID_HEX`, `RSTART_DEVICE_STATIC_PRIV_HEX`, `RSTART_SERVER_STATIC_PUB_HEX`, `RSTART_BLE_CLIENT_STATIC_PUB_HEX`, `RSTART_CLIENT_VERIFYING_PUB_HEX` and `RSTART_OTA_VERIFYING_PUB_HEX` (see [PROVISIONING.md](../crates/firmware-esp32s3/PROVISIONING.md)).

| Build | Command: `cargo +esp build --release` plus | Note |
|---|---|---|
| Bench | `--features bench` | USB console. Placeholder keys allowed |
| Car | nothing | No console. Needs the keys |
| Wi-Fi development | `--features wifi-dev` | Also needs `RSTART_WIFI_SSID`, `RSTART_WIFI_PASS`. In the car only after [its checks](#the-wi-fi-build-in-the-car) |
| Dry run, KILL | `--features test-kill-1s,test-single-path` | Section 4 |
| Dry run, heartbeat | `--features test-hb-starve,test-single-path` | Section 4 |
| First crank | `--features test-kill-1s,test-hb-starve,test-crank-cap-3s` | Sections 4 and 5 |
| First live start | `--features test-run-cap-30s` | Section 5 |

Every `test-*` feature turns on `bench`. None builds with `prod-secure`. `test-single-path` cannot be combined with both stops.

Set up the relay before the new firmware talks to it:

| Do | Expect | If not |
|---|---|---|
| Deploy the relay first. It also works with older firmware, and new firmware needs its keepalive answers | It runs | Do not flash |
| Once, on an existing data folder: `chmod -R go= <data_dir>` | Old files become private | |
| Set `online_window_secs` to 1300, or remove it | A parked car stays "online" between keepalives (every 3 min) | App shows offline |
| Start the relay | It refuses, with the reason, on: unreadable data file, unknown argument, example token, empty APNs (Apple Push Notification service) id, `jwt_cache_ttl_secs` outside 1200 to 3600, `apns_timeout_secs` 0 | Fix the config |
| Make the service manager restart it on exit | The relay exits with an error when one of its servers stops | Fix the service |

## 1. First flash (board on USB only, no car power)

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
| 1 | `espflash flash --monitor --flash-size 16mb --partition-table ./partitions.csv target/xtensa-esp32s3-none-elf/release/firmware-esp32s3` | Boots and logs `rstart firmware v1 boot, RSTART-BUILD:bench` | Fix the command. Keep `--flash-size 16mb`: the log partition ends above 4 MB. |
| 2 | Read the boot lines | `offline log: 0 alerts, 0 records held` and `state: alert epoch N (saved)`. N is random after an erase | `state store unreadable`: on a first install only, repeat the erase |
| 3 | Read the settings lines | Relay host and port, APN (cellular access point name), device id, calibration, 8000000 Hz crystal, 125000 bit/s and antenna option are as intended. A bench build lists each placeholder | Rebuild |
| 4 | Read the update line | `update: running from Some(Ota0)` | `None`: every update will be refused. Fix before anything else |
| 5 | Press RESET twice | N rises by 1 each time | State is not being saved |
| 6 | Power cycle | `reset reason: Some(ChipPowerOn), crashes in a row: 0` | Find the reset cause |

## 2. Do these first

| Check | Do | Expect | If not |
|---|---|---|---|
| Running slot | Section 1, step 4 | Not `None` | No updates possible |
| Update confirm and rollback | Section 7 | Confirmed by a relay packet; rolls back without one | Remote updates are not safe |
| Crash drops outputs | Temporary build that crashes with an output on: once by panic, once by illegal load, once by stack overflow | Output drops at once. `*** PANIC:` and addresses print. Back in about 1 s. Reset reason CoreSw, crash count 1, 2, 3, then REDUCED MODE. No output comes on between reset and the boot KILL (scope or meter; `/RESET` may rise) | Safety fault. Do not connect to the car |
| CAN rail off | `can off`; measure 3V3_CAN and GPIO 11, 14, 17, 47. Then `can on` | All near 0 V when off (a short blip about every 5 s is the parked listen). Both buses receive when on | The boards are being powered through their data pins |
| Overnight soak | Bench build with real `RSTART_*` values, with the relay, over a fitted SIM (adding `wifi-dev` instead is untried). `sense` at the start and in the morning | No restart, relay shows online, longest supervisory gap below 500 ms | Find the stall or reset |
| Gear frame | Only possible at the first live start (section 6) | Frame `0x230` byte 0 reads `DD` in Park from the moment RUN goes on | Any other value ends every remote start |

## 3. Board checks on USB

**Do these before the module is installed. No car wire may be spliced to it, and the constant (battery) lead must not reach any car wire.** On an installed module, `out m on`, `out run on` and `out start on` can crank the engine.

- Relay, fob, sense and CAN checks need 12 V power as well as USB.
- Before the controller board is ever powered from 12 V, meter the regulator output: 4.75 to 5.25 V.
- If the reset line does not fall on `hb stop` and on `kill`, do not go on to car power.
- A `start` on the bench is refused with `FuelUnknown` until the module has read a fuel level once. It only reaches START when the engine computer (or a CAN source standing in for it) answers 0 rpm and speed 0, and the START wire is fed and sensed. Without these, leave those rows until the module is installed and do them in section 4, after the rows "Starter fuse out" and "Fit F1 and F_BOX". Rows that need the engine to run on a remote start wait until the live starts of section 5 have passed. Never refit the starter fuse for a row in this section.

### Heartbeat, KILL, console

| Do | Expect | If not |
|---|---|---|
| `sense`; meter on expander pin 18 | `expander: answers`, `reset line (pin 18): high`, about 3.1 V | Check expander supply, address pins, I2C wiring |
| `hb stop`, then `hb start`, five times | Pin 18 low and `expander: no answer, N ms after hb stop`, N under 3500 | Check the heartbeat capacitors and diodes. C1 becomes 1 uF |
| `hb stop` twice within 1 s | Second says `heartbeat: already stopped`; one decay time printed | |
| `kill`, then `release` | `kill: held, the expander stopped answering after N ms`, N near 0; relays drop | `FAILED and released`: GPIO 48 to pin 18 is open |
| `hb stop`, wait for silence, `kill` | `held, but NOT CHECKED`. Then `release`, `hb start`, wait for `expander: answers`, `kill`: normal result | |
| With one relay on, lift the GPIO 48 wire, `kill` (if you can) | `FAILED and released ... outputs switched off over I2C`; relay drops. `sense` while KILL is held shows the reset line as not measured | |
| `out m on`, `out run on`, `out acc on`, then paste `python3 scripts/bench.py --wait 0.5 out start on && python3 scripts/bench.py hb stop` | All four relays drop within 3.5 s | Do not go on |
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

### Bus and fault injection (loads disconnected)

| Do | Expect | If not |
|---|---|---|
| Pulse expander `/RESET` low during a session (`kill` does not test this) | Outputs off and stay off, ExpanderBusFault alert, fault cooldown | |
| Same during a parked Unlock | Press not reported done; alert; no further press | |
| Parked, I2C disconnected or expander in reset, send Lock | ExpanderBusFault alert at the relay, cooldown | |
| Hold SCL, then SDA, to GND through a small resistor | Gap about 25 ms (SCL), up to about 80 ms (SDA). In a session, brake-to-KILL about 100 ms (SDA may reach 150, an estimate). Boot with each line held reaches the main loop with no watchdog reset | |
| 12 V on brake input: send start, press about 0.5 s while the expander is silent in the self-test | HandingOff with Takeover right after the self-test; M never on. An untouched start reaches AwakeCheck | |
| Reset during a simulated drive above 5 km/h | Seen as a key drive within 15 s; trip arrives as incomplete with no start place | |
| Reset within 15 s of a simulated key-off | Location unknown (not the old place); new fix about 15 s later. A wake from low-battery sleep opens no GNSS (satellite positioning) window | |
| Parked board with a saved fix: restart | Parked age matches the real fix time once the relay sends the time | |
| Never-fixed board (no GNSS antenna, erased store): simulated drive with fuel level, restart | Fuel level, odometer, economy kept; start not refused with FuelUnknown | |
| Many unsent trips, then a full record log; `sense` | Longest pass acceptable (up to 31 records per save); gap below 500 ms | |
| Signed Extend during a session; `sense` | Gap below about 50 ms | Consider a higher CPU clock after measuring parked current |
| Temporary build that panics soon after boot | Reason CoreMwdt0 or CoreSw, count 1, 2, 3; 4th boot REDUCED MODE: lock and start refused, relay and updates still work. A power cycle ends it, as does the module's own restart after 1 h. After a good update, count is 0 | |
| Update to a build that panics soon after boot | After its 4th boot the old image runs, without the reduced line; app shows "Firmware rolled back" | |

### Lab supply as the battery

| Do | Expect | If not |
|---|---|---|
| 11.4 V for 40 s after boot, then 12.5 V | Start refused LowBatteryLockout, then accepted | |
| 12.0 V for 31 min, 11.75 V for 1 min, reset; then 12.5 V for 30 min, reset | Alert at 12.0; start refused; then not refused for battery | |
| Below 11.6 V | Exactly one alert per 4 h sleep cycle | |
| 11.5 V for 30 min; raise above 13.2 V while alerts await acknowledgement | `battery: charging or recovered; not going to sleep` | |
| Rest voltage, no CAN: send an update. Repeat above 13.2 V with no fresh speed 0 | First accepted and restarts; second refused OtaUnsafeState, pending restart waits until voltage drops | |
| 12.3 V after a lockout, enable Bluetooth update | Radio advertises the full 5 min | |
| Boot after a low-battery sleep | `pmu: ok`, modem comes up | |

### Modem and relay link (SIM fitted)

| Do | Expect | If not |
|---|---|---|
| In turn: no antenna; wrong APN; bad relay name; wrong server key | Network attach (`AT+CGATT?`) fails; `AT+CNCFG` or `AT+CNACT` fails; `AT+CAOPEN` fails; `relay: no valid handshake reply` (relay logs the refusal) | |
| Restart the relay; then GET status | Keepalive right after the handshake; `online: true` within seconds | |
| During a (simulated) remote run make the relay unreachable, then reachable | Link returns during the run; a brake press during reconnect ends it; gap well below 500 ms. After a third failed attempt and the run's end: `modem: off, next attempt in N s` once | |
| Restart a test relay, board parked with a session | `relay: no reply; starting a new session` within about 6.5 min; reconnects about 30 s later | |
| Drop the data connection; note `AT+CARECV` and `AT+CNACT?` answers, also CARECV with no data | Session ends after about 2 s (ERROR) or 16 s (silent) | |
| Cut modem power | DC3 at 0 V, ESP32 runs on, next attempt starts the modem (3 s off is assumed enough) | Lengthen the off time |
| Reset only the ESP32 during a GNSS window | LTE attaches afterwards | |
| Time `AT+CASEND` to `>`; send one with no payload | Modem leaves input mode about 5 s after the prompt; latency under 1 s (manual figure, not measured) | Change the assumption |
| Relay sends two datagrams back to back; read `+CARECV` lengths | Record them. Whether two datagrams can arrive in one read is unknown | If they merge, the receive code needs work |
| Send commands 30, 90 and 150 s after a keepalive (`last_seen_ms_ago`) | All arrive. The carrier idle timeout is unknown (the simulator assumes 65 s; the relay holds a command 90 s) | Shorten the keepalive (costs data and battery) |
| Bench build with a short rekey interval (normal 24 h) | Session replaced within seconds, not during a command | |
| No coverage, 10 min rest; measure current | Modem off when the log says so | |
| Relay with an unwritable data folder | New session after about 3, 6, 12, then every 24 min; back to 3 once something is acknowledged | |
| Relay that never acknowledges trips but keeps the session | Trip resent after 30 s, 60 s, 2, 4, 8 min, then every 10 min | |
| Relay has time and log drained; block it, raise an alert, reset within 1 min, unblock | Alert stored with a raised time; push sent | |
| After a real 4 h low-battery sleep | A second, corrected time anchor for that boot in `log_anchors.jsonl` | |
| Relay answers keepalives but cannot store; park after a drive | GNSS window about 90 s after the first alert send; trip has an end place | |
| Ask for a challenge during the parked GPS fix | Answer within seconds of the fix ending, not 15 s later | |
| Make the parked GNSS window fail (cut modem power) | GnssFault; location "may be out of date"; trip with no end fix; odometer and fuel survive a restart | |
| Start remotely, run over 2 min, reset the module | Within about 4 min of reconnect the run shows as aborted with last duration and fuel | |
| No coverage: key off just as a connect attempt starts, where GNSS works | Trip arrives later with an end place | |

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
| 1: KILL alone | `test-kill-1s,test-single-path`. KILL comes 1.0 s after START-on | `test: PASS, START wire dead N ms after the stop`, **N <= 1000**. START wire <= 1 V, M output 0 V | Do not crank |
| 2: heartbeat alone | `test-hb-starve,test-single-path`. GPIO 48 stays an input | Same line, **N <= 3500**; about 600 to 3100 ms, never 0. No `test: KILL sent` | Do not crank |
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
| `test-kill-1s,test-single-path,test-crank-cap-3s`, GPIO 48 wire lifted after the self-test. Exception to the rule above: the module stays powered. Put the wire on a pull-off jumper beforehand, pull it by its insulation as soon as the `self-test:` line prints, and unpower the module before refitting | At about 3 s: FAIL printed, all relays drop. Then refit the wire and run `kill`, `release`: `held, the expander stopped answering` | |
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

| Area | Do | Expect | If not |
|---|---|---|---|
| Gear frame | First remote start. The firmware does not print the byte: watch for a session ending as a takeover just after RUN with brake released and speed 0. Then, parking brake on, wheels chocked, engine running remotely, key in RUN, shift from P to N only, never to R or D | Stays running while in Park. On shift: KILL, engine runs on the key, state driving, no alert. The brake needed to leave Park is itself a takeover, so use the shift-lock override to tell the two apart | A takeover in Park at wake-up: the gear byte is not `DD` |
| Bypass wake | First real start | The bypass trigger does not wake the engine bus | Every start ends StartAbandonedCarAwake just before RUN |
| Key-off | Drive, key off, watch the log. Also brake during a remote run with no key | DrivingKey to Parked in about 6 s (if frame `0x201` keeps coming: once battery is under 13.2 V for 5 s plus confirm). Brake: Parked and UnauthorizedBrakeAbort | |
| Parked listen | Park, module fitted. Note whether CAN goes off and the buses go quiet. Lock or unlock while asleep | Powering the boards (400 ms every 5 s) does not wake the bus; the change is seen | Set `can_parked_sample_interval_ms` to 0. This also stops the one-off listen a command asks for, so Trunk may be refused while CAN is off |
| Sleep current | Meter (or mV over 1 Ω) in series with F2, the fuse left fitted, on a range that takes the peak current. 30 min including a modem wake | Added average <= 0.05 x battery Ah / 0.72 mA (45 Ah: about 3.1 mA). **The current estimate is 15 to 30 mA, so expect a fail** | Do not leave it plugged in for long parks until fixed |
| Buses | `sense` with the car awake | `body bus frames: N (set for a 8000000 Hz crystal, 125000 bit/s)`, N rising; lock and door state update; RPM and speed resume within one tick after a flash erase | Check crystal, bit rate, wiring |
| Engine speed, listen only | Bench build with `RSTART_HS_CAN_LISTEN_ONLY=1`; the boot text says `engine bus: listen only`. Idle in P on the key, `can on`, `sense` | `rpm: N` near the gauge, `speed: no reply`. Key in RUN with the engine off: `rpm: 0` | Frame `0x201` differs on your car: set `hs_id_rpm` to `None` |
| CAN harm | Idle 10 min with the module connected; compare fault codes before and after | No new U code, no new warning lamp, no bus-off | Stop; unplug |
| Trunk | From the app after the car has slept some minutes; repeat with battery tier low (12.0 V over 30 min) | Works first try (low battery: at latest second) | |
| Start reporting | Remote start | App shows running, countdown and Extend within seconds; snapshot each minute | |
| Unlocked reminder | Set 3 min; Park, key on 5 min, off, leave unlocked, doors closed | Push within about 6 min of key-off | |
| Lock state | Key off, get out, lock within 1 min | App shows Locked in seconds (about 1 min if GPS is fixing); no reminder. Left unlocked: one push | |
| Lock state without a body bus | MCP2515 not fitted. Lock from the app; press the brake; park again and wait for the reminder; walk 100 m away with "Lock it" on | "Locked from the app at" and the time; then "Lock state unknown"; "Check your car is locked"; one press of Lock, and "Locked your car" | The horn sounds: two presses came within 3 s |
| Lock press heard | MCP2515 not fitted, car asleep. Lock from the app and wait 1 min. Then, 2 min later, unlock with your own fob. Repeat with the door switch, and with a door | "Locked from the app at" and the time stays; after your own fob "Lock state unknown" within seconds | Unknown already after the press: the car takes longer than 20 s, change `own_wake_window_ms` |
| No coverage drive | Antenna off or SIM out; drive (or simulate) across a reconnect attempt | Right start time, duration, distance quality, fuel from MAF (mass air flow); one Parked alert; safety timing and stack fine | |
| No GPS | Drive, park without GPS, restart module | Old place marked possibly out of date; new fix tried about 15 s after parking | |
| GPS antenna power | Meter on DC volts across the GPS socket's centre and shield, no antenna fitted. Restart the board and wait for the first search | About 3.3 V during the search, 0 V before and after | The antenna would drain the battery, or hear nothing |
| Signal | At the mounting spot and usual parking spots: LTE attach time, GNSS fix time (timeout 30 s) | Both work | Move the antenna |
| History | After a later storage erase on the bench, make one trip | Shows beside older trips | |

## 7. Update over the air

- Image at most 1.5 MiB (one slot). Battery at least 12.2 V. Confirm window 120 s. An update waits while a charger is connected.
- `FIRMWARE_VERSION` is typed by hand and nothing compares it with the signed manifest: check it yourself.
- `rstart-ble-ota` (the Bluetooth update tool, `crates/rstart-ble-ota`) sends only the car build unless you add `--allow-any-build`.
- The bootloader has no rollback: an image that dies very early in boot is never rolled back, so keep USB access.

| Do | Expect | If not |
|---|---|---|
| First update; read the boot line | `Some(Ota1)` | `None`: updates are refused |
| Bench: damage the new slot over USB before the restart. It must be the slot that is **not** running (running `Ota0`: erase one 4 KB block with `espflash erase-region 0x1C0000 0x1000`) | Old version runs, one "rolled back" alert, a second update works | |
| Normal update over the relay | `update: OtaCompleted` only after a relay packet has arrived; an unconfirmed image sends keepalives every 20 s | |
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
| Parked listen: 400 ms every 5 s | `can_parked_sample_interval_ms`, `can_parked_sample_ms` | Parked listen and sleep current |
| Thermistor 10 kohm at 25.0 C | `RSTART_NTC_REF_C_X10` | [Measure your sensor](build.md#57-cabin-sensor) |
| Thermistor beta 3950 K | `ntc_b` | Compare with a thermometer at two temperatures |
| No battery calibration | `VBAT_CALIBRATION`, firmware config | Meter and log at about 11.5, 12.6, 14.4 V; set `VBAT_CAL_*` if off by over 0.3 V |
| Low voltage for 30 s before start refusal | `vbat_low_confirm_ms` | A chosen limit; check in cold cranking |
| Parked current: estimate 15 to 30 mA | Not a setting | Measure it (section 6) |
| Signature check time: unknown | Not a setting | `sense` gap after a signed Extend |
| Modem data-entry timeout, DC3 off time, carrier idle time: assumed | `ModemTimingConfig` in `crates/firmware-esp32s3/src/sim7080g.rs`; idle time in `crates/rstart-sim/src/net_sim.rs` | Modem table, section 3 |

These values come from a 2009 Focus SE sedan and one CAN board. Check them on yours: MCP2515 crystal 8 MHz and body bus 125 kbit/s (firmware config), Park byte `DD`, lock bit `0x385` byte 1 bit 0x20, wake wait 10 s, quiet window 60 s (core config).

## 9. Before the module stays in the car

- Flash the car build and check the slot line as in section 1. The boot line (`python3 scripts/bench.py log`) must read `rstart firmware v1 boot, RSTART-BUILD:car`, `sense` must get no answer, and there must be no `TEST BUILD` line. **No test build stays in the car.** For a Wi-Fi build the line reads `RSTART-BUILD:wifi-dev`, and the checks below come first.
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

On the bench, with `--features bench,wifi-dev`, 12.5 V and your relay. If no `wifi:` line comes at boot, see "Bench supply" in the [firmware README](../crates/firmware-esp32s3/README.md#wi-fi-development-build):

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
- Until you have measured the current, unplug the module when the car will stand for more than 5 days.
- Go back to the car build once cellular works.
