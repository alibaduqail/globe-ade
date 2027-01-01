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

`cli.appVersionSource` is `remote` with `autoIncrement: true` on `production`, so EAS tracks native build numbers (`ios.buildNumber` and `android.versionCode`) on Expo servers instead of mutating repository files. `cli.requireCommit` is `true`, so EAS builds only the last commit and refuses to start while the checkout has changes. `cli.version` asks for EAS CLI 28.5.0 or later, the version these steps were checked against.

`submit.production.android` uploads to the Play Console `internal` track as a `draft`. EAS would otherwise default `releaseStatus` to `completed`, which sends the upload to testers at once. `submit.production.ios` has no `ascAppId` in the repository. [mobile/scripts/release-distribution.ts](../mobile/scripts/release-distribution.ts) writes it into the checkout just before a submission, from `GLOBE_ASC_APP_ID`.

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
| `GLOBE_ASC_APP_ID` | iOS submission | The app's numeric Apple ID in App Store Connect, under **App Information**. EAS can't submit without it in non-interactive mode. |

With `appVersionSource` set to `remote`, EAS ignores `GLOBE_IOS_BUILD_NUMBER` and `GLOBE_ANDROID_VERSION_CODE`, so the preflight refuses a build while either is set.

EAS evaluates the app config with the variables of the profile's EAS environment, not the ones in your shell or CI job. Put every value a build needs, identity included, in the EAS `production` environment as plain text.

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

To verify iOS without a signing account on a newly pushed branch, use `scripts/check-on-github.py --ios-simulator` from the repository root. It requests the iPhone simulator and the workspace checks in one run. Repeating the command uses the same run. If a run already exists without the simulator, the command reports the missing result and leaves that run alone.

You can also start **CI** manually with **Also build and launch the phone app in an iPhone simulator** selected. Leave the desktop-only option off. Wait for any current checks on the branch to finish first, since a new run cancels them.

