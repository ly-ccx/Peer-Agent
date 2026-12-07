#!/usr/bin/env bash
set -euo pipefail

app_dir="$(cd "$(dirname "$0")/.." && pwd)"
cd "$app_dir/../.."
output="$app_dir/Generated"
mkdir -p "$output/Swift" "$output/Headers"
export IPHONEOS_DEPLOYMENT_TARGET=17.0
cargo build --locked -p peer-mobile-ffi --features bindgen
cargo build --locked --release -p peer-mobile-ffi --target aarch64-apple-ios --target aarch64-apple-ios-sim
target/debug/peer-mobile-bindgen generate --library target/debug/libpeer_mobile_ffi.dylib \
  --language swift --config crates/peer-mobile-ffi/uniffi.toml --no-format --out-dir "$output/Swift"
cp "$output/Swift/peer_mobile_ffiFFI.h" "$output/Headers/"
cp "$output/Swift/peer_mobile_ffiFFI.modulemap" "$output/Headers/module.modulemap"

framework="$output/PeerMobileFFI.xcframework"
if [[ -d "$framework" ]]; then rm -r "$framework"; fi
xcodebuild -create-xcframework \
  -library target/aarch64-apple-ios/release/libpeer_mobile_ffi.a -headers "$output/Headers" \
  -library target/aarch64-apple-ios-sim/release/libpeer_mobile_ffi.a -headers "$output/Headers" \
  -output "$framework"
