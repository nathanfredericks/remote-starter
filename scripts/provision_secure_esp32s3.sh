#!/usr/bin/env bash
set -euo pipefail

# Provisioning & flashing helper for Remote Starter (ESP32-S3)
# See crates/firmware-esp32s3/PROVISIONING.md for full documentation.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
FW_DIR="${REPO_ROOT}/crates/firmware-esp32s3"
PARTITIONS="${FW_DIR}/partitions.csv"
KEYS_DIR="${KEYS_DIR:-${REPO_ROOT}/.keys-offline}"

usage() {
  cat <<EOF
Usage: $(basename "$0") <command> [args...]

Commands:
  gen-keys                        Generate offline Secure Boot v2 (RSA-3072), Flash Encryption
                                  (AES-XTS-256), OTA (Ed25519), and Relay (X25519) keys in \$KEYS_DIR.
  flash-dev <port> [board]        Build (with --features bench, the USB console build with placeholder
                                  keys) and flash unsigned dev firmware (no eFuses burned).
                                  board: lilygo (default) or waveshare.
  sign-prod <fw_bin> <out_bin>    Sign firmware image with Secure Boot v2 RSA-3072 key.
  burn-prod-efuses <port>         IRREVERSIBLE: Burn Secure Boot v2, Flash Encryption Release Mode,
                                  and disable JTAG / Download Mode eFuses.

Environment variables:
  KEYS_DIR   Offline key directory (default: ${KEYS_DIR})
EOF
}

require_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "ERROR: Required command '$1' not found in PATH." >&2
    exit 1
  fi
}

