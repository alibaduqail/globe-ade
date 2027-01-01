#!/bin/sh
# Official Developer ID signing and notarization of the Mac app. Off unless GLOBE_SIGNING is
# `developer-id`. docs/macos-release.md lists the variables.
#
#   sign-macos.sh check                      checks the settings and the signing identity,
#                                            prints `adhoc` or `developer-id`
#   sign-macos.sh preflight                  the same, then asks Apple's notary service
#                                            whether it accepts the credentials
#   sign-macos.sh release <app|zip> <zip>    signs a copy, notarizes it and writes the archive
set -eu
scripts=$(cd "$(dirname "$0")" && pwd)
browser="Contents/Helpers/Globe Browser.app"
app_name="Globe ADE.app"
microphone=com.apple.security.device.audio-input

fail() {
    echo "sign-macos: $*" >&2
    exit 1
}

# The keys of an entitlements property list, sorted, each followed by a space.
entitlement_keys() {
    grep -o '<key>[^<]*</key>' | sed 's/<[^>]*>//g' | sort | tr '\n' ' '
}

# Finds the one valid Developer ID Application certificate that GLOBE_SIGN_IDENTITY names.
# Signing then uses its SHA-1, so codesign can't pick another certificate with a similar name.
find_identity() {
    command -v security >/dev/null || fail "the security tool is missing."
    listed=$(security find-identity -v -p codesigning ${keychain:+"$keychain"}) ||
        fail "can't list the signing identities in ${keychain:-the keychain search list}."
    wanted=$identity
    printf '%s\n' "$identity" | grep -Eq '^[0-9A-Fa-f]{40}$' &&
        wanted=$(printf '%s' "$identity" | tr a-f A-F)
    matches=$(printf '%s\n' "$listed" |
        sed -n 's/^ *[0-9][0-9]*) \([0-9A-Fa-f]\{40\}\) "\(.*\)"$/\1 \2/p' |
        while read -r hash name; do
            hash=$(printf '%s' "$hash" | tr a-f A-F)
            [ "$hash" != "$wanted" ] && [ "$name" != "$wanted" ] || printf '%s %s\n' "$hash" "$name"
        done)
    if [ -z "$matches" ]; then
        # An expired, revoked or untrusted certificate is listed only without -v.
        invalid=$(security find-identity -p codesigning ${keychain:+"$keychain"} 2>/dev/null |
            grep -iF -- "$identity" | head -n 1 || true)
        [ -z "$invalid" ] ||
            fail "the certificate for GLOBE_SIGN_IDENTITY is not valid:$invalid. Renew it, or install Apple's Developer ID intermediate certificate."
        fail "no valid signing identity '$identity' in ${keychain:-the keychain search list}. 'security find-identity -v -p codesigning' lists the ones there."
    fi
    [ "$(printf '%s\n' "$matches" | wc -l | tr -d ' ')" = 1 ] ||
        fail "several certificates match '$identity'. Set GLOBE_SIGN_IDENTITY to the SHA-1 of one: $(printf '%s\n' "$matches" | tr '\n' ';')"
    certificate_hash=${matches%% *}
    certificate=${matches#* }
    case $certificate in
    "Developer ID Application: "*) ;;
    *) fail "'$certificate' is not a Developer ID Application certificate." ;;
    esac
    named_team=$(printf '%s' "$certificate" | sed -n 's/.*(\([A-Z0-9]\{10\}\))$/\1/p')
    team=${GLOBE_TEAM_ID:-$named_team}
    [ -n "$team" ] || fail "can't tell the team of '$certificate'. Set GLOBE_TEAM_ID."
    [ -z "$named_team" ] || [ "$named_team" = "$team" ] ||
        fail "'$certificate' belongs to team $named_team, but GLOBE_TEAM_ID is $team."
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
        [ -z "$identity$keychain$saved$key$key_id$issuer${GLOBE_TEAM_ID:-}" ] ||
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
    [ -z "${GLOBE_TEAM_ID:-}" ] || printf '%s\n' "$GLOBE_TEAM_ID" | grep -Eq '^[A-Z0-9]{10}$' ||
        fail "GLOBE_TEAM_ID must be the ten letters and digits of a Team ID."
    if [ -n "$saved" ]; then
        [ -z "$key$key_id$issuer" ] ||
            fail "set GLOBE_NOTARY_PROFILE or the three API key variables, not both."
    else
        [ -n "$key$key_id$issuer" ] ||
            fail "notary credentials are missing: set GLOBE_NOTARY_PROFILE, or GLOBE_NOTARY_KEY, GLOBE_NOTARY_KEY_ID and GLOBE_NOTARY_ISSUER."
        [ -n "$key" ] || fail "GLOBE_NOTARY_KEY is missing."
        [ -n "$key_id" ] || fail "GLOBE_NOTARY_KEY_ID is missing."
        [ -n "$issuer" ] || fail "GLOBE_NOTARY_ISSUER is missing."
        [ -s "$key" ] && [ -r "$key" ] || fail "GLOBE_NOTARY_KEY must be the path of a readable .p8 key file."
    fi
    [ -z "$keychain" ] || [ -f "$keychain" ] || fail "GLOBE_SIGN_KEYCHAIN is not a file: $keychain"
    for tool in codesign ditto spctl plutil xcrun; do
        command -v "$tool" >/dev/null || fail "$tool is missing. Install Xcode or its Command Line Tools."
    done
    for tool in notarytool stapler; do
        xcrun --find "$tool" >/dev/null 2>&1 ||
            fail "xcrun can't find $tool. Install Xcode 13 or later, or its Command Line Tools, and select it with xcode-select."
    done
    for file in globe voice; do
        entitlements="$scripts/entitlements/$file.plist"
        plutil -lint "$entitlements" >/dev/null || fail "$entitlements is not a valid property list."
        case " $(entitlement_keys <"$entitlements")" in
        *" com.apple.security.get-task-allow "*) fail "$entitlements lets a debugger attach." ;;
        *" $microphone "*) ;;
        *) fail "$entitlements lacks $microphone." ;;
        esac
    done
    find_identity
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

