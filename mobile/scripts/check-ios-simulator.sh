#!/usr/bin/env bash
# A release build with an embedded bundle. Requires an Expo prebuild and pod
# install in mobile/ios. Never use a paired phone or an existing simulator.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "${1:?Pass an output directory for the build and screenshot.}"
out=$(cd "$1" && pwd -P)
export NODE_ENV=production RCT_NO_LAUNCH_PACKAGER=1
export EXTRA_PACKAGER_ARGS="--max-workers 2"

# Select an installed combination. Model names and runtimes change with Xcode.
pair=$(xcrun simctl list devices available --json | python3 -c '
import json, sys
devices = json.load(sys.stdin)["devices"]
pairs = []
for runtime, phones in devices.items():
    if ".SimRuntime.iOS-" not in runtime:
        continue
    for phone in phones:
        model = phone.get("deviceTypeIdentifier", "")
        if ".SimDeviceType.iPhone-" in model:
            version = tuple(int(n) for n in runtime.split("iOS-")[1].split("-"))
            pairs.append((version, runtime, model))
if not pairs:
    sys.exit("Install an iOS Simulator runtime in Xcode to check the phone app.")
_, runtime, model = max(pairs)
print(model, runtime)
')
read -r model runtime <<< "$pair"
device=$(xcrun simctl create "Globe build check" "$model" "$runtime")
cleanup_simulator() {
  xcrun simctl shutdown "$device" >/dev/null 2>&1 || true
  xcrun simctl delete "$device"
}
trap cleanup_simulator EXIT

xcodebuild -quiet -workspace ios/Globe.xcworkspace -scheme Globe -configuration Release \
  -destination "platform=iOS Simulator,id=$device" -derivedDataPath "$out" -jobs 2 \
  CODE_SIGN_IDENTITY=- DEVELOPMENT_TEAM= COMPILER_INDEX_STORE_ENABLE=NO \
  ONLY_ACTIVE_ARCH=YES build

app="$out/Build/Products/Release-iphonesimulator/Globe.app"
extension="$app/PlugIns/GlobeAlerts.appex"
test -s "$app/main.jsbundle"
test -x "$extension/GlobeAlerts"
bundle=$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$app/Info.plist")
test "$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$extension/Info.plist")" = "$bundle.alerts"

xcrun simctl bootstatus "$device" -b
xcrun simctl install "$device" "$app"
launch=$(xcrun simctl launch "$device" "$bundle")
pid=${launch##*: }
[[ $pid =~ ^[1-9][0-9]*$ ]]
# React Native starts after the native launch returns. Fail on a startup crash.
for _ in {1..10}; do
  sleep 1
  kill -0 "$pid"
done
xcrun simctl io "$device" screenshot "$out/launch.png"
echo "Launched $bundle with its embedded bundle and GlobeAlerts extension."
