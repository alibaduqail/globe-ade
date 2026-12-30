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
scripts/build-browser.sh "$app/Contents/Helpers/Globe Browser.app"
scripts/build-voice.sh "$app/Contents/MacOS/globe-voice"
scripts/build-snapshots.sh "$app/Contents/MacOS/globe-snapshots"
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
    <key>CFBundleURLTypes</key>
    <array><dict>
        <key>CFBundleURLName</key><string>app.globe-ade.prompt</string>
        <key>CFBundleURLSchemes</key><array><string>globe</string></array>
    </dict><dict>
        <key>CFBundleURLName</key><string>app.globe-ade.browser.web</string>
        <key>CFBundleTypeRole</key><string>Viewer</string>
        <key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array>
    </dict></array>
    <key>CFBundleDocumentTypes</key>
    <array><dict>
        <key>CFBundleTypeName</key><string>HTML document</string>
        <key>CFBundleTypeRole</key><string>Viewer</string>
        <key>LSHandlerRank</key><string>Alternate</string>
        <key>LSItemContentTypes</key><array><string>public.html</string><string>public.xhtml</string></array>
        <key>CFBundleTypeExtensions</key><array><string>html</string><string>htm</string><string>xhtml</string><string>xhtm</string></array>
    </dict></array>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>12.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>CFBundleIconFile</key><string>Globe.icns</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSScreenCaptureUsageDescription</key><string>Attach a window you choose to your current draft.</string>
    <key>NSAccessibilityUsageDescription</key><string>Include text from the selected window only when you turn on Include app text.</string>
    <key>NSMicrophoneUsageDescription</key><string>Dictate a prompt into the current thread.</string>
    <key>NSSpeechRecognitionUsageDescription</key><string>Turn your speech into editable text on this Mac.</string>
</dict>
</plist>
PLIST
# The licenses go in before the signature, which covers every file. `package.sh` sets this.
cp LICENSE "$app/Contents/Resources/LICENSE"
cp LICENSE-T3 "$app/Contents/Resources/LICENSE-T3"
cp crates/globe/src/collaboration/icons/LICENSE-LUCIDE "$app/Contents/Resources/"
cp assets/providers/LICENSE "$app/Contents/Resources/LICENSE-provider-artwork"
cp assets/fonts/NotoSans-OFL.txt "$app/Contents/Resources/"
if [ -n "${LICENSES:-}" ]; then
    cp "$LICENSES" "$app/Contents/Resources/"
fi
codesign --force --sign - "$app"
echo "$app"
