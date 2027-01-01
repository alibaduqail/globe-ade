# Mobile release guide

This guide covers building and distributing the Globe phone app (`mobile/`) for iOS and Android with Expo Application Services (EAS).

## App identity and files

The static baseline lives in [mobile/app.json](../mobile/app.json) and keeps the current identity:

- App name: `Globe`, slug: `globe`, URL scheme: `globe://`, version: `0.1.0`
- iOS bundle ID: `dev.globe.mobile` (and `dev.globe.mobile.alerts` for the `GlobeAlerts` notification service extension)
- Android package: `dev.globe.mobile`
- Sealed storage: `expo-secure-store`, `expo-sqlite` with `useSQLCipher: true`, and `android.allowBackup: false`

[mobile/app.config.ts](../mobile/app.config.ts) layers operator settings onto `mobile/app.json` at evaluation time. It does not invent a project ID, Expo account owner, Apple team ID, or store ID.

[mobile/eas.json](../mobile/eas.json) defines three build profiles and one submission profile:

| Profile | Distribution | EAS environment | iOS output | Android output |
| --- | --- | --- | --- | --- |
| `development` | `internal` | `development` | Debug simulator build | Debug `.apk` (`:app:assembleDebug`) |
| `preview` | `internal` | `preview` | Release ad-hoc `.ipa` | Release `.apk` |
| `production` | `store` | `production` | Release store `.ipa` | Release store `.aab` (`app-bundle`) |

`cli.appVersionSource` is `remote` with `autoIncrement: true` on `production`, so EAS tracks native build numbers (`ios.buildNumber` and `android.versionCode`) on Expo servers instead of mutating repository files.

## Environment variables

Pass operator values through EAS Environments (`development`, `preview`, `production`) or your shell/CI environment.

| Variable | Required for | Purpose and format |
| --- | --- | --- |
| `EXPO_PUBLIC_GLOBE_RELAY` | Hosted Globe Connect | Origin URL of your relay (`https://<lowercase-host>[:port]`). Required by `preview` and `production` builds that offer Globe Connect. `development` also accepts `http://localhost[:port]` or `http://127.0.0.1[:port]`. |
| `EAS_PROJECT_ID` (or `GLOBE_EAS_PROJECT_ID`) | Remote EAS builds | UUID of your Expo project from `eas init` or `eas project:info`. |
| `EXPO_OWNER` (or `GLOBE_EXPO_OWNER`) | Team or org projects | Expo account or organization slug for `owner`. |
| `GLOBE_APPLE_TEAM` | iOS device and store builds | 10-character uppercase alphanumeric Apple Developer Team ID. Applied to both `Globe` and `GlobeAlerts`. |
| `GLOBE_IOS_BUNDLE_IDENTIFIER` | Custom iOS distribution | Overrides `dev.globe.mobile` and updates `GlobeAlerts` (`<id>.alerts`) and its App Group (`group.<id>.alerts`). |
| `GLOBE_ANDROID_PACKAGE` | Custom Android distribution | Overrides `dev.globe.mobile` for Google Play. |
| `GLOBE_IOS_BUILD_NUMBER` | Local versioning only | Numeric `CFBundleVersion` override when `appVersionSource` is `local`. |
| `GLOBE_ANDROID_VERSION_CODE` | Local versioning only | Positive integer `versionCode` override when `appVersionSource` is `local`. |
| `GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION` | App Store Connect | Set `"true"` or `"false"` to populate `ITSAppUsesNonExemptEncryption` after your export-compliance review. |

### Relay visibility on EAS

`mobile/src/platform.ts` reads `process.env.EXPO_PUBLIC_GLOBE_RELAY` at bundle time and validates it with `relayAddress` in `mobile/src/connect/relay.ts`. Because Expo inlines `EXPO_PUBLIC_` variables into the JavaScript bundle, store `EXPO_PUBLIC_GLOBE_RELAY` on EAS with **plain text** or **sensitive** visibility, never **secret** visibility.

If you omit `EXPO_PUBLIC_GLOBE_RELAY`, the app disables Globe Connect and offers Tailscale and direct link pairing only.

## Platform notes

### iOS alerts extension and capabilities

[mobile/plugins/alerts/index.cjs](../mobile/plugins/alerts/index.cjs) adds the `GlobeAlerts` notification service extension target during `expo prebuild`. [mobile/app.config.ts](../mobile/app.config.ts) mirrors that target under `extra.eas.build.experimental.ios.appExtensions` so EAS CLI discovers both bundle IDs and the shared App Group (`group.<bundleIdentifier>.alerts`) before prebuild runs.

Before the first production iOS build:

