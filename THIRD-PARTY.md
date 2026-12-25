# Third-party material

The code in this repository is under the [MIT licence](LICENSE). The material below belongs to others and keeps its own terms.

## Data in the repository

**Nova Scotia municipal boundaries.** The price zone maps in `crates/relay-server/data` and in the app are derived from them. Contains information licensed under the Open Government Licence – Nova Scotia. See [the data notes](crates/relay-server/data/README.md).

## Data fetched or shown at run time

- **Environment and Climate Change Canada** forecasts, used by the relay for the climate reminder. Data source: Environment and Climate Change Canada, under its data licence.
- **Nova Scotia fuel prices**, read by the relay from the provincial regulator's public web page.
- **Apple Weather**, shown in the app through WeatherKit, under Apple's terms and attribution rules.

## Dependencies

- Rust crates and Swift packages keep their own licences. `Cargo.lock` and the `Package.swift` files name them.
- `webpki-roots`, used by the relay, is under CDLA-Permissive-2.0 (Community Data License Agreement).

## Trademarks

Ford and Focus are trademarks of Ford Motor Company. Apple, iPhone, Face ID, Siri and Xcode are trademarks of Apple Inc. Other names belong to their owners. They are used only to say what this project works with. This project is not affiliated with or endorsed by any of these companies.
