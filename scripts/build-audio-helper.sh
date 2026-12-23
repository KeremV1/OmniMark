#!/usr/bin/env bash
# Builds the speech engine (crates/omnimark-audio) and puts it where Tauri picks up bundled
# programs: src-tauri/binaries/omnimark-transcriber-<target>.
# With --gpu it builds the second program instead, for graphics cards:
# omnimark-transcriber-gpu-<target>, with Metal on macOS and Vulkan elsewhere (needs VULKAN_SDK,
# see fetch-vulkan-sdk.sh).
# Needs CMake and libclang: see CONTRIBUTING.md.
# Usage: build-audio-helper.sh [--gpu] [rust target]
set -euo pipefail
cd "$(dirname "$0")/.."
NAME=omnimark-transcriber
DIR=target/helper
FEATURES=()
if [ "${1:-}" = "--gpu" ]; then
  shift
  NAME=omnimark-transcriber-gpu
  DIR=target/gpu
  case "$(uname -s)" in
    Darwin)
      FEATURES=(--features metal)
      # ggml's Metal code asks for the macOS version (`@available`). The function behind that is in a
      # library of clang, which rustc does not link by itself.
      export RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=$(xcrun clang --print-runtime-dir)/libclang_rt.osx.a"
      ;;
    *)
      [ -x "${VULKAN_SDK:-}/bin/glslc" ] || { echo "VULKAN_SDK is not set to a Vulkan SDK; see scripts/fetch-vulkan-sdk.sh" >&2; exit 1; }
      export PATH="$VULKAN_SDK/bin:$PATH" CMAKE_PREFIX_PATH="$VULKAN_SDK"
      export LIBRARY_PATH="$VULKAN_SDK/lib${LIBRARY_PATH:+:$LIBRARY_PATH}"
      FEATURES=(--features vulkan)
      ;;
  esac
fi
TARGET="${1:-$(rustc --print host-tuple)}"
case "$TARGET" in
  aarch64-apple-darwin) export CMAKE_OSX_ARCHITECTURES=arm64 MACOSX_DEPLOYMENT_TARGET=11.0 ;;
  x86_64-apple-darwin) export CMAKE_OSX_ARCHITECTURES=x86_64 MACOSX_DEPLOYMENT_TARGET=11.0 ;;
esac
# The odd form is for the empty list in the old bash of macOS.
cargo build --release -p omnimark-audio ${FEATURES[@]+"${FEATURES[@]}"} --target "$TARGET" --target-dir "$DIR"
# The instruction sets the engine was compiled for. Without AVX2 it works, but far too slowly.
FLAGS=$(grep -rhs --include=stdout --include=output "Adding CPU backend" "$DIR/$TARGET/release/build" || true)
echo "$FLAGS"
case "$TARGET" in
  x86_64-*)
    if [ -z "$FLAGS" ] || printf '%s\n' "$FLAGS" | grep -v -e -mavx2; then
      echo "the speech engine was built without AVX2 (old build? cargo clean -p whisper-rs-sys --release --target $TARGET --target-dir $DIR)" >&2
      exit 1
    fi
    ;;
esac
mkdir -p src-tauri/binaries
DEST="src-tauri/binaries/$NAME-$TARGET"
cp "$DIR/$TARGET/release/omnimark-audio" "$DEST"
# The x64 macOS build runs on Apple silicon through Rosetta.
"$DEST" --version
echo "speech engine ready: $DEST"