1. Register or sync both App IDs (`<bundleIdentifier>` and `<bundleIdentifier>.alerts`) and the shared App Group (`group.<bundleIdentifier>.alerts`) with EAS credentials or the Apple Developer Portal.
2. Enable **Push Notifications** and **App Groups** on the main app ID, and **App Groups** on the `.alerts` extension ID.
3. Configure your APNs key or push certificate on the relay (`APPLE_KEY`, `APPLE_KEY_ID`, `APPLE_TEAM_ID`, and `APPLE_TOPIC` in [docs/globe-connect.md](globe-connect.md)).
4. Review Apple export compliance for SQLCipher, Noise, and HPKE encryption before setting `GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION`.

### Android sharing and alerts

`mobile/package.json` excludes `expo-notifications` from Android autolinking because [mobile/modules/globe-android](../mobile/modules/globe-android) implements local background monitoring and notifications directly. Production Android builds keep `allowBackup: false` so backups do not copy local device keys or `globe.db`.

### Archive ignores

When you run EAS inside the Git checkout, it reads the [repository archive rules](../.easignore). They include only the phone's build inputs and omit Git history, tests, local credentials and generated native projects. Keep the [standalone rules](../mobile/.easignore) in sync. To use the standalone rules from inside the checkout, run from `mobile/` with both `EAS_NO_VCS=1` and `EAS_PROJECT_ROOT="$PWD"`. The path must be absolute.

After adding a new build input at the top level of `mobile/`, add it to both lists. The preflight check compares the two files. Inspect each archive before the first upload.

## Preflight verification

To verify iOS without a signing account, run the **CI** workflow manually with **Also build and launch the phone app in an iPhone simulator** selected. Leave the desktop-only option off. The job uses a [macOS runner with simulator runtimes](https://github.com/actions/runner-images/blob/main/images/macos/macos-26-arm64-Readme.md#installed-simulators), checks the embedded JavaScript and notification extension, then opens the app on a fresh simulator. Inspect the `globe-ios-simulator` artifact for the first screen. Device signing, push delivery and store submission need separate checks.

Run local checks from `mobile/` before starting a remote build or submitting:

```sh
cd mobile
pnpm install --frozen-lockfile
pnpm check

# Production preflight with your operator env values
EXPO_PUBLIC_GLOBE_RELAY=https://<your-relay-host> \
EAS_PROJECT_ID=<your-eas-project-uuid> \
GLOBE_APPLE_TEAM=<YOURTEAMID> \
node scripts/release-preflight.ts --profile production --platform all --require-eas

# Inspect evaluated Expo config and verify JS bundle export
pnpm exec expo config --type public --json
pnpm exec expo export --platform all --output-dir /tmp/globe-phone-export
```

`release-preflight.ts` rejects `localhost`, `.local`, and RFC 2606 `example.*` hosts in `preview` and `production` builds so documentation placeholders do not ship by mistake. Pass `--allow-no-relay` if you intentionally ship a build without Globe Connect. Add `--json` for machine-readable CI output.

## Building and submitting with EAS

1. Authenticate with Expo (`eas login` or `EXPO_TOKEN` in CI) and link the project (`eas init` or pass `EAS_PROJECT_ID`).
2. Configure EAS environment variables for `development`, `preview`, and `production` (`eas env:create`), including `EXPO_PUBLIC_GLOBE_RELAY`.
3. Inspect the build archive once to confirm secrets and unrelated repo folders stay excluded:

```sh
eas build:inspect --platform android --stage archive --output /tmp/globe-android-archive --profile production
eas build:inspect --platform ios --stage archive --output /tmp/globe-ios-archive --profile production
```

Inspect each [build archive](https://docs.expo.dev/eas/cli/#eas-buildinspect) separately. Keep the module under `mobile/modules/globe-android/android/src` in the archive. Only the generated top-level native folders are excluded. Choose an [Android application ID](https://developer.android.com/build/configure-app-module) with at least two segments. Start each segment with a letter and use letters, digits and underscores. Google Play caps the [Android version code](https://developer.android.com/studio/publish/versioning) at 2,100,000,000.

4. Run internal QA builds first (`--profile preview`), then store builds (`--profile production`):

```sh
eas build --platform all --profile preview
eas build --platform all --profile production
```

5. Submit store binaries once verified:

```sh
eas submit --platform ios --profile production
eas submit --platform android --profile production
```

`submit.production.android` targets the Play Console `internal` track in `draft` status so releases do not roll out automatically. Supply your Apple App Store Connect identifiers (`ascAppId`, `appleTeamId`) and Google Play service account credentials through EAS credentials or CI flags rather than committing them.
