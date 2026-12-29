# Keys and provisioning

**This procedure and the cryptography have not been independently reviewed, and eFuse (one-time fuse) burns cannot be undone.**

It covers the keys, their generation and the locked-down production setup. Burn eFuses only after full bench and in-car validation with unlocked builds ([checks](../../docs/checks.md)).

## 1. Keys

Make all private keys offline and keep them offline, for example on an encrypted volume. Never commit them.

| Key | Type | Where it lives | Purpose |
|---|---|---|---|
| Secure Boot v2 | RSA-3072 | Offline (`secure_boot_signing_key.pem`). Its digest is burned to eFuse | Signs bootloader and firmware |
| Flash encryption | AES-XTS-256 (512-bit file) | Offline (`flash_encryption_key.bin`). Burned to eFuse | Encrypts flash |
| Command | Ed25519 | Private key in the iPhone Keychain, only on that phone, readable after first unlock. The app asks for Face ID or the passcode before Unlock, Start, Trunk and the Bluetooth update. Public key: `RSTART_CLIENT_VERIFYING_PUB_HEX` | Signs commands |
| Update signing | Ed25519 | Offline (`ota_signing_key.pem`). Public key: `RSTART_OTA_VERIFYING_PUB_HEX` | Signs over-the-air updates |
| Relay | X25519 | Private key on your relay. Public key: `RSTART_SERVER_STATIC_PUB_HEX` | Session with the relay |
| Device | X25519 | Private key in the image: `RSTART_DEVICE_STATIC_PRIV_HEX` | Module's side of that session |
| Bluetooth client | X25519 | Private key on your Mac. Public key: `RSTART_BLE_CLIENT_STATIC_PUB_HEX` | Session for Bluetooth updates |

Because the device private key is in the image, anyone with an unencrypted board can read it. The `sec_store` region (`0x10000..0x18000`) holds the command counter and nonce state, not keys. The `trk_log` region (1 MiB at `0x330000`) holds alerts, telemetry and positions in clear text unless flash encryption is on.

## 2. Make the keys

You need `espsecure.py` (from esptool) and OpenSSL 3, for example `/opt/homebrew/opt/openssl@3/bin/openssl`. The LibreSSL in macOS supports neither Ed25519 nor X25519 here. The script calls `openssl` from `PATH`, so put OpenSSL 3 first on it before `gen-keys` (for example `PATH="/opt/homebrew/opt/openssl@3/bin:$PATH"`).

`scripts/provision_secure_esp32s3.sh gen-keys` makes the Secure Boot, flash encryption, update and relay keys in `KEYS_DIR` (default `.keys-offline` at the repository root). By hand:

```sh
espsecure.py generate_signing_key --version 2 --scheme rsa3072 secure_boot_signing_key.pem
espsecure.py generate_flash_encryption_key --keylen 512 flash_encryption_key.bin

openssl genpkey -algorithm ED25519 -out ota_signing_key.pem
openssl genpkey -algorithm X25519 -out relay_server_key.pem
```

The script does not make the device or Bluetooth keys:

```sh
openssl genpkey -algorithm X25519 -out device_key.pem
openssl genpkey -algorithm X25519 -out ble_client_key.pem
openssl rand -hex 8      # device id
```

Read the 32-byte values as hex:

```sh
# private key (X25519 or Ed25519)
openssl pkey -in KEY.pem -outform DER | tail -c 32 | xxd -p -c 32
# public key
openssl pkey -in KEY.pem -pubout -outform DER | tail -c 32 | xxd -p -c 32
```

| Value | Goes to |
|---|---|
| Public of `ota_signing_key.pem` | `RSTART_OTA_VERIFYING_PUB_HEX` |
| Private of `relay_server_key.pem` | Relay `server_static_priv_hex` |
| Public of `relay_server_key.pem` | `RSTART_SERVER_STATIC_PUB_HEX` |
| Private of `device_key.pem` | `RSTART_DEVICE_STATIC_PRIV_HEX` |
| Public of `device_key.pem` | Relay `devices[].device_static_pub_hex` |
| Device id | `RSTART_DEVICE_ID_HEX` and relay `devices[].device_id_hex` |
| Public of `ble_client_key.pem` | `RSTART_BLE_CLIENT_STATIC_PUB_HEX` |
| Private of `ble_client_key.pem` | A file for `rstart-ble-ota --client-priv-file` |
| Command public key shown by the app when it makes its key | `RSTART_CLIENT_VERIFYING_PUB_HEX` |

