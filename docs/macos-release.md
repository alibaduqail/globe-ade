# Signing and notarizing the Mac app

A Mac build is ad hoc signed unless you ask for more. `scripts/bundle.sh`, `scripts/open.sh` and a plain `scripts/package.sh` need no Apple account. macOS refuses to open an ad hoc build that was downloaded until you approve it once.

With `GLOBE_SIGNING=developer-id`, [sign-macos.sh](../scripts/sign-macos.sh) signs the app with your Developer ID, sends it to Apple's notary service, staples the ticket and writes the archive. You need a paid Apple Developer membership.

## What you need

- A **Developer ID Application** certificate and its private key in a keychain.
- Credentials for the notary service: a saved `notarytool` profile, or an App Store Connect API key.

| Variable | Value |
|---|---|
| `GLOBE_SIGNING` | `developer-id`. Unset or `adhoc` for an ordinary build. |
| `GLOBE_SIGN_IDENTITY` | The certificate's name, `Developer ID Application: …`, or its SHA-1. |
| `GLOBE_SIGN_KEYCHAIN` | Optional. The keychain that holds the certificate, and the profile if you use one. |
| `GLOBE_NOTARY_PROFILE` | The name of a saved profile. Use this or the three below. |
| `GLOBE_NOTARY_KEY` | The path of the API key's `.p8` file. |
| `GLOBE_NOTARY_KEY_ID` | The key's ID. |
| `GLOBE_NOTARY_ISSUER` | The issuer ID. |

Empty counts as unset. The script stops if some settings are present and others are missing, or if any is present without `GLOBE_SIGNING=developer-id`.

## On your own Mac

Save the notary credentials once. The command asks for what it needs and keeps it in your keychain:

```sh
xcrun notarytool store-credentials globe-notary
```

Then build the archive:

```sh
GLOBE_SIGNING=developer-id \
GLOBE_SIGN_IDENTITY='Developer ID Application: <name> (<team>)' \
GLOBE_NOTARY_PROFILE=globe-notary \
scripts/package.sh
```

To sign an app or an archive that is already built, run `scripts/sign-macos.sh release <app|zip> <archive.zip>` with the same variables. It signs a copy.

## In CI

Build first with no secrets, then sign the built archive in a job that only a protected environment can give secrets to. The build runs the build scripts of every library, which could read anything in their environment or an unlocked keychain. Pull requests never run the signing job.

The [release workflow](../.github/workflows/release.yml) uses the `macos-release` environment. Restrict it to the protected `main` branch and release tags that match `v*`. Create the following environment secrets.

| Environment secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE_P12` | Base64 of the Developer ID Application certificate and its private key in PKCS #12 format |
| `MACOS_CERTIFICATE_PASSWORD` | Password for that archive |
| `MACOS_SIGN_IDENTITY` | Full Developer ID Application identity |
| `MACOS_NOTARY_KEY_P8` | Base64 of the App Store Connect API private key |
| `MACOS_NOTARY_KEY_ID` | ID of that key |
| `MACOS_NOTARY_ISSUER` | Issuer ID |

Set the repository variable `MACOS_SIGNING` to `developer-id` and run the release workflow manually on `main`. Only the dedicated signing job receives these secrets. Test the resulting archive before pushing a version tag. With signing enabled, a failed signing job blocks publication.

## What is signed

Each program is signed by name, from the inside out, with the hardened runtime and a secure timestamp. A program in the bundle that the script doesn't know stops the release.

| Program | Entitlements |
|---|---|
| `Contents/MacOS/globe` | [microphone](../scripts/entitlements/globe.plist). macOS asks the app for its helper's recording. |
| `Contents/MacOS/globe-voice` | [microphone](../scripts/entitlements/voice.plist) |
| `Contents/MacOS/globe-snapshots` | None. Screen recording and Accessibility are permissions you grant, not entitlements. |
| `Contents/Helpers/Globe Browser.app` | None. WebKit runs web pages in Apple's own processes. |

The script then unpacks the archive it made and checks every signature, the team, the hardened runtime, the timestamps, the stapled ticket and Gatekeeper's answer. If a step fails, no archive is left at the output path.

`sh scripts/test-sign-macos.sh` checks the script with stand-ins for Apple's tools. It signs nothing and sends nothing.

## Limits

- The hardened runtime also affects what a command in a Globe terminal can ask macOS for. The microphone is allowed. The camera and Apple events are not.
- macOS may ask for permissions again when you move from an ad hoc build to a signed one.
- Only the app is stapled. The archive itself can't be.
