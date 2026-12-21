#!/bin/sh
# Build a local, ad-hoc signed macOS app. Finder uses the default palette.
set -eu
cd "$(dirname "$0")/.."
cargo build --locked --release -p globe
app="target/release/Globe ADE.app"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
icons="$tmp/Globe.iconset"
mkdir -p "$icons" "$app/Contents/MacOS" "$app/Contents/Resources"
for size in 16 32 128 256 512; do
    stem="$icons/icon_${size}x${size}"
    sips -z "$size" "$size" assets/icons/deep-jade.png --out "$stem.png" >/dev/null
    sips -z "$((2 * size))" "$((2 * size))" assets/icons/deep-jade.png --out "$stem@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/Globe.icns"
cp target/release/globe "$app/Contents/MacOS/globe"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>globe</string>
    <key>CFBundleName</key><string>Globe ADE</string>
    <key>CFBundleIdentifier</key><string>app.globe-ade.globe</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>Globe.icns</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"
echo "$app"
