#!/usr/bin/env bash
# Runs every check for the relay, the shared crates, the simulator and the firmware.
#
#   scripts/check.sh              everything
#   scripts/check.sh host         tests, simulator scenarios, lints and format on the Mac
#   scripts/check.sh firmware     type-checks the bench, car, Wi-Fi and test builds for the LilyGo,
#                                 and all but the stop tests for the Waveshare
#   scripts/check.sh image        builds the car image for each board and the LilyGo's Wi-Fi image,
#                                 checks that each fits its update slot and names its build and
#                                 board, and prints what RAM it needs
#   scripts/check.sh ram          builds the bench, car and Wi-Fi image for each board and prints
#                                 what RAM each needs
#   scripts/check.sh audit        looks for known vulnerabilities in the dependencies
#
# Nothing here flashes a board or contacts the live relay. The firmware builds use a published
# test key (RFC 8032, test 1), so an image built by this script must never go in the car.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FIRMWARE="$ROOT/crates/firmware-esp32s3"
TEST_KEY="d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
# One application slot (`ota_0`, `ota_1`) in crates/firmware-esp32s3/partitions.csv.
SLOT_BYTES=$((0x180000))
# Firmware built here goes to its own folder: it trusts the published test key, so it must never
# land where the car's image is flashed from.
FIRMWARE_TARGET="${CARGO_TARGET_DIR:-$ROOT/target}/check-firmware"

step() { printf '\n== %s\n' "$*"; }

