#!/bin/sh
# Official Developer ID signing and notarization of the Mac app. Off unless GLOBE_SIGNING is
# `developer-id`. docs/macos-release.md lists the variables.
#
#   sign-macos.sh check                      checks the settings, prints `adhoc` or `developer-id`
#   sign-macos.sh release <app|zip> <zip>    signs a copy, notarizes it and writes the archive
set -eu
scripts=$(cd "$(dirname "$0")" && pwd)
browser="Contents/Helpers/Globe Browser.app"

fail() {
    echo "sign-macos: $*" >&2
    exit 1
}

# An empty variable counts as unset, which is what CI gives for a secret that doesn't exist.
check() {
    identity=${GLOBE_SIGN_IDENTITY:-}
    keychain=${GLOBE_SIGN_KEYCHAIN:-}
    saved=${GLOBE_NOTARY_PROFILE:-}
    key=${GLOBE_NOTARY_KEY:-}
    key_id=${GLOBE_NOTARY_KEY_ID:-}
    issuer=${GLOBE_NOTARY_ISSUER:-}
    case ${GLOBE_SIGNING:-adhoc} in
    adhoc)
        [ -z "$identity$keychain$saved$key$key_id$issuer" ] ||
            fail "signing settings are set, but GLOBE_SIGNING is not developer-id. Set it, or unset them."
        mode=adhoc
        return
        ;;
    developer-id) mode=developer-id ;;
    *) fail "GLOBE_SIGNING must be developer-id or adhoc." ;;
    esac
    [ "$(uname -s)" = Darwin ] || fail "Developer ID signing needs macOS."
    [ -n "$identity" ] || fail "GLOBE_SIGN_IDENTITY is missing."
    case $identity in
    "Developer ID Application: "*) ;;
    *)
        printf '%s\n' "$identity" | grep -Eq '^[0-9A-Fa-f]{40}$' ||
            fail "GLOBE_SIGN_IDENTITY must name a 'Developer ID Application' certificate or its SHA-1."
        ;;
    esac
    if [ -n "$saved" ]; then
        [ -z "$key$key_id$issuer" ] ||
            fail "set GLOBE_NOTARY_PROFILE or the three API key variables, not both."
    else
        [ -n "$key$key_id$issuer" ] ||
            fail "notary credentials are missing: set GLOBE_NOTARY_PROFILE, or GLOBE_NOTARY_KEY, GLOBE_NOTARY_KEY_ID and GLOBE_NOTARY_ISSUER."
        [ -n "$key" ] || fail "GLOBE_NOTARY_KEY is missing."
        [ -n "$key_id" ] || fail "GLOBE_NOTARY_KEY_ID is missing."
        [ -n "$issuer" ] || fail "GLOBE_NOTARY_ISSUER is missing."
        [ -s "$key" ] || fail "GLOBE_NOTARY_KEY must be the path of a .p8 key file."
    fi
}

notary() {
    if [ -n "$saved" ]; then
        set -- "$@" --keychain-profile "$saved"
        [ -z "$keychain" ] || set -- "$@" --keychain "$keychain"
    else
        set -- "$@" --key "$key" --key-id "$key_id" --issuer "$issuer"
    fi
    xcrun notarytool "$@"
}

sign() {
    if [ -n "$keychain" ]; then
        set -- --keychain "$keychain" "$@"
    fi
    codesign --force --options runtime --timestamp --sign "$identity" "$@" >&2
}

# Every program in the bundle must be one that `sign_app` signs. A new helper fails here
# instead of at Apple, or worse, shipping with the signature it was built with.
reject_unknown_code() {
    find "$1/Contents" -type f >"$stage/files"
    while IFS= read -r file; do
        case ${file#"$1/"} in
        Contents/MacOS/globe | Contents/MacOS/globe-voice | Contents/MacOS/globe-snapshots) continue ;;
        "$browser/Contents/MacOS/Globe Browser") continue ;;
        esac
        case $(od -An -tx1 -N4 "$file" | tr -d ' \n') in
        cffaedfe | cefaedfe | feedfacf | feedface | cafebabe | cafebabf)
            fail "unknown program in the app: ${file#"$1/"}. Add it to sign-macos.sh."
            ;;
        esac
        [ ! -x "$file" ] ||
            fail "unknown executable in the app: ${file#"$1/"}. Add it to sign-macos.sh."
    done <"$stage/files"
}

