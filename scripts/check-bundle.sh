#!/usr/bin/env bash
# Checks a finished bundle: the license files, pdfium and the speech engine are inside, both are signed on
# macOS, and the engine starts from there.
# Usage: check-bundle.sh [--gpu] [rust target]   (the same --target as the build, if any; --gpu if the
# program for graphics cards must be inside)
# Meant for CI: on Windows it really installs the app, into C:\omnimark-check.
set -euo pipefail
cd "$(dirname "$0")/.."
GPU=
if [ "${1:-}" = "--gpu" ]; then
  GPU=1
  shift
fi
BUNDLE="target/${1:+$1/}release/bundle"
# The licenses of the bundled software ask for their text in every copy. $1: folder in the package.
check_notices() {
  for file in LICENSE THIRD-PARTY-NOTICES.md; do
    cmp "$file" "$1/$file" || { echo "$1/$file is missing or differs" >&2; exit 1; }
  done
}
# Without its library the app cannot open a PDF, and says so only then. $1: file in the package,
# $2: the original, where the package must hold the same bytes.
check_pdfium() {
  # The real library has several megabytes.
  [ -f "$1" ] && [ "$(wc -c < "$1")" -gt 1000000 ] || { echo "$1 is missing or no real library" >&2; exit 1; }
  if [ -n "${2:-}" ]; then
    cmp "$2" "$1" || { echo "$1 differs from $2" >&2; exit 1; }
  fi
}
case "$(uname -s)" in
  Darwin)
    app="$BUNDLE/macos/OmniMark.app"
    lib="$app/Contents/Resources/pdfium/libpdfium.dylib"
    helper="$app/Contents/MacOS/omnimark-transcriber"
    # A library or program macOS refuses only shows up when a file is opened, so check here:
    # everything must carry a signature and the app must not use the Hardened Runtime.
    # Signing changes the file, so it cannot be compared.
    check_pdfium "$lib"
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
    case "${1:-}" in
      x86_64-*) arch=x86_64 ;;
      aarch64-*) arch=arm64 ;;
      *) arch= ;;
    esac
    if [ -n "$arch" ]; then
      for file in "$lib" "$helper"; do
        lipo "$file" -verify_arch "$arch" || { echo "$file is not built for $arch" >&2; exit 1; }
      done
    fi
    # These functions exist only since macOS 13.3 (see crates/omnimark-audio/cmake/engine-flags.cmake).
    symbols=$(nm -u "$helper")
    case "$symbols" in
      '') echo "nm shows no imports of the speech engine" >&2; exit 1 ;;
      *NEWLAPACK*) echo "the speech engine would crash on macOS before 13.3" >&2; exit 1 ;;
    esac
    "$helper" --version
    if [ -n "$GPU" ]; then
      codesign --verify --strict --verbose=2 "$helper-gpu"
      "$helper-gpu" --version
      # The runners for Apple silicon have a (virtual) graphics card. The program ends when its input
      # closes, so keep that open for a moment.
      card=$(sleep 10 | "$helper-gpu" --gpu)
      echo "graphics card: $card"
      [ -n "$card" ] || { echo "the bundled program finds no graphics card" >&2; exit 1; }
    fi
    check_notices "$app/Contents/Resources"
    ;;
  Linux)
    dir=$(mktemp -d)
    dpkg-deb -x "$BUNDLE"/deb/*.deb "$dir"
    "$dir/usr/bin/omnimark-transcriber" --version
    if [ -n "$GPU" ]; then "$dir/usr/bin/omnimark-transcriber-gpu" --version; fi
    check_notices "$dir/usr/lib/OmniMark"
    check_pdfium "$dir/usr/lib/OmniMark/pdfium/libpdfium.so" vendor/pdfium/libpdfium.so
    appimage=$(ls "$PWD/$BUNDLE"/appimage/*.AppImage)
    # Unpacks into squashfs-root in the current folder; running it directly would need FUSE.
    (cd "$dir" && "$appimage" --appimage-extract >/dev/null)
    "$dir/squashfs-root/usr/bin/omnimark-transcriber" --version
    if [ -n "$GPU" ]; then "$dir/squashfs-root/usr/bin/omnimark-transcriber-gpu" --version; fi
    check_notices "$dir/squashfs-root/usr/lib/OmniMark"
    # The AppImage tools may change libraries, so no comparison here.
    check_pdfium "$dir/squashfs-root/usr/lib/OmniMark/pdfium/libpdfium.so"
    ;;
  *)
    setup=$(ls "$BUNDLE"/nsis/*-setup.exe)
    size=$(stat -c %s "$setup")
    echo "installer: $size bytes"
    [ "$size" -lt 17000000 ] || { echo "the installer is over 17 MB" >&2; exit 1; }
    MSYS_NO_PATHCONV=1 "$setup" /S '/D=C:\omnimark-check'
    helper=/c/omnimark-check/omnimark-transcriber.exe
    "$helper" --version
    check_notices /c/omnimark-check
    check_pdfium /c/omnimark-check/pdfium/pdfium.dll vendor/pdfium/pdfium.dll
    # Users may not have the Visual C++ runtime.
    vswhere="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
    dumpbin=$("$vswhere" -latest -products '*' -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' | tr -d '\r' | tail -n 1)
    imports_of() { MSYS_NO_PATHCONV=1 "$dumpbin" /nologo /dependents "$(cygpath -w "$1")" | tr '[:upper:]' '[:lower:]'; }
    check_imports() {
      case "$(imports_of "$1")" in
        *msvcp*|*vcruntime*) echo "$1 needs the Visual C++ runtime" >&2; exit 1 ;;
        *kernel32.dll*) echo "$1 needs no Visual C++ runtime" ;;
        *) echo "dumpbin shows no imports of $1" >&2; exit 1 ;;
      esac
    }
    check_imports "$helper"
    if [ -n "$GPU" ]; then
      gpu=/c/omnimark-check/omnimark-transcriber-gpu.exe
      "$gpu" --version
      check_imports "$gpu"
      case "$(imports_of "$gpu")" in
        *vulkan-1.dll*) ;;
        *) echo "$gpu does not use Vulkan" >&2; exit 1 ;;
      esac
    fi
    ;;
esac
