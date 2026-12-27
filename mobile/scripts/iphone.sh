#!/usr/bin/env bash
set -euo pipefail

fail() { printf '%s\n' "$*" >&2; exit 1; }

provision=()
case "${1:-}" in
  --register) provision=(-allowProvisioningUpdates); shift ;;
esac
[[ $# == 0 ]] || fail "Usage: scripts/iphone.sh [--register]"

cd "$(dirname "$0")/.."
[[ ${GLOBE_APPLE_TEAM:-} =~ ^[A-Z0-9]{10}$ ]] || fail "Set GLOBE_APPLE_TEAM to your 10-character Apple Developer team ID."
[[ ${EXPO_PUBLIC_GLOBE_RELAY:-} =~ ^https://[a-z0-9.-]+(:[0-9]{1,5})?/?$ ]] ||
  fail "Set EXPO_PUBLIC_GLOBE_RELAY to the HTTPS origin of your Globe relay."
export GLOBE_APPLE_TEAM EXPO_PUBLIC_GLOBE_RELAY

for tool in node npx xcodebuild xcrun pod; do
  command -v "$tool" >/dev/null || fail "Missing $tool. Install Node.js, Xcode and CocoaPods before building."
done
[[ -x node_modules/.bin/expo ]] || fail "Run pnpm install in mobile/ first."
xcodebuild -version >/dev/null || fail "Select a full Xcode installation and finish its first-launch setup."
xcrun --sdk iphoneos --show-sdk-path >/dev/null || fail "Install the iOS SDK in Xcode."
xcrun --find devicectl >/dev/null || fail "Use Xcode 15 or later to install on an iPhone."

device=$(
  xcrun xcdevice list --timeout 5 | node --input-type=commonjs -e '
    const devices = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
    const phones = devices.filter(({ simulator, available, platform, modelCode }) =>
      !simulator && available && platform === "com.apple.platform.iphoneos" && modelCode?.startsWith("iPhone"));
    if (phones.length !== 1) {
      console.error(phones.length ? "Connect only one iPhone." :
        "Connect and unlock an iPhone, trust this Mac, and enable Developer Mode.");
      process.exit(1);
    }
    console.log(phones[0].identifier);
  '
)

npx expo prebuild --platform ios
build=$(mktemp -d "${TMPDIR:-/tmp}/globe-iphone.XXXXXXXX")
trap 'rm -rf "$build"' EXIT
xcodebuild -workspace ios/Globe.xcworkspace -scheme Globe -configuration Release \
  -destination "platform=iOS,id=$device" -derivedDataPath "$build" \
  ${provision[@]+"${provision[@]}"} CODE_SIGN_IDENTITY="Apple Development"

app="$build/Build/Products/Release-iphoneos/Globe.app"
[[ -d "$app" ]] || fail "Xcode did not produce Globe.app."
bundle=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$app/Info.plist")
xcrun devicectl device install app --device "$device" "$app"
xcrun devicectl device process launch --device "$device" "$bundle"
