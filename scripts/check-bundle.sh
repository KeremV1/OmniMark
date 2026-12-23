#!/usr/bin/env bash
# Checks a finished bundle: the speech engine is inside, signed on macOS, and starts from there.
# Usage: check-bundle.sh [rust target]   (the same --target as the build, if any)
# Meant for CI: on Windows it really installs the app, into C:\omnimark-check.
set -euo pipefail
cd "$(dirname "$0")/.."
BUNDLE="target/${1:+$1/}release/bundle"
case "$(uname -s)" in
  Darwin)
    app="$BUNDLE/macos/OmniMark.app"
    lib="$app/Contents/Resources/pdfium/libpdfium.dylib"
    helper="$app/Contents/MacOS/omnimark-transcriber"
    # A library or program macOS refuses only shows up when a file is opened, so check here:
    # everything must carry a signature and the app must not use the Hardened Runtime.
    codesign --verify --strict --verbose=2 "$lib"
    codesign --verify --strict --verbose=2 "$helper"
    codesign --verify --deep --strict --verbose=2 "$app"
    # flags=0x10002(adhoc,runtime) or flags=0x10000(runtime)
    case "$(codesign -dv "$app" 2>&1)" in
      *flags=*runtime\)*)
        echo "the app is signed with the Hardened Runtime; ad-hoc signed pdfium will not load" >&2
        exit 1
        ;;
    esac
    lipo -info "$lib"
    lipo -info "$helper"
    # These functions exist only since macOS 13.3 (see crates/omnimark-audio/cmake/engine-flags.cmake).
    if nm -u "$helper" | grep NEWLAPACK; then
      echo "the speech engine would crash on macOS before 13.3" >&2
      exit 1
    fi
    "$helper" --version
    ;;
  Linux)
    dir=$(mktemp -d)
    dpkg-deb -x "$BUNDLE"/deb/*.deb "$dir"
    "$dir/usr/bin/omnimark-transcriber" --version
    ;;
  *)
    setup=$(ls "$BUNDLE"/nsis/*-setup.exe)
    size=$(stat -c %s "$setup")
    echo "installer: $size bytes"
    [ "$size" -lt 15000000 ] || { echo "the installer is over 15 MB" >&2; exit 1; }
    MSYS_NO_PATHCONV=1 "$setup" /S '/D=C:\omnimark-check'
    /c/omnimark-check/omnimark-transcriber.exe --version
    ;;
esac
