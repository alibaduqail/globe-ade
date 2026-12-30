#!/bin/sh
# The caller signs the enclosing app after installing this helper.
set -eu
if [ "$#" -ne 1 ] || [ "$(uname -s)" != Darwin ]; then
    echo 'Usage on macOS: build-voice.sh /path/to/Contents/MacOS/globe-voice' >&2
    exit 64
fi
source_dir=$(cd "$(dirname "$0")/../macos/Voice" && pwd)
destination=$1
folder=$(dirname "$destination")
mkdir -p "$folder"
stage=$(mktemp -d "$folder/.globe-voice.XXXXXX")
trap 'rm -rf "$stage"' EXIT
xcrun --sdk macosx swiftc -O -parse-as-library -swift-version 6 \
    -target "$(uname -m)-apple-macosx12.0" \
    -framework AVFoundation -framework Speech \
    -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker "$source_dir/Info.plist" \
    "$source_dir"/*.swift -o "$stage/globe-voice"
codesign --force --sign - --identifier app.globe-ade.voice "$stage/globe-voice"
mv -f "$stage/globe-voice" "$destination"
