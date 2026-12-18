// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Devcmd",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(
            name: "Devcmd",
            path: "Sources/Devcmd",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        // Built into Devcmd.app/Contents/PlugIns/DevcmdWidgets.appex by scripts/bundle.sh.
        .executableTarget(
            name: "DevcmdWidgets",
            path: "Sources/DevcmdWidgets",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
