#!/usr/bin/env bash
# Builds the speech engine (crates/omnimark-audio) and puts it where Tauri picks up bundled
# programs: src-tauri/binaries/omnimark-transcriber-<target>.
# Needs CMake and libclang: see CONTRIBUTING.md. Optional argument: the Rust target to build for.
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${1:-$(rustc --print host-tuple)}"
case "$TARGET" in
  aarch64-apple-darwin) export CMAKE_OSX_ARCHITECTURES=arm64 MACOSX_DEPLOYMENT_TARGET=11.0 ;;
  x86_64-apple-darwin) export CMAKE_OSX_ARCHITECTURES=x86_64 MACOSX_DEPLOYMENT_TARGET=11.0 ;;
esac
cargo build --release -p omnimark-audio --target "$TARGET" --target-dir target/helper
# Show the instruction sets the engine was compiled for.
grep -rhs --include=stdout --include=output "Adding CPU backend" "target/helper/$TARGET/release/build" || true
mkdir -p src-tauri/binaries
DEST="src-tauri/binaries/omnimark-transcriber-$TARGET"
cp "target/helper/$TARGET/release/omnimark-audio" "$DEST"
# The x64 macOS build runs on Apple silicon through Rosetta.
"$DEST" --version
echo "speech engine ready: $DEST"