cmd_gen_keys() {
  require_cmd espsecure.py
  require_cmd openssl

  mkdir -p "${KEYS_DIR}"
  chmod 700 "${KEYS_DIR}"

  echo "[1/4] Generating Secure Boot v2 RSA-3072 signing key..."
  if [[ ! -s "${KEYS_DIR}/secure_boot_signing_key.pem" ]]; then
    espsecure.py generate_signing_key --version 2 --scheme rsa3072 \
      "${KEYS_DIR}/secure_boot_signing_key.pem"
  else
    echo "  -> Already exists, skipping."
  fi

  echo "[2/4] Generating Flash Encryption AES-XTS-256 (512-bit) key..."
  if [[ ! -s "${KEYS_DIR}/flash_encryption_key.bin" ]]; then
    espsecure.py generate_flash_encryption_key --keylen 512 \
      "${KEYS_DIR}/flash_encryption_key.bin"
  else
    echo "  -> Already exists, skipping."
  fi

  echo "[3/4] Generating Offline OTA Ed25519 signing key..."
  if [[ ! -s "${KEYS_DIR}/ota_signing_key.pem" ]]; then
    openssl genpkey -algorithm ED25519 -out "${KEYS_DIR}/ota_signing_key.pem"
  else
    echo "  -> Already exists, skipping."
  fi

  echo "[4/4] Generating Self-Hosted Relay X25519 server key..."
  if [[ ! -s "${KEYS_DIR}/relay_server_key.pem" ]]; then
    openssl genpkey -algorithm X25519 -out "${KEYS_DIR}/relay_server_key.pem"
  else
    echo "  -> Already exists, skipping."
  fi

  chmod 600 "${KEYS_DIR}"/*
  echo "Done. Keep ${KEYS_DIR} offline and backed up securely."
}

cmd_flash_dev() {
  local port="${1:-}" board="${2:-lilygo}"
  if [[ -z "${port}" ]]; then
    echo "ERROR: Missing serial port (e.g. /dev/cu.usbmodem1101)." >&2
    exit 1
  fi
  local build monitor_baud
  case "${board}" in
    lilygo)    build=(build --release); monitor_baud=115200 ;;
    waveshare) build=(waveshare); monitor_baud=921600 ;;
    *) echo "ERROR: Unknown board '${board}': lilygo or waveshare." >&2; exit 1 ;;
  esac
  require_cmd cargo
  require_cmd espflash

  echo "Building and flashing dev firmware for the ${board} to ${port} (no eFuses burned)..."
  (
    cd "${FW_DIR}"
    cargo "${build[@]}" --features bench
    espflash flash --port "${port}" --flash-size 16mb --partition-table "${PARTITIONS}" \
      --monitor --monitor-baud "${monitor_baud}" \
      target/xtensa-esp32s3-none-elf/release/firmware-esp32s3
  )
}

cmd_sign_prod() {
  local fw_bin="${1:-}"
  local out_bin="${2:-}"
  if [[ -z "${fw_bin}" || -z "${out_bin}" ]]; then
    echo "ERROR: Usage: sign-prod <fw_bin> <out_bin>" >&2
    exit 1
  fi
  require_cmd espsecure.py

  if [[ ! -f "${KEYS_DIR}/secure_boot_signing_key.pem" ]]; then
    echo "ERROR: ${KEYS_DIR}/secure_boot_signing_key.pem not found." >&2
    exit 1
  fi

  espsecure.py sign_data --version 2 \
    --keyfile "${KEYS_DIR}/secure_boot_signing_key.pem" \
    --output "${out_bin}" \
    "${fw_bin}"
  echo "Signed image written to ${out_bin}."
}

cmd_burn_prod_efuses() {
  local port="${1:-}"
  if [[ -z "${port}" ]]; then
    echo "ERROR: Missing serial port." >&2
    exit 1
  fi
  require_cmd espsecure.py
  require_cmd espefuse.py

  for f in secure_boot_signing_key.pem flash_encryption_key.bin; do
    if [[ ! -f "${KEYS_DIR}/${f}" ]]; then
      echo "ERROR: Missing ${KEYS_DIR}/${f}." >&2
      exit 1
    fi
  done

  echo "=================================================================="
  echo "WARNING: IRREVERSIBLE PRODUCTION EFUSE BURN FOR ESP32-S3"
  echo "Port: ${port}"
  echo "This will permanently enable:"
  echo "  - Secure Boot v2 (RSA-3072)"
  echo "  - Flash Encryption Release Mode (AES-XTS-256)"
  echo "  - DIS_USB_JTAG, DIS_PAD_JTAG, DIS_DOWNLOAD_MODE"
  echo "Only run this AFTER full bench & in-car validation!"
  echo "=================================================================="
  read -r -p "Type 'BURN-PROD-ESP32S3' to confirm: " confirm
  if [[ "${confirm}" != "BURN-PROD-ESP32S3" ]]; then
    echo "Aborted."
    exit 1
  fi

  local digest_file="${KEYS_DIR}/sbv2_digest.bin"
  espsecure.py digest_sbv2_public_key \
    --keyfile "${KEYS_DIR}/secure_boot_signing_key.pem" \
    --output "${digest_file}"

  echo "[1/4] Burning Flash Encryption AES-XTS-256 key (BLOCK_KEY0 + BLOCK_KEY1)..."
  espefuse.py --chip esp32s3 --port "${port}" burn_key \
    BLOCK_KEY0 "${KEYS_DIR}/flash_encryption_key.bin" XTS_AES_256_KEY

  echo "[2/4] Burning Secure Boot v2 public key digest (BLOCK_KEY2)..."
  espefuse.py --chip esp32s3 --port "${port}" burn_key \
    BLOCK_KEY2 "${digest_file}" SECURE_BOOT_DIGEST0

  echo "[3/4] Enabling Secure Boot v2 and Flash Encryption Release Mode..."
  espefuse.py --chip esp32s3 --port "${port}" burn_efuse \
    SECURE_BOOT_EN 1 \
    SPI_BOOT_CRYPT_CNT 7

  echo "[4/4] Disabling JTAG and Download Mode..."
  espefuse.py --chip esp32s3 --port "${port}" burn_efuse \
    DIS_USB_JTAG 1 \
    DIS_PAD_JTAG 1 \
    DIS_DOWNLOAD_MODE 1 \
    DIS_DOWNLOAD_ICACHE 1 \
    DIS_DOWNLOAD_DCACHE 1 \
    DIS_DIRECT_BOOT 1

  echo "Production eFuses burned successfully."
}

case "${1:-}" in
  gen-keys)           shift; cmd_gen_keys "$@" ;;
  flash-dev)          shift; cmd_flash_dev "$@" ;;
  sign-prod)          shift; cmd_sign_prod "$@" ;;
  burn-prod-efuses)   shift; cmd_burn_prod_efuses "$@" ;;
  -h|--help|"")       usage ;;
  *)                  echo "Unknown command: $1" >&2; usage; exit 1 ;;
esac
