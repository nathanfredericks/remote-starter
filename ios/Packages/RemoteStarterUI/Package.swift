// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "RemoteStarterUI",
    defaultLocalization: "en",
    platforms: [.iOS("27.0")],
    products: [
        .library(name: "RemoteStarterUI", targets: ["RemoteStarterUI"]),
    ],
    dependencies: [
        .package(path: "../RemoteStarterKit"),
    ],
    targets: [
        .target(
            name: "RemoteStarterUI",
            dependencies: [.product(name: "RemoteStarterKit", package: "RemoteStarterKit")],
            swiftSettings: [.defaultIsolation(MainActor.self)]
        ),
    ]
)
