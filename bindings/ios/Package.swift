// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "SpeechRuntime",
    platforms: [.iOS(.v15)],
    products: [.library(name: "SpeechRuntime", targets: ["SpeechRuntime"])],
    targets: [
        .binaryTarget(name: "CSpeechRuntime", path: "build/CSpeechRuntime.xcframework"),
        .target(
            name: "SpeechRuntime",
            dependencies: ["CSpeechRuntime"],
            linkerSettings: [
                .linkedLibrary("iconv"),
                .linkedFramework("Security"),
                .linkedFramework("CoreFoundation")
            ]
        ),
        .testTarget(name: "SpeechRuntimeTests", dependencies: ["SpeechRuntime"])
    ]
)