preflight() {
    if [ "$mode" = adhoc ]; then
        echo "GLOBE_SIGNING is adhoc: builds are ad hoc signed and need no Apple account."
        return
    fi
    echo "identity: $certificate ($certificate_hash)"
    echo "team: $team"
    notary history --output-format json >/dev/null ||
        fail "Apple's notary service refused the credentials, or could not be reached. Nothing was signed or sent."
    echo "notary credentials: accepted"
}

sign() {
    if [ -n "$keychain" ]; then
        set -- --keychain "$keychain" "$@"
    fi
    codesign --force --options runtime --timestamp --sign "$certificate_hash" "$@" >&2
}

# Nothing but folders and plain files, and every program is one that `sign_app` signs. A new
# helper fails here instead of at Apple, or worse, shipping with the signature it was built with.
reject_unknown_code() {
    find "$1" ! -type f ! -type d >"$stage/odd"
    [ ! -s "$stage/odd" ] || fail "the app holds a link or a special file: $(head -n 1 "$stage/odd")"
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
    reject_unknown_code "$1"
    sign --identifier app.globe-ade.voice --entitlements "$scripts/entitlements/voice.plist" \
        "$1/Contents/MacOS/globe-voice"
    sign --identifier app.globe-ade.snapshots "$1/Contents/MacOS/globe-snapshots"
    sign "$1/$browser"
    sign --entitlements "$scripts/entitlements/globe.plist" "$1"
}

# Checks one piece of signed code: a Developer ID of the expected team and certificate, its
# identifier, the hardened runtime, a secure timestamp, and exactly the expected entitlements.
#   verify_code <path> <identifier> <entitlement keys, as entitlement_keys prints them>
verify_code() {
    # Apple's own requirement for a Developer ID Application certificate, and our team.
    codesign --verify --strict \
        -R="anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$team\"" \
        "$1" >&2 || fail "$1 is not signed with a Developer ID of team $team."
    details=$(codesign --display --verbose=4 "$1" 2>&1) || fail "can't read the signature of $1."
    printf '%s\n' "$details" | grep -q 'flags=.*[(,]runtime[,)]' || fail "$1 lacks the hardened runtime."
    printf '%s\n' "$details" | grep -q '^Timestamp=' || fail "$1 lacks a secure timestamp."
    found=$(printf '%s\n' "$details" | sed -n 's/^TeamIdentifier=//p')
    [ "$found" = "$team" ] || fail "$1 is signed by another team (${found:-none}), not $team."
    found=$(printf '%s\n' "$details" | sed -n 's/^Authority=//p' | head -n 1)
    [ "$found" = "$certificate" ] ||
        fail "$1 is signed by another identity (${found:-none}), not $certificate."
    found=$(printf '%s\n' "$details" | sed -n 's/^Identifier=//p')
    [ "$found" = "$2" ] || fail "$1 has the identifier ${found:-none}, not $2."
    entitlements=$(codesign --display --entitlements - --xml "$1" 2>/dev/null) ||
        fail "can't read the entitlements of $1."
    case $entitlements in
    *get-task-allow*) fail "$1 lets a debugger attach (get-task-allow)." ;;
    esac
    found=$(printf '%s\n' "$entitlements" | entitlement_keys)
    [ "$found" = "$3" ] || fail "$1 has unexpected entitlements: '$found', not '$3'."
}

