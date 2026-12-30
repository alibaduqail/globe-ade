#!/bin/sh
# Install before signing the enclosing app.
set -eu
if [ "$#" -ne 1 ] || [ "$(uname -s)" != Darwin ]; then
    echo 'Usage on macOS: build-snapshots.sh /path/to/Contents/MacOS/globe-snapshots | --test' >&2
    exit 64
fi
src=$(cd "$(dirname "$0")/../macos/Snapshots" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
compile() {
    xcrun --sdk macosx swiftc -parse-as-library -swift-version 6 -warnings-as-errors \
        -target "$(uname -m)-apple-macosx12.0" -whole-module-optimization \
        -module-cache-path "${SWIFT_MODULE_CACHE_PATH:-$tmp/modules}" \
        -framework AppKit -framework ApplicationServices -framework Carbon \
        -Xlinker -weak_framework -Xlinker ScreenCaptureKit "$src"/*.swift "$@" -o "$tmp/globe-snapshots"
}
if [ "$1" = --test ]; then
    compile -D SNAPSHOT_TESTS "$src"/Tests/*.swift
    mkdir -m 700 "$tmp/home" "$tmp/temp"
    HOME="$tmp/home" CFFIXED_USER_HOME="$tmp/home" TMPDIR="$tmp/temp/" "$tmp/globe-snapshots"
    exit
fi
compile -O -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$src/Info.plist"
codesign --force --sign - --identifier app.globe-ade.snapshots "$tmp/globe-snapshots"
codesign --verify --strict "$tmp/globe-snapshots"
mkdir -p "$(dirname "$1")"
mv -f "$tmp/globe-snapshots" "$1"
