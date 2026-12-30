#!/bin/sh
# Build the standalone WebKit component bundled in Globe ADE.app/Contents/Helpers.
set -eu
if [ "$#" -ne 1 ]; then
    echo "usage: $0 <output.app> | --test" >&2
    exit 2
fi
src=$(cd "$(dirname "$0")/../macos/Browser" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
target="$(uname -m)-apple-macosx12.0"
cache=${SWIFT_MODULE_CACHE_PATH:-"$tmp/modules"}
compile() {
    xcrun --sdk macosx swiftc -parse-as-library -target "$target" -swift-version 5 \
        -module-cache-path "$cache" -framework AppKit -framework WebKit "$src"/*.swift "$@"
}
if [ "$1" = --test ]; then
    compile -D BROWSER_TESTS -whole-module-optimization -warnings-as-errors "$src"/Tests/*.swift -o "$tmp/check-browser"
    mkdir -m 700 "$tmp/home" "$tmp/temp"
    HOME="$tmp/home" CFFIXED_USER_HOME="$tmp/home" TMPDIR="$tmp/temp/" "$tmp/check-browser"
    exit
fi
app=$1
case "$app" in
    *.app) ;;
    *) echo "Expected an output .app directory" >&2; exit 2 ;;
esac
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
compile -O -whole-module-optimization -o "$app/Contents/MacOS/Globe Browser"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$src/../../Cargo.toml" | head -1)
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Globe Browser</string>
    <key>CFBundleExecutable</key><string>Globe Browser</string>
    <key>CFBundleIdentifier</key><string>app.globe-ade.globe.browser</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>Preview development servers on your local network when you open their addresses.</string>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsLocalNetworking</key><true/>
        <key>NSAllowsArbitraryLoadsInWebContent</key><true/>
    </dict>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null
codesign --force --sign - "$app" >&2
codesign --verify --strict "$app"
