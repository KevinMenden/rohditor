// swift-tools-version: 6.2

import PackageDescription

/// For the code written by hand. The generated one has warnings of its own.
let strict: [SwiftSetting] = [.treatAllWarnings(as: .error)]

let package = Package(
  name: "RohditorKit",
  platforms: [.iOS(.v26), .macOS(.v26)],
  products: [.library(name: "RohditorKit", targets: ["RohditorKit", "RohditorPhone"])],
  targets: [
    // The Rust library. `build-rust.sh` writes the header and the Swift code around it.
    .systemLibrary(name: "RohditorPhoneFFI"),
    .target(name: "RohditorPhone", dependencies: ["RohditorPhoneFFI"]),
    // What the app does without its screens. It uses nothing that only Apple has, so that it can be
    // tested on Linux.
    .target(name: "RohditorKit", dependencies: ["RohditorPhone"], swiftSettings: strict),
    .testTarget(name: "RohditorKitTests", dependencies: ["RohditorKit"], swiftSettings: strict),
  ],
  swiftLanguageModes: [.v6]
)
