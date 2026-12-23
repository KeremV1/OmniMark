#!/usr/bin/env bash
# Downloads the tiny Whisper model for the speech engine tests. It is never offered to users.
# Usage: fetch-test-model.sh <file>, then set OMNIMARK_AUDIO_TEST_MODEL to that file.
set -euo pipefail
OUT="$1"
SHA=818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7
URL="https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-tiny-q5_1.bin"
[ -f "$OUT" ] || curl -fsSL --retry 3 -o "$OUT" "$URL"
# Read from stdin: sha256sum puts a backslash before the hash when the file name contains one (Windows).
if command -v sha256sum >/dev/null; then ACTUAL=$(sha256sum < "$OUT" | cut -d' ' -f1); else ACTUAL=$(shasum -a 256 < "$OUT" | cut -d' ' -f1); fi
if [ "$ACTUAL" != "$SHA" ]; then rm -f "$OUT"; echo "SHA-256 mismatch for the test model: $ACTUAL" >&2; exit 1; fi
echo "test model ready: $OUT"
