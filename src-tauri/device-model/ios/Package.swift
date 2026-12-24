// swift-tools-version:5.9

import PackageDescription

let package = Package(
  name: "tauri-plugin-device-model",
  platforms: [.macOS(.v10_13), .iOS(.v15)],
  products: [
    .library(name: "tauri-plugin-device-model", type: .static, targets: ["tauri-plugin-device-model"])
  ],
  dependencies: [
    .package(name: "Tauri", path: "../.tauri/tauri-api")
  ],
  targets: [
    .target(
      name: "tauri-plugin-device-model",
      dependencies: [.byName(name: "Tauri")],
      path: "Sources")
  ]
)
