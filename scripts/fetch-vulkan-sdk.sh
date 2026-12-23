#!/usr/bin/env bash
# Unpacks a pinned Vulkan SDK for Linux x64 into a folder. Only needed to build the speech engine for
# graphics cards; users need nothing but their graphics driver.
# Usage: fetch-vulkan-sdk.sh <folder>     Then set VULKAN_SDK to <folder>/x86_64.
set -euo pipefail
# The same version as in fetch-vulkan-sdk.ps1, which says why it is not newer.
VERSION=1.4.341.1
SHA256=3bf0f762afb6c79bc6a9d9fb5998745ccff928800a29619b501ed9de7fd9789b
FOLDER="${1:?folder}"
if [ -x "$FOLDER/x86_64/bin/glslc" ]; then
  echo "Vulkan SDK already in $FOLDER"
  exit 0
fi
FILE=$(mktemp)
trap 'rm -f "$FILE"' EXIT
curl -fsSL --retry 3 -o "$FILE" "https://sdk.lunarg.com/sdk/download/$VERSION/linux/vulkansdk-linux-x86_64-$VERSION.tar.xz"
echo "$SHA256  $FILE" | sha256sum -c -
mkdir -p "$FOLDER"
tar -xJf "$FILE" -C "$FOLDER" --strip-components=1
"$FOLDER/x86_64/bin/glslc" --version | head -1
echo "Vulkan SDK $VERSION ready: VULKAN_SDK=$FOLDER/x86_64"