The job uses a [macOS runner with simulator runtimes](https://github.com/actions/runner-images/blob/main/images/macos/macos-26-arm64-Readme.md#installed-simulators), checks the embedded JavaScript and notification extension, then opens the app on a fresh simulator. Inspect the `globe-ios-simulator` artifact for the first screen. Device signing, push delivery and store submission need separate checks.

Run local checks from `mobile/` before starting a remote build or submitting:

```sh
cd mobile
pnpm install --frozen-lockfile
pnpm check
node --test scripts/release-distribution.test.ts

# Production preflight for one store, with your operator values
EXPO_PUBLIC_GLOBE_RELAY=https://<your-relay-host> \
EAS_PROJECT_ID=<your-eas-project-uuid> \
GLOBE_APPLE_TEAM=<your-team-id> \
node scripts/release-preflight.ts --profile production --platform ios --require-eas \
  --archive --expect-identity <bundle-id> --expect-version <version>

# Inspect evaluated Expo config and verify JS bundle export
pnpm exec expo config --type public --json
pnpm exec expo export --platform all --output-dir /tmp/globe-phone-export
```

`release-preflight.ts` checks the selected profile as EAS resolves it, following `extends` and letting the platform's own section override shared fields. It rejects `localhost`, `.local`, and RFC 2606 `example.*` relay hosts in `preview` and `production` builds so documentation placeholders do not ship by mistake. Pass `--allow-no-relay` if you intentionally ship a build without Globe Connect. Add `--json` for machine-readable output.

For a production build it also refuses:

- a development client, a simulator build, or `credentialsSource: "local"`
- `autoIncrement` other than `true` while versions are remote, because EAS would reuse the last build number and the store refuses a second upload with it
- `GLOBE_IOS_BUILD_NUMBER` or `GLOBE_ANDROID_VERSION_CODE` while versions are remote

The optional checks:

| Flag | Refuses |
| --- | --- |
| `--archive` | `requireCommit` off, changes in the checkout, no `.git` in the root rules, or an upload that holds anything outside `mobile/`, a credential file, a file that is not a build input, or that misses one. It rebuilds the upload list with the same Git commands EAS runs. |
| `--submit` | A submit profile that is missing, an Android upload that isn't a `draft`, an iOS profile without a numeric `ascAppId`, or an `applicationId`, `appleTeamId` or `bundleIdentifier` that differs from the app. |
| `--expect-identity <id>` | A bundle ID or application ID other than the one given. Needs `--platform ios` or `--platform android`. |
| `--expect-version <x.y.z>` | An app `version` other than the one given. |

## Store release

Each store release covers one platform and one commit. It builds a store binary on EAS, checks the finished build against what the operator asked for, and submits that build by its ID. The [mobile distribution workflow](../.github/workflows/mobile-distribution.yml) runs these steps, and you can run the same ones by hand. Neither path promotes anything to users. iOS builds land in App Store Connect and TestFlight, and Android builds land as drafts on the internal track. Someone still submits for App Review or releases in Play Console.

### One-time setup

1. Create the Expo project with `eas init`, note its UUID, and fill the EAS `production` environment with every value in [Environment variables](#environment-variables) that your release uses, as plain text.
2. Run `eas credentials` once for each platform with the `production` profile. For iOS, let EAS manage the distribution certificate and the profiles for both `<bundle ID>` and `<bundle ID>.alerts`, then choose **App Store Connect: Manage your API Key** and set up a key for EAS Submit. For Android, let EAS keep the upload keystore, and upload a Google service account key for EAS Submit. EAS then holds every signing and store credential, and CI needs only an Expo token.
3. Create the app in App Store Connect and in Play Console with the same identities.
4. In the GitHub repository, create two environments, `mobile-store-ios` and `mobile-store-android`. For each one, add required reviewers, turn on **Prevent self-review** when someone other than the person starting the run can approve, and limit deployments to the default branch and to tags.
5. Give each environment the secret `EXPO_TOKEN`, a personal access token of an Expo account that can build and submit this project, and these variables:

| Variable | `mobile-store-ios` | `mobile-store-android` |
| --- | --- | --- |
| `EAS_PROJECT_ID` | Required | Required |
| `EXPO_PUBLIC_GLOBE_RELAY`, or `GLOBE_ALLOW_NO_RELAY` set to `true` | Required | Required |
| `GLOBE_EXPO_OWNER` | If the project belongs to an organization | Same |
| `GLOBE_APPLE_TEAM`, `GLOBE_ASC_APP_ID`, `GLOBE_IOS_USES_NON_EXEMPT_ENCRYPTION` | Required | Not used |
| `GLOBE_IOS_BUNDLE_IDENTIFIER` | If not `dev.globe.mobile` | Not used |
| `GLOBE_ANDROID_PACKAGE` | Not used | If not `dev.globe.mobile` |

These variables are what the operator expects to ship. EAS builds with the EAS `production` environment, so keep the two in agreement. If they differ in identity, version, commit or project, the verification step stops before any submission.

### Run the workflow

Start **Mobile distribution** from the Actions tab on the default branch or a tag. Choose the platform, then the action:

- `build` makes a store build and verifies it. This is the default choice, and it submits nothing.
- `build-and-submit` also submits the build it just made.
- `submit-existing` verifies the EAS build named in **build_id**, then submits it. Run it from the commit that build was made from.

Type the bundle ID or application ID and the version you mean to ship. The environment's reviewers approve the run before the job can read `EXPO_TOKEN`. The job then:

1. Refuses a platform other than `ios` or `android`, an identity or version in the wrong form, a build ID that doesn't go with the action, and any ref other than the default branch or a tag.
2. Runs the production preflight with `--archive`, `--expect-identity` and `--expect-version`, so the config, the upload and the typed values agree before EAS starts.
3. Before a submission, writes `ascAppId` to `eas.json` for iOS, runs the `--submit` checks, and restores the file. A bad submit profile fails before the build, and the checkout stays clean for `requireCommit`.
4. Runs `eas build --non-interactive --freeze-credentials --wait --json`, or `eas build:view --json` for an existing build. `--freeze-credentials` stops EAS from creating or changing credentials during the run.
5. Passes the build JSON to `release-distribution.ts verify-build`. It accepts exactly one build that is `FINISHED`, without an error, from the `production` profile with `STORE` distribution, not for the simulator, with the typed identity and version, the commit of this run, the EAS project and owner from the environment, a valid build number, and an `https` link to an `.ipa` or `.aab`. It prints that build's ID and nothing else.
6. Writes `ascAppId` again for iOS and submits with `eas submit --id <verified ID> --non-interactive --wait`, so the binary that passed verification is the only one that can go. On iOS it passes `--no-auto-testflight-setup`, so EAS uploads the build and leaves TestFlight groups alone.

Only the EAS steps see `EXPO_TOKEN`. Each platform's runs queue one at a time and never cancel each other.

### The same steps by hand

From a clean checkout of the release commit, with `EXPO_TOKEN` and the variables above in your shell:

```sh
cd mobile
sha=$(git rev-parse HEAD)
node scripts/release-preflight.ts --profile production --platform android --require-eas \
  --archive --submit --expect-identity <application-id> --expect-version <version>
eas build --platform android --profile production --non-interactive --freeze-credentials \
  --wait --json > /tmp/globe-build.json
id=$(node scripts/release-distribution.ts verify-build --platform android \
  --build-json /tmp/globe-build.json --identity <application-id> --version <version> \
  --commit "$sha" --project "$EAS_PROJECT_ID")
eas submit --platform android --profile production --id "$id" --non-interactive --wait
```

For iOS, use `--platform ios` and the bundle ID. Leave `--submit` off the preflight, and after the build run `node scripts/release-distribution.ts prepare-submit --platform ios --asc-app-id "$GLOBE_ASC_APP_ID"` before `eas submit`. Writing `ascAppId` changes `eas.json`, so undo it with `git checkout -- eas.json` before the next build.

To see exactly what EAS uploaded, inspect each [build archive](https://docs.expo.dev/eas/cli/#eas-buildinspect) once:

```sh
eas build:inspect --platform android --stage archive --output /tmp/globe-android-archive --profile production
eas build:inspect --platform ios --stage archive --output /tmp/globe-ios-archive --profile production
```

Keep the module under `mobile/modules/globe-android/android/src` in the archive. Only the generated top-level native folders are excluded. Choose an [Android application ID](https://developer.android.com/build/configure-app-module) with at least two segments. Start each segment with a letter and use letters, digits and underscores. Google Play caps the [Android version code](https://developer.android.com/studio/publish/versioning) at 2,100,000,000.

Internal QA builds use the `preview` profile, for example `eas build --platform all --profile preview`. They are never submitted.
