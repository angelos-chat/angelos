// swift-tools-version: 6.1
// Bare Kit for the iOS app's P2P worklet, on V8 (jitless on iOS). Not JavaScriptCore: Bare Kit's
// JavaScriptCore build calls JavaScriptCore functions that are not public (JSScript*, JSWeak*,
// JSContextGroupSetExecutionTimeLimit and others), so App Store Connect rejects an upload with it
// ("The app references non-public symbols"). On a device, V8 needs the extended virtual
// addressing entitlement (`../Angelos.entitlements`), or the app aborts when the first worklet
// starts (bare-kit-swift README). An Xcode project's own package references cannot
// set a package trait, so Angelos.xcodeproj depends on this package's product instead, and the
// trait is set here.

import PackageDescription

let package = Package(
    name: "AngelosBareKit",
    platforms: [.iOS(.v18)],
    products: [
        .library(name: "AngelosBareKit", targets: ["AngelosBareKit"]),
    ],
    dependencies: [
        // Pinned by commit for v2.5.1 (`git ls-remote https://github.com/holepunchto/bare-kit-swift
        // refs/tags/v2.5.1*`); BareKit.xcframework.zip (V8) SHA-256 from the upstream
        // GitHub release: c29733de3f41fedf95e3b70bc2c09e77f1ebec8540aac10708ab1b872b1d3e6f.
        .package(
            url: "https://github.com/holepunchto/bare-kit-swift",
            revision: "2061ef8b749fa9646737ed44d0c8acc703c9dcb0",
            traits: ["V8"]
        ),
    ],
    targets: [
        .target(
            name: "AngelosBareKit",
            dependencies: [.product(name: "BareKit", package: "bare-kit-swift")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
