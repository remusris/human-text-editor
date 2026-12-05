// swift-tools-version: 5.9
import PackageDescription

// Everything about a document that does not need a screen or a sensor: the
// model, the input records, the on-disk layout and the signed export format.
// It builds for macOS too, so that it can be tested against the desktop
// app's files without a phone.
let package = Package(
    name: "HTECore",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [
        .library(name: "HTECore", targets: ["HTECore"]),
    ],
    targets: [
        .target(name: "HTECore"),
        .testTarget(name: "HTECoreTests", dependencies: ["HTECore"]),
    ]
)
