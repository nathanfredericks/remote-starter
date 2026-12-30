# Module firmware

Embassy firmware for two boards with an ESP32-S3 and a cellular and satellite modem: the Waveshare ESP32-S3-SIM7670G-4G, version 2 (SIM7670G), and the LilyGO T-SIM7080G-S3 (SIM7080G). It holds the drivers and the boot code. The logic and safety rules are in `rstart-core`. It has not been run in a car, and nothing has run on the Waveshare board yet. Before any board goes near a car, work through [docs/checks.md](../../docs/checks.md).

The guides on this branch are for the Waveshare board. For the LilyGO, use [those on the main branch](https://github.com/nathanfredericks/remote-starter/blob/main/docs/build.md).

## Toolchain

The ESP32-S3 needs Espressif's `esp` Rust toolchain. With [rustup](https://rustup.rs) installed:

```sh
cargo install espup espflash
espup install
. "$HOME/export-esp.sh"     # in every new shell: puts the Xtensa linker on PATH
```

Run all commands below in `crates/firmware-esp32s3`. This crate is its own workspace.

## Builds

Name the board every time. The LilyGO is the default, so a command without a board builds for it.

| Board | Command |
|---|---|
| Waveshare | `cargo +esp waveshare` |
| LilyGO | `cargo +esp build --release` |

`waveshare` is an alias in `.cargo/config.toml` for `build --release --no-default-features --features board-waveshare`. Add the build to either command:

| Build | Add | Use |
|---|---|---|
| Bench | `--features bench` | Bench commands over USB (`scripts/bench.py`). Placeholders allowed. Never stays in the car |
| Car | nothing | Takes no commands over USB. Needs every key |
| Wi-Fi development | `--features wifi-dev` | Car build plus Wi-Fi while parked. In the car only for a while and after [its checks](../../docs/checks.md#the-wi-fi-build-in-the-car). The key of the network is in the image in plain text |
| Stop tests | `--features test-...` | Never ship. Feature sets and procedure: [checks](../../docs/checks.md) |
| Crash test | `--features bench,test-crash` | Never ships. Bench build with commands that crash it while an output is on. On USB only. [Procedure](../../docs/checks.md#2-do-these-first) |

Both boards write the same file, `target/xtensa-esp32s3-none-elf/release/firmware-esp32s3`, so the last build is the one you flash.

`prod-secure` is for the eFuse-protected image only ([PROVISIONING.md](PROVISIONING.md)); it does not build with `bench`, `test-*` or `wifi-dev`.

## Settings

They are read at build time (`src/config.rs`). Set them as environment variables. A value from an old shell is easy to lose, so read the settings lines the module prints at boot.

| Variable | Value |
|---|---|
| `RSTART_RELAY_HOST` | Your relay, for example `relay.example.com`. Required |
| `RSTART_APN` | Cellular access point name, from your SIM card's provider. Required |
| `RSTART_DEVICE_ID_HEX` | 16 hex characters. Required |
| `RSTART_DEVICE_STATIC_PRIV_HEX`, `RSTART_SERVER_STATIC_PUB_HEX`, `RSTART_BLE_CLIENT_STATIC_PUB_HEX`, `RSTART_CLIENT_VERIFYING_PUB_HEX`, `RSTART_OTA_VERIFYING_PUB_HEX` | 64 hex characters each. Required. [PROVISIONING.md](PROVISIONING.md) says how to make them |
| `RSTART_RELAY_PORT` | Default `4141` |
| `RSTART_WIFI_SSID`, `RSTART_WIFI_PASS` | WPA2-Personal, 2.4 GHz. Required for `wifi-dev`. A network with a sign-in page or a user name does not work |
| `RSTART_CELLULAR` | `off`: never tries the SIM card, and only Wi-Fi reaches the relay. The modem still finds the parked place. Only with `wifi-dev`. Default `on` |
| `RSTART_HS_CAN_LISTEN_ONLY` | `1`: the module never sends on the engine bus, for a transceiver that cannot. It then knows the engine speed and gear, but not the speed, fuel, coolant and odometer, and cannot start the engine. Default `0` |
| `RSTART_MCP2515_CRYSTAL_HZ` | `8000000` (default) or `16000000` |
| `RSTART_MS_CAN_BITRATE` | Body bus bit rate, default `125000` |
| `RSTART_NTC_REF_C_X10` | Temperature at which your cabin sensor's thermistor measures 10 kohm, in tenths of a degree C (`150` to `350`). Default `250`, which is 25.0 C. [How to measure it](../../docs/build.md#57-cabin-sensor) |
| `VBAT_CAL_READ1_MV`, `VBAT_CAL_TRUE1_MV`, and the same for 2 and 3 | Battery calibration: what the firmware read and what your meter read |

Only a `bench` build may omit a required value. It lists each placeholder at boot.

## Flash

Flashing a module changes what can drive the car. Do it with the board on USB and no car power.

**Never flash the image or a backup of the other board.** Flashing over USB does not check the board. On a new Waveshare board, set the switches CAM, HUB, 4G and USB and the slide switch to OFF before you plug it in the first time ([why](../../docs/build.md#switches)).

**First install only.** These erases wipe the command counter, latched faults, trips and the offline log. Never run them on a module in service. Back up first, and keep the file out of the repository. The backup does not hold the trip and alert log.

```sh
espflash read-flash 0x10000 0x8000 sec.bin
espflash erase-region 0x10000 0x8000
espflash erase-region 0x330000 0x100000
```

Then build and flash. This writes with [partitions.csv](partitions.csv) and opens the monitor. For the Waveshare:

```sh
cargo +esp waveshare --features bench
espflash flash --monitor --monitor-baud 921600 --flash-size 16mb --partition-table ./partitions.csv target/xtensa-esp32s3-none-elf/release/firmware-esp32s3
```

For the LilyGO:

```sh
cargo +esp build --release --features bench
espflash flash --monitor --flash-size 16mb --partition-table ./partitions.csv target/xtensa-esp32s3-none-elf/release/firmware-esp32s3
```

Without `--features` you get the car build. `cargo +esp run --release` builds and flashes in one step, but only for the LilyGO. If more than one port is there, add `--port <path>`.

The first boot line must name your build and your board, for example `RSTART-BUILD:bench, RSTART-BOARD:waveshare`. On the Waveshare the lines before it look like nonsense, because the chip prints them at 115200 baud.

Keep `--flash-size 16mb`: the log partition ends above 4 MB. Then check the boot lines and the running slot as in [checks, first flash](../../docs/checks.md#1-first-flash-board-on-usb-only-no-car-power). After an over-the-air update, a USB flash may still boot the old image, so do not skip the slot check.

## Updates

Each board takes only its own updates. The image names its board, `rstart-ble-ota` signs for that board, and the module refuses any other before it touches its storage.

- Build `rstart-ble-ota` again before the first update of a Waveshare board. An older copy signs only for the LilyGO.
- `FIRMWARE_VERSION` in `src/config.rs` is typed by hand, and an update needs a higher number than the running one. **The two boards must never share a number.** The relay keeps images by number, and no code checks this rule.

## Wi-Fi development build

It joins one network and uses the same relay, app and commands as the car build. Cellular stays as the second way, unless `RSTART_CELLULAR=off`.

- **When it searches:** after parking, after a remote run and at boot, for up to 3 minutes. Without success the radio is off for 2, 10 and then 30 minutes between searches. While driving it is off.
- **When it stops:** 7 days after the last drive, or when the rested battery reads below 12.25 V, until the next drive on the key. The app then shows the car offline. So with `RSTART_CELLULAR=off` a low-battery alert below that voltage does not arrive after a slow drain. The 7 days begin again after a reset. After the deep sleep for an empty battery it stays off, and in the reduced mode after three crashes too.
- **Remote run:** if the network is lost, the engine runs on until its time is over. The module searches all the while, so that a stop can arrive. If the radio was off when the run began, it stays off until the run ends, and a stop can arrive only over cellular. The brake works as always.
- **Without a working modem:** set `RSTART_CELLULAR=off`. Otherwise every try to connect waits for the modem first, for up to about 90 s on the LilyGO and 150 s on the Waveshare, and a stop cannot arrive meanwhile.
- **Bench supply:** without a believable battery voltage, Wi-Fi goes off after 30 minutes, and stays off after a reset too. Give the board 12.5 V. If it has gone off, wait 30 minutes at 12.5 V, then reset the board.
- **Updates:** `rstart-ble-ota` sends only the car build. Flash this one over USB.
- **Secrets:** the image holds the module's private key and the key of your Wi-Fi network, both readable. The key is made from the password at build time and opens that network, but does not tell the password. Never share it. Before the board leaves your hands, run `espflash erase-flash`, and make new keys for its successor.

## Board quirks

Waveshare ESP32-S3-SIM7670G-4G, version 2, from the maker's drawings and other users' reports:

- **Version.** Only version 2 works. On a chip without 8 MB of PSRAM the modem stays off, and one boot line says so.
- **Modem supply (GPIO 21).** High is on. A reset of the ESP32 cuts it. So before a planned restart the modem gets `AT+CPOF` first. It then stays off for 20 s.
- **GPIO 45** is the modem's DTR line and also decides the flash voltage at a reset. It is held low.
- **Console** on UART0 at 921600 baud. A line holds up the 5 ms safety tick while it prints. The driver must stay alive for as long as anything prints.
- **APN.** Some modem firmware changes it while the SIM starts. The driver looks at it after that and corrects it with the radio off (`AT+CFUN=4`). A bench build prints what the modem has stored, before and after the SIM starts, and when the driver writes it. Never use `AT+CFUN=0`: one user's SIM stayed dead until the power was cut.
- **GNSS.** The position comes from `AT+CGPSINFO`, because `AT+CGNSSINFO` is reported to drop a zero.
- **GPS antenna (GPIO 2).** The board feeds the antenna all the time through R69. The firmware drives GPIO 2 high during a search and low otherwise. That matters only after R69 is out and the [antenna wire](../../docs/build.md#optional-antenna-wire-on-io2) is on. **Never fit the wire while R69 is in place.** If the pin reads low while it is on, the search ends with `gnss: antenna cable shorted`.
- **I2C.** The board has no pull-up resistors for the expander. They are on the logic board.
- **The modem never sleeps.** Its serial port would go dead.
- **The processor may sleep, but does not yet.** A parked module can rest for up to 5 s at a time ([how](../../docs/architecture.md#rest-while-parked)). `PARKED_REST` in `src/boards/waveshare.rs` is `false` until the [sleep tests](../../docs/checks.md#sleep-tests) have passed on the board. A bench build has the `rest` commands for them. `src/rest.rs` holds the only function that sleeps, with its watchdog.
- **CAN pins.** While the CAN boards have no power, pull-downs hold their pins. The transmit pin of the engine bus (GPIO 11) has none, because a low level there while the supply falls would send a pulse to the car.

LilyGO T-SIM7080G-S3:

- **Modem PWRKEY (GPIO 41)** goes through an inverting transistor stage. It must rest LOW. A HIGH pulse of at least 1 s presses the key. Held HIGH, it keeps the key pressed.
- **GNSS (satellite positioning) and LTE (cellular)** share the modem's radio and cannot run together. The driver pauses data for a fix.
- **It never rests.** Nothing was built or measured for it.
- **Cabin sensor** is on ADC2 (the second analog converter), which does not work with Wi-Fi. A `wifi-dev` build reports no cabin temperature.

Both:

- **MCP2515** (body bus controller) uses an 8 MHz crystal by default. With the wrong value the chip answers but reads no frame, like a sleeping bus. Check the crystal on your board.

Pins and wiring are in [docs/build.md](../../docs/build.md). The host tests for the drivers in `tests/` run with `scripts/check.sh host`. `scripts/check.sh firmware` type-checks the builds of both boards (the stop tests only for the LilyGO), `image` checks the size and the board name of the finished images, and `ram` prints what each needs.

## Another car

Do not flash this firmware into another model as it is. Follow [Port it to another car](../../docs/architecture.md#port-it-to-another-car).
