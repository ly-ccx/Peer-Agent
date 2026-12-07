// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "PeerMobileKit",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "PeerMobileKit", targets: ["PeerMobileKit"])],
    targets: [
        .target(name: "PeerMobileKit"),
        .testTarget(name: "PeerMobileKitTests", dependencies: ["PeerMobileKit"])
    ]
)
