// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Warfare",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "hearth-warfare", targets: ["HearthWarfare"]),
        .executable(name: "warfare-protocol-checks", targets: ["WarfareProtocolChecks"]),
    ],
    targets: [
        .target(name: "WarfareCore"),
        .executableTarget(name: "HearthWarfare", dependencies: ["WarfareCore"]),
        .executableTarget(name: "WarfareProtocolChecks", dependencies: ["WarfareCore"], path: "Tests/WarfareProtocolChecks"),
    ]
)
