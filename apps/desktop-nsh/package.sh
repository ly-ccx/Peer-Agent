#!/bin/sh
# Use an isolated copy of Round 28. Output must be a new directory.
set -eu
cd "$(dirname "$0")"
: "${PEER_NATIVE:?Path to the temporary signed peer-native (next to peer-credential-helper)}"
: "${O:?Absolute evidence directory}"
: "${1:?New destination directory}"
: "${PYTHON:=python3}"
: "${CARGO_TARGET_DIR:=$PWD/target}"
export CARGO_TARGET_DIR
"$PYTHON" lab/prepare.py
cargo build --release --locked
"$PYTHON" lab/package_macos.py "$1"