host() {
  cd "$ROOT"
  step "tests"
  cargo test --workspace --quiet
  step "expander and power chip driver tests"
  cargo test --quiet --manifest-path "$FIRMWARE/tests/expander-host/Cargo.toml"
  # The dry check of the heartbeat alone is another build.
  cargo test --quiet --manifest-path "$FIRMWARE/tests/expander-host/Cargo.toml" --test expander \
    --no-default-features --features bench,test-hb-starve,test-single-path
  # So is the crash test.
  cargo test --quiet --manifest-path "$FIRMWARE/tests/expander-host/Cargo.toml" --test expander \
    --no-default-features --features bench,test-crash
  step "bench script tests"
  PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover --quiet --start-directory scripts
  step "modem driver and update storage tests"
  cargo test --quiet --manifest-path "$FIRMWARE/tests/modem-host/Cargo.toml"
  # The bench build prints more, so it also asks the modem for more.
  cargo test --quiet --manifest-path "$FIRMWARE/tests/modem-host/Cargo.toml" --test sim7670g \
    --features bench
  step "simulator scenarios"
  cargo run --quiet -p rstart-sim --bin rstart_sim -- scenario all
  step "clippy"
  cargo clippy --workspace --all-targets --quiet -- -D warnings
  step "code format"
  cargo fmt --all --check
  local manifest
  for manifest in "$FIRMWARE"/{,tests/*/}Cargo.toml; do
    cargo fmt --manifest-path "$manifest" --check
  done
}

# The folder of the Xtensa linker and its tools.
esp_tools() { ls -d "$HOME"/.rustup/toolchains/esp/xtensa-esp-elf/*/xtensa-esp-elf/bin | tail -1; }

# Runs `cargo +esp` for the firmware crate with test settings and the Xtensa linker on PATH.
esp_cargo() {
  (cd "$FIRMWARE" && PATH="$(esp_tools):$PATH" CARGO_TARGET_DIR="$FIRMWARE_TARGET" \
    RSTART_APN=internet RSTART_RELAY_HOST=relay.invalid RSTART_DEVICE_ID_HEX=0102030405060708 \
    RSTART_DEVICE_STATIC_PRIV_HEX="$TEST_KEY" RSTART_SERVER_STATIC_PUB_HEX="$TEST_KEY" \
    RSTART_BLE_CLIENT_STATIC_PUB_HEX="$TEST_KEY" \
    RSTART_CLIENT_VERIFYING_PUB_HEX="$TEST_KEY" RSTART_OTA_VERIFYING_PUB_HEX="$TEST_KEY" \
    RSTART_WIFI_SSID=test RSTART_WIFI_PASS=testtest cargo +esp "$@")
}

# The LilyGo is the default board; these pick the other one.
WAVESHARE=(--no-default-features --features board-waveshare)

firmware() {
  step "firmware: bench build"
  esp_cargo check --release --quiet --features bench
  step "firmware: car build"
  esp_cargo check --release --quiet
  step "firmware: Wi-Fi development build"
  esp_cargo check --release --quiet --features wifi-dev
  # The build of its bench checks.
  esp_cargo check --release --quiet --features bench,wifi-dev
  step "firmware: test builds"
  esp_cargo check --release --quiet \
    --features test-hb-starve,test-single-path,test-crank-cap-3s,test-run-cap-30s
  # The build of the first real crank.
  esp_cargo check --release --quiet --features test-kill-1s,test-hb-starve,test-crank-cap-3s
  esp_cargo check --release --quiet --features bench,test-crash
  # The stop tests differ in nothing that a board brings.
  step "firmware: Waveshare bench, car, Wi-Fi development and crash test builds"
  esp_cargo check --release --quiet "${WAVESHARE[@]}" --features bench
  esp_cargo check --release --quiet "${WAVESHARE[@]}"
  esp_cargo check --release --quiet "${WAVESHARE[@]}" --features wifi-dev
  esp_cargo check --release --quiet "${WAVESHARE[@]}" --features bench,wifi-dev
  esp_cargo check --release --quiet "${WAVESHARE[@]}" --features bench,test-crash
}

# Where every release build of the firmware ends up.
ELF="$FIRMWARE_TARGET/xtensa-esp32s3-none-elf/release/firmware-esp32s3"

# RAM of the last build: the state of the main task, and what is left for the stack.
show_ram() {
  local task stack
  task="$("$(esp_tools)/xtensa-esp32s3-elf-nm" -S -C "$ELF" | awk '/__embassy_main::POOL/ {print $2}')"
  stack="$("$(esp_tools)/xtensa-esp32s3-elf-size" -A "$ELF" | awk '$1 == ".stack" {print $2}')"
  echo "main task $((16#$task)) bytes, stack $stack bytes"
}

ram() {
  step "firmware: RAM of the bench, car and Wi-Fi development builds"
  esp_cargo build --release --quiet --features bench
  show_ram
  esp_cargo build --release --quiet
  show_ram
  esp_cargo build --release --quiet --features wifi-dev
  show_ram
  step "firmware: RAM of the same builds for the Waveshare"
  esp_cargo waveshare --quiet --features bench
  show_ram
  esp_cargo waveshare --quiet
  show_ram
  esp_cargo waveshare --quiet --features wifi-dev
  show_ram
}

image() {
  step "firmware: Waveshare car image size"
  esp_cargo waveshare --quiet
  check_image car waveshare
  step "firmware: Wi-Fi development image size"
  esp_cargo build --release --quiet --features wifi-dev
  check_image wifi-dev lilygo
  step "firmware: car image size"
  esp_cargo build --release --quiet
  check_image car lilygo
}

# Whether the last build fits its update slot, names itself the build `$1`, and names `$2` as its
# only board.
check_image() {
  local out size marked board
  out="$(mktemp -d)"
  espflash save-image --chip esp32s3 --flash-size 16mb "$ELF" "$out/image.bin" >/dev/null
  size="$(wc -c < "$out/image.bin" | tr -d ' ')"
  marked="$(grep -ac "RSTART-BUILD:$1" "$out/image.bin" || true)"
  board="$(grep -aoE 'RSTART-BOARD:(lilygo|waveshare)' "$out/image.bin" | sort -u || true)"
  rm -r "$out"
  echo "image $size bytes, slot $SLOT_BYTES bytes, $1 build marker on $marked lines, $board"
  show_ram
  ((size <= SLOT_BYTES && marked > 0)) && [[ "$board" == "RSTART-BOARD:$2" ]]
}

audit() {
  cd "$ROOT" # the accepted advisories are in .cargo/audit.toml
  step "known vulnerabilities"
  cargo audit --file "$ROOT/Cargo.lock"
  cargo audit --file "$FIRMWARE/Cargo.lock"
}

case "${1:-all}" in
  all) host; firmware; image; audit ;;
  host | firmware | image | ram | audit) "$1" ;;
  *) sed -n '2,16s/^# \{0,1\}//p' "${BASH_SOURCE[0]}" >&2; exit 2 ;;
esac
step "passed"
