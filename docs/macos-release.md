# Signing and notarizing the Mac app

A Mac build is ad hoc signed unless you ask for more. `scripts/bundle.sh`, `scripts/open.sh` and a plain `scripts/package.sh` need no Apple account. macOS refuses to open an ad hoc build that was downloaded until you approve it once.

With `GLOBE_SIGNING=developer-id`, [sign-macos.sh](../scripts/sign-macos.sh) signs the app with your Developer ID, sends it to Apple's notary service, staples the ticket and writes the archive. You need a paid Apple Developer membership. Nothing signs or publishes on its own: a person sets the variables, or starts the release workflow.

## What you need

- A **Developer ID Application** certificate and its private key in a keychain.
- Credentials for the notary service: a saved `notarytool` profile, or an App Store Connect API key.
- Xcode 13 or later, or its Command Line Tools, for `notarytool` and `stapler`.

| Variable | Value |
|---|---|
| `GLOBE_SIGNING` | `developer-id`. Unset or `adhoc` for an ordinary build. |
| `GLOBE_SIGN_IDENTITY` | The certificate's name, `Developer ID Application: <name> (<team>)`, or its SHA-1. |
| `GLOBE_TEAM_ID` | Optional. Your ten-character Team ID. The certificate and every signature must then belong to it. |
| `GLOBE_SIGN_KEYCHAIN` | Optional. The keychain file that holds the certificate, and the profile if you use one. |
| `GLOBE_NOTARY_PROFILE` | The name of a saved profile. Use this or the three below. |
| `GLOBE_NOTARY_KEY` | The path of the API key's `.p8` file. |
| `GLOBE_NOTARY_KEY_ID` | The key's ID. |
| `GLOBE_NOTARY_ISSUER` | The issuer ID. |

Empty counts as unset. The script stops if some settings are present and others are missing, or if any is present without `GLOBE_SIGNING=developer-id`.

The script looks the identity up with `security find-identity -v -p codesigning`, which lists only valid certificates, and then signs with that certificate's SHA-1. A renewed certificate often has the same name as the old one. If both are in the keychain, the script lists their SHA-1s and you choose one. The team comes from the `(<team>)` at the end of the certificate's name. Without one there, set `GLOBE_TEAM_ID`.

## On your own Mac

Save the notary credentials once. The command asks for what it needs and keeps it in your keychain:

```sh
xcrun notarytool store-credentials globe-notary
```

Check the settings before the long build. `preflight` finds the certificate, names its team, and asks Apple's notary service for your submission history. That proves the credentials work. It signs nothing and sends no app:

```sh
export GLOBE_SIGNING=developer-id
export GLOBE_SIGN_IDENTITY='Developer ID Application: <name> (<team>)'
export GLOBE_NOTARY_PROFILE=globe-notary
scripts/sign-macos.sh preflight
```

Then build the archive with the same variables:

```sh
scripts/package.sh
```

`package.sh` checks the settings and the certificate again before it builds. The build itself runs with none of these variables.

To sign an app or an archive that is already built, run `scripts/sign-macos.sh release <app|zip> <archive.zip>` with the same variables. It signs a copy. An input archive must hold only `Globe ADE.app`.

## In CI

Build first with no secrets, then sign the built archive in a job that only a protected environment can give secrets to. The build runs the build scripts of every library, which could read anything in their environment or an unlocked keychain. Pull requests never run the signing job.

The [release workflow](../.github/workflows/release.yml) uses the `macos-release` environment. In the repository's environment settings:

1. Limit its deployment branches and tags to `main` and tags that match `v*`.
2. Add yourself as a required reviewer, so that each signing run waits for a person to approve it.
3. Create the following environment secrets.

