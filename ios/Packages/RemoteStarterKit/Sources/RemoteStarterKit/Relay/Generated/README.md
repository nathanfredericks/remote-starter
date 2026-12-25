# Generated relay client

Every `.swift` file in this folder is written by `scripts/generate-relay-client.sh` from
`crates/relay-server/openapi.json`, using Apple's swift-openapi-generator 1.14.4 with the settings in
`openapi-generator-config.yaml`. Do not edit them by hand: change the relay's spec and run the script again.
`scripts/generate-relay-client.sh --check` fails when these files are out of date.

The app code never uses these types outside `Relay/`: `RelayMapping.swift` turns them into the domain model.
