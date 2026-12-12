#!/bin/sh
# Ad hoc, offline lab package. Preserve the embedded Core's original signature.
set -eu
cd "$(dirname "$0")"
: "${PEER_NATIVE:?Set PEER_NATIVE to an existing arm64 peer-native binary}"
: "${CARGO_TARGET_DIR:=$PWD/target}"
export CARGO_TARGET_DIR
test -x "$PEER_NATIVE"
python3 lab/prepare.py
cargo build --release --locked
bundle="$CARGO_TARGET_DIR/Peer NSH.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources/bin"
cp "$CARGO_TARGET_DIR/release/peer-nsh" "$bundle/Contents/MacOS/peer-nsh"
cp "$PEER_NATIVE" "$bundle/Contents/Resources/bin/peer-native"
cp THIRD_PARTY_NOTICES.md "$bundle/Contents/Resources/"
cat > "$bundle/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.peer.nsh.experiment</string>
<key>CFBundleExecutable</key><string>peer-nsh</string>
<key>CFBundleDisplayName</key><string>Peer NSH</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
codesign --force --sign - --timestamp=none "$bundle"
codesign --verify --strict "$bundle"
printf '%s\n' "$bundle"
