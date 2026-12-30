#!/bin/sh
# Build a local, ad-hoc signed macOS app. Finder uses the default palette.
# PROFILE=dev bundles the build that `cargo run` starts. The default is release.
set -eu
cd "$(dirname "$0")/.."
profile=${PROFILE:-release}
folder=$([ "$profile" = dev ] && echo debug || echo "$profile")
cargo build --locked --profile "$profile" -p globe >&2
target=${CARGO_TARGET_DIR:-"$PWD/target"}
app="$target/$folder/Globe ADE.app"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
icons="$tmp/Globe.iconset"
mkdir -p "$icons" "$app/Contents/MacOS" "$app/Contents/Resources"
for size in 16 32 128 256 512; do
    stem="$icons/icon_${size}x${size}"
    sips -z "$size" "$size" assets/icon.png --out "$stem.png" >/dev/null
    sips -z "$((2 * size))" "$((2 * size))" assets/icon.png --out "$stem@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/Globe.icns"
cp "$target/$folder/globe" "$app/Contents/MacOS/globe"
cp assets/providers/LICENSE "$app/Contents/Resources/LICENSE-provider-artwork"
version=$(cargo pkgid --locked -p globe | sed 's/.*[#@]//')
# GPUI needs `NSProcessInfoPowerStateDidChangeNotification`, which macOS 12 added. An older
# macOS reads the minimum here and says so. Without it, Globe would crash as it starts.
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>globe</string>
    <key>CFBundleName</key><string>Globe ADE</string>
    <key>CFBundleIdentifier</key><string>app.globe-ade.globe</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>CFBundleIconFile</key><string>Globe.icns</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
# The licenses go in before the signature, which covers every file. `package.sh` sets this.
if [ -n "${LICENSES:-}" ]; then
    cp LICENSE "$LICENSES" "$app/Contents/Resources/"
fi
codesign --force --sign - "$app"
echo "$app"
