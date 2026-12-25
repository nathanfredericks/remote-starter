// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "RemoteStarterKit",
    defaultLocalization: "en",
    platforms: [.iOS("27.0"), .macOS("27.0")],
    products: [
        .library(name: "RemoteStarterKit", targets: ["RemoteStarterKit"]),
    ],
    dependencies: [
        // The runtime and transport for the relay client that scripts/generate-relay-client.sh writes into Relay/Generated.
        .package(url: "https://github.com/apple/swift-openapi-runtime", from: "1.13.4"),
        .package(url: "https://github.com/apple/swift-openapi-urlsession", from: "1.4.0"),
    ],
    targets: [
        .target(
            name: "RemoteStarterKit",
            dependencies: [
                .product(name: "OpenAPIRuntime", package: "swift-openapi-runtime"),
                .product(name: "OpenAPIURLSession", package: "swift-openapi-urlsession"),
            ],
            exclude: ["Relay/Generated/README.md", "Relay/Generated/openapi-generator-config.yaml"],
            resources: [.process("Resources")]
        ),
        .testTarget(
            name: "RemoteStarterKitTests",
            dependencies: [
                "RemoteStarterKit",
                .product(name: "OpenAPIRuntime", package: "swift-openapi-runtime"),
            ]
        ),
    ]
)