`rstart-ble-ota push` also asks for the command private key (`--ios-key-file`). The app does not export its key.

The other build settings are in the [firmware README](README.md#settings).

## 3. Unlocked builds (bench and validation)

No eFuses are burned. USB and pad JTAG and download mode stay on. Flash is not encrypted and images are not signed. Flash as in the [firmware README](README.md#flash). The script's `flash-dev <port> waveshare` builds and flashes a bench build for the Waveshare board. Without the last word, or with `lilygo`, it does so for the LilyGO: name the board every time.

## 4. Production (`prod-secure`)

> **Irreversible, and it can leave a board that never boots.** This repository does not build a Secure Boot and flash encryption bootloader. You must make, sign and flash one yourself. Nothing in this section has been tested on a board. The steps are the same for both boards. Once download mode is disabled, USB can never flash the board again, on the Waveshare not through its serial chip either. Only updates over the relay or Bluetooth remain.

Do this only after:

1. Every [check](../../docs/checks.md) passes on the bench, including update rollback on an unlocked build. A new image is rolled back at its fourth unconfirmed boot or after 120 s without a relay packet. An image that dies before the update code runs, early in boot, is never rolled back: that needs a bootloader with app rollback, which this repository does not build.
2. Remote start, the safety interlocks and the offline log pass in the car.
3. You have verified backups of `secure_boot_signing_key.pem` and `flash_encryption_key.bin`.

The offline log reads and writes flash through ROM calls. Their behaviour on a board with release-mode flash encryption has not been tested.

### Sign

Build with `cargo +esp waveshare --features prod-secure` (for the LilyGO `cargo +esp build --release --features prod-secure`) and every key set. Make `firmware.bin` with `espflash save-image --chip esp32s3 --flash-size 16mb target/xtensa-esp32s3-none-elf/release/firmware-esp32s3 firmware.bin`. Sign the bootloader and the application, one file at a time:

```sh
espsecure.py sign_data --version 2 --keyfile secure_boot_signing_key.pem --output bootloader-signed.bin bootloader.bin
espsecure.py sign_data --version 2 --keyfile secure_boot_signing_key.pem --output firmware-signed.bin firmware.bin
```

The script's `sign-prod <in> <out>` does the same.

### Flash, then burn

Flash your images **before** you disable download mode, either pre-encrypted, or plaintext that your bootloader encrypts: then let it boot and finish encrypting first. Neither the commands below nor the script flash anything or enforce this order. The script runs all four burn steps in one go, so flash before you run it.

`burn-prod-efuses <port>` in the script runs these four steps after you type `BURN-PROD-ESP32S3`. By hand:

```sh
# 1. Flash encryption key. XTS_AES_256_KEY is a virtual purpose: the 512-bit file fills
#    BLOCK_KEY0 and the next free key block, so BLOCK_KEY1 must be unused.
espefuse.py --chip esp32s3 --port "$PORT" burn_key BLOCK_KEY0 flash_encryption_key.bin XTS_AES_256_KEY

# 2. Secure Boot public key digest
espsecure.py digest_sbv2_public_key --keyfile secure_boot_signing_key.pem --output sbv2_digest.bin
espefuse.py --chip esp32s3 --port "$PORT" burn_key BLOCK_KEY2 sbv2_digest.bin SECURE_BOOT_DIGEST0

# 3. Enable Secure Boot v2 and release-mode flash encryption
espefuse.py --chip esp32s3 --port "$PORT" burn_efuse SECURE_BOOT_EN 1 SPI_BOOT_CRYPT_CNT 7

# 4. Disable debug and download interfaces for good
espefuse.py --chip esp32s3 --port "$PORT" burn_efuse DIS_USB_JTAG 1 DIS_PAD_JTAG 1 \
  DIS_DOWNLOAD_MODE 1 DIS_DOWNLOAD_ICACHE 1 DIS_DOWNLOAD_DCACHE 1 DIS_DIRECT_BOOT 1
```

See Espressif's documents on [burn_key](https://docs.espressif.com/projects/esptool/en/latest/esp32s3/espefuse/burn-key-cmd.html) and [flash encryption](https://docs.espressif.com/projects/esp-idf/en/stable/esp32s3/security/flash-encryption.html).