| Environment secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE_P12` | Base64 of the Developer ID Application certificate and its private key in PKCS #12 format |
| `MACOS_CERTIFICATE_PASSWORD` | Password for that archive |
| `MACOS_SIGN_IDENTITY` | Full Developer ID Application identity, or its SHA-1 |
| `MACOS_NOTARY_KEY_P8` | Base64 of the App Store Connect API private key |
| `MACOS_NOTARY_KEY_ID` | ID of that key |
| `MACOS_NOTARY_ISSUER` | Issuer ID |

Set the repository variable `MACOS_SIGNING` to `developer-id`. Set `MACOS_TEAM_ID` to your Team ID as well if you want CI to pin the team. Any other value of `MACOS_SIGNING` stops the Mac build at once, so a misspelling can't quietly skip the signing.

Run the release workflow by hand on `main`, approve the signing job, and test the archive it uploads before you push a version tag. Only the signing job receives the secrets. It builds a temporary keychain under the runner's temporary folder, deletes the certificate file once it's imported, and deletes the keychain and the key at the end, even if the step is stopped. It writes a SHA-256 checksum beside the signed archive. With signing on, `publish` releases only when the signing job succeeded and that checksum matches the Mac archive.

## What is signed

Each program is signed by name, from the inside out, with the hardened runtime and a secure timestamp. A program in the bundle that the script doesn't know, a symbolic link, or any other special file stops the release before anything is signed.

| Program | Identifier | Entitlements |
|---|---|---|
| `Contents/MacOS/globe` (the app) | `app.globe-ade.globe` | [microphone](../scripts/entitlements/globe.plist). macOS asks the app for its helper's recording. |
| `Contents/MacOS/globe-voice` | `app.globe-ade.voice` | [microphone](../scripts/entitlements/voice.plist) |
| `Contents/MacOS/globe-snapshots` | `app.globe-ade.snapshots` | None. Screen recording and Accessibility are permissions you grant, not entitlements. |
| `Contents/Helpers/Globe Browser.app` | `app.globe-ade.globe.browser` | None. WebKit runs web pages in Apple's own processes. |

## What is checked

Before notarizing, and again on the app it unpacks from the finished archive, the script checks:

- the whole bundle with `codesign --verify --deep --strict`.
- for each program: Apple's Developer ID requirement, with the leaf certificate's team, and the team identifier, the first signing authority (which must be the chosen certificate), the identifier, the hardened runtime, the secure timestamp, and exactly the entitlements in the table.
- that the archive holds only `Globe ADE.app`, with the stapled ticket (`stapler validate`) and Gatekeeper's answer `source=Notarized Developer ID` (`spctl --assess`).

If any step fails or the run is interrupted, no archive is left at the output path, not even an older one. The new archive is written beside it and renamed into place at the end, and the temporary files are removed. A plain ad hoc `package.sh` also unpacks its archive and verifies the signature.

`sh scripts/test-sign-macos.sh` checks both scripts with stand-ins for Apple's tools, in a temporary home folder. It signs nothing, reads no keychain and sends nothing. `SIGN_TEST_SHELL=/bin/dash` runs the scripts with dash, as on Ubuntu.

## When it stops

| Message | What to do |
|---|---|
| `no valid signing identity` | The certificate or its private key isn't in the keychain. Import both, or set `GLOBE_SIGN_KEYCHAIN`. |
| `the certificate ... is not valid` | It expired or was revoked, or the Developer ID intermediate certificate is missing. Renew it, or install the intermediate from Apple's certificate authority page. |
| `several certificates match` | Set `GLOBE_SIGN_IDENTITY` to one of the SHA-1s listed. |
| `belongs to team` | The certificate is another team's. Fix `GLOBE_SIGN_IDENTITY` or `GLOBE_TEAM_ID`. |
| `xcrun can't find notarytool` | Install Xcode 13 or later, or its Command Line Tools, and select it with `xcode-select`. |
| `refused the credentials` | Check the profile or the API key, or the network, then run `preflight` again. |
| `Apple is still checking submission <id>` | Nothing was stapled. Follow it with `xcrun notarytool info <id>`. Run the release again only once you know why it took more than 30 minutes. |
| `Apple did not accept the app` | The notary log is printed above the message. Fix what it names and run again. |
| `unknown program` or `unknown executable` | A new helper is in the bundle. Sign it by name in `sign-macos.sh`, and add it to the table above. |

## Limits

- The hardened runtime also affects what a command in a Globe terminal can ask macOS for. The microphone is allowed. The camera and Apple events are not.
- macOS may ask for permissions again when you move from an ad hoc build to a signed one.
- Only the app is stapled. The archive itself can't be.
- Only the Apple silicon archive is signed in CI.