# Inside out: a signature covers what is nested in it. `--deep` would give every helper the
# same entitlements, so each one is signed by name.
sign_app() {
    for item in Contents/MacOS/globe Contents/MacOS/globe-voice Contents/MacOS/globe-snapshots \
        "$browser/Contents/MacOS/Globe Browser"; do
        [ -f "$1/$item" ] || fail "the app has no $item."
    done
    [ -z "$(find "$1" -type l)" ] || fail "the app holds a symbolic link."
    reject_unknown_code "$1"
    sign --identifier app.globe-ade.voice --entitlements "$scripts/entitlements/voice.plist" \
        "$1/Contents/MacOS/globe-voice"
    sign --identifier app.globe-ade.snapshots "$1/Contents/MacOS/globe-snapshots"
    sign "$1/$browser"
    sign --entitlements "$scripts/entitlements/globe.plist" "$1"
}

# Checks one piece of signed code, and that it has the same team as the app.
verify_code() {
    # Apple's own requirement for a Developer ID Application certificate.
    codesign --verify --strict \
        -R='anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' \
        "$1" >&2 || fail "$1 is not signed with a Developer ID."
    details=$(codesign --display --verbose=4 "$1" 2>&1) || fail "can't read the signature of $1."
    printf '%s\n' "$details" | grep -q 'flags=.*[(,]runtime[,)]' || fail "$1 lacks the hardened runtime."
    printf '%s\n' "$details" | grep -q '^Timestamp=' || fail "$1 lacks a secure timestamp."
    found=$(printf '%s\n' "$details" | sed -n 's/^TeamIdentifier=//p')
    [ -n "$team" ] || team=$found
    [ -n "$found" ] && [ "$found" = "$team" ] || fail "$1 is signed by another team."
    entitlements=$(codesign --display --entitlements - --xml "$1" 2>/dev/null) ||
        fail "can't read the entitlements of $1."
    case $entitlements in
    *get-task-allow*) fail "$1 lets a debugger attach (get-task-allow)." ;;
    esac
}

verify_app() {
    codesign --verify --deep --strict "$1" >&2 || fail "the signature of the app is broken."
    team=
    for item in "" /Contents/MacOS/globe-voice /Contents/MacOS/globe-snapshots "/$browser"; do
        verify_code "$1$item"
    done
    for item in "" /Contents/MacOS/globe-voice; do
        codesign --display --entitlements - --xml "$1$item" 2>/dev/null |
            grep -q com.apple.security.device.audio-input ||
            fail "$1$item may not use the microphone."
    done
}

notarize() {
    ditto -c -k --sequesterRsrc --keepParent "$1" "$stage/submission.zip"
    echo "sign-macos: waiting for Apple's notary service" >&2
    result=$(notary submit "$stage/submission.zip" --wait --timeout 30m --output-format json) ||
        result="${result:-}"
    status=$(printf '%s' "$result" | sed -n 's/.*"status" *: *"\([^"]*\)".*/\1/p')
    if [ "$status" != Accepted ]; then
        id=$(printf '%s' "$result" | sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p')
        [ -z "$id" ] || notary log "$id" >&2 || true
        fail "Apple did not accept the app (status: ${status:-none})."
    fi
    xcrun stapler staple "$1" >&2
}

release() {
    [ "$mode" = developer-id ] || fail "release needs GLOBE_SIGNING=developer-id."
    stage=$(mktemp -d)
    trap 'rm -rf "$stage"' EXIT
    mkdir "$stage/app" "$stage/delivered"
    case $1 in
    *.zip) ditto -x -k "$1" "$stage/app" ;;
    *.app) ditto "$1" "$stage/app/Globe ADE.app" ;;
    *) fail "expected an .app or a .zip: $1" ;;
    esac
    app="$stage/app/Globe ADE.app"
    [ -d "$app" ] || fail "no Globe ADE.app in $1."
    # A run that fails must not leave an older or unsigned archive under the release name.
    rm -f "$2"
    sign_app "$app"
    verify_app "$app"
    notarize "$app"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/release.zip"

    # What people download is the archive, so check what comes out of it.
    ditto -x -k "$stage/release.zip" "$stage/delivered"
    delivered="$stage/delivered/Globe ADE.app"
    verify_app "$delivered"
    xcrun stapler validate "$delivered" >&2 || fail "the archive has no notarization ticket."
    assessed=$(spctl --assess --type execute --verbose=4 "$delivered" 2>&1) ||
        fail "Gatekeeper rejects the app: $assessed"
    printf '%s\n' "$assessed" | grep -qx 'source=Notarized Developer ID' ||
        fail "Gatekeeper does not see a notarized app: $assessed"
    mkdir -p "$(dirname "$2")"
    mv "$stage/release.zip" "$2"
}

case "${1:-}:$#" in
check:1)
    check
    echo "$mode"
    ;;
release:3)
    check
    release "$2" "$3"
    ;;
*)
    echo "usage: $0 check | release <app|zip> <archive.zip>" >&2
    exit 64
    ;;
esac
