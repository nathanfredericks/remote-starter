# Security

## Report a problem

Report privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Do not open a public issue, and do not include your keys, tokens, vehicle identification number or location.

## What protects commands

- The app signs each command with an Ed25519 key that stays in the iPhone Keychain. The relay never holds this key.
- The car checks the signature, a single-use number that it issued (valid for 10 seconds) and a counter that must rise.
- The app asks for Face ID or the passcode before unlock, start, trunk and the Bluetooth update window. Lock, stop, extend and panic do not ask inside the app.
- From widgets, Lock Screen buttons and Siri, unlock, start, trunk and panic need an unlocked iPhone. Lock, stop and extend work on a locked one.
- Traffic between the car and the relay is encrypted.
- Over the relay or Bluetooth, the car installs only firmware updates that carry your update signature, made for its own board. Keep that signing key off the relay.

## Limits

- **The cryptography and the protocol have not been independently reviewed.**
- The module's private key is inside the flash image. Anyone with the board can read it unless you burn flash encryption. That step cannot be undone: read [PROVISIONING.md](crates/firmware-esp32s3/PROVISIONING.md) first.
- Anyone with the relay's bearer token can read your car's status, location and trips, and change your records and settings. Use a long random token and serve the relay only over TLS.
- Anyone who gets into the car can reach the spare key and the spare remote.
- While the Bluetooth update window is open, someone in radio range may be able to crash the module. Its outputs switch off and it restarts.
- **Never flash an image built by `scripts/check.sh`.** It trusts a published test key, so anyone can sign commands for it.
- Bench builds are for the bench only. Never leave one in a car. A Wi-Fi development build may stay in the car for a while, after [its checks](docs/checks.md#the-wi-fi-build-in-the-car). Anyone with the board can read the key of its Wi-Fi network.