verify_app() {
    codesign --verify --deep --strict "$1" >&2 || fail "the signature of the app is broken."
    microphone_only=$(entitlement_keys <"$scripts/entitlements/voice.plist")
    verify_code "$1" app.globe-ade.globe "$(entitlement_keys <"$scripts/entitlements/globe.plist")"
    verify_code "$1/Contents/MacOS/globe-voice" app.globe-ade.voice "$microphone_only"
    verify_code "$1/Contents/MacOS/globe-snapshots" app.globe-ade.snapshots ""
    verify_code "$1/$browser" app.globe-ade.globe.browser ""
}

# Fails unless a folder holds only the app.
only_the_app() {
    [ "$(ls -A "$1")" = "$app_name" ] || fail "$2 must hold only $app_name, not: $(ls -A "$1" | tr '\n' ' ')"
}

notarize() {
    ditto -c -k --sequesterRsrc --keepParent "$1" "$stage/submission.zip"
    echo "sign-macos: sent to Apple's notary service, waiting up to 30 minutes for its answer" >&2
    # A failed submission still prints its JSON. An empty answer means it never got that far.
    result=$(notary submit "$stage/submission.zip" --wait --timeout 30m --output-format json) || :
    status=$(printf '%s' "$result" | sed -n 's/.*"status" *: *"\([^"]*\)".*/\1/p')
    id=$(printf '%s' "$result" | sed -n 's/.*"id" *: *"\([^"]*\)".*/\1/p')
    case $status in
    Accepted) ;;
    "")
        fail "the notary service gave no answer${id:+ for submission $id}. Check the network and credentials with: scripts/sign-macos.sh preflight"
        ;;
    "In Progress")
        fail "Apple is still checking submission $id. See how it ends with: xcrun notarytool info $id. Nothing was stapled."
        ;;
    *)
        [ -z "$id" ] || notary log "$id" >&2 || true
        fail "Apple did not accept the app (status: $status${id:+, submission $id}). Its log, if Apple sent one, is above."
        ;;
    esac
    xcrun stapler staple "$1" >&2 || fail "Apple accepted submission $id, but its ticket could not be stapled."
}

cleanup() {
    rm -rf "$stage"
    [ -z "$partial" ] || rm -f "$partial"
}

release() {
    [ "$mode" = developer-id ] || fail "release needs GLOBE_SIGNING=developer-id."
    case $1 in
    *.zip | *.app) ;;
    *) fail "expected an .app or a .zip: $1" ;;
    esac
    [ -e "$1" ] || fail "no such file: $1"
    partial=
    stage=$(mktemp -d)
    trap cleanup EXIT
    # dash and bash don't run the EXIT trap when a signal ends them.
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    mkdir "$stage/app" "$stage/delivered"
    case $1 in
    *.zip)
        ditto -x -k "$1" "$stage/app"
        only_the_app "$stage/app" "$1"
        ;;
    *.app) ditto "$1" "$stage/app/$app_name" ;;
    esac
    app="$stage/app/$app_name"
    [ -d "$app" ] || fail "no $app_name in $1."
    # A run that fails must not leave an older or unsigned archive under the release name, nor
    # half of a new one. The archive is written beside it and renamed over it at the end.
    rm -f "$2"
    mkdir -p "$(dirname "$2")"
    partial=$(mktemp "$(dirname "$2")/.sign-macos.XXXXXX")
    sign_app "$app"
    verify_app "$app"
    notarize "$app"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/release.zip"

    # What people download is the archive, so check what comes out of it.
    ditto -x -k "$stage/release.zip" "$stage/delivered"
    only_the_app "$stage/delivered" "the archive"
    delivered="$stage/delivered/$app_name"
    reject_unknown_code "$delivered"
    verify_app "$delivered"
    xcrun stapler validate "$delivered" >&2 || fail "the archive has no notarization ticket."
    assessed=$(spctl --assess --type execute --verbose=4 "$delivered" 2>&1) ||
        fail "Gatekeeper rejects the app: $assessed"
    printf '%s\n' "$assessed" | grep -qx 'source=Notarized Developer ID' ||
        fail "Gatekeeper does not see a notarized app: $assessed"
    cp "$stage/release.zip" "$partial"
    chmod 644 "$partial"
    mv -f "$partial" "$2"
    partial=
    echo "sign-macos: $2 is signed by $certificate, notarized and stapled" >&2
}

case "${1:-}:$#" in
check:1)
    check
    echo "$mode"
    ;;
preflight:1)
    check
    preflight
    ;;
release:3)
    check
    release "$2" "$3"
    ;;
*)
    echo "usage: $0 check | preflight | release <app|zip> <archive.zip>" >&2
    exit 64
    ;;
esac
