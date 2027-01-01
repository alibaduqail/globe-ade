#!/bin/sh
# Runs sign-macos.sh and package.sh against stand-ins for Apple's tools, in a temporary HOME.
# It signs nothing real, reads no keychain and sends nothing.
# SIGN_TEST_SHELL=/bin/dash runs both scripts with that shell, as Ubuntu's /bin/sh would.
set -eu
source=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/home" "$root/tmp" "$root/bin" "$root/repo/scripts" "$root/state"
cp -R "$source/sign-macos.sh" "$source/package.sh" "$source/entitlements" "$root/repo/scripts/"
if [ -n "${SIGN_TEST_SHELL:-}" ]; then
    for script in sign-macos.sh package.sh; do
        sed "1s|.*|#!$SIGN_TEST_SHELL|" "$source/$script" >"$root/repo/scripts/$script"
    done
fi

tool() {
    cat >"$root/bin/$1"
    chmod +x "$root/bin/$1"
}
tool uname <<'FAKE'
#!/bin/sh
case $1 in -m) echo arm64 ;; *) echo Darwin ;; esac
FAKE
tool cargo <<'FAKE'
#!/bin/sh
case $1 in
pkgid) echo "path+file:///x#globe@9.9.9" ;;
about) while [ "$1" != -o ]; do shift; done; echo licenses >"$2" ;;
esac
FAKE
# An archive is a tar file here. ditto's flags don't matter to the script under test.
tool ditto <<'FAKE'
#!/bin/sh
if [ "$1" = -x ]; then
    tar -xf "$3" -C "$4"
    case $4 in *delivered) [ -z "${FAKE_ZIP_EXTRA:-}" ] || echo junk >"$4/__MACOSX" ;; esac
elif [ "$1" = -c ]; then
    while [ $# -gt 2 ]; do shift; done
    tar -cf "$2" -C "$(dirname "$1")" "$(basename "$1")"
else
    cp -R "$1" "$2"
fi
FAKE
tool codesign <<'FAKE'
#!/bin/sh
for last; do :; done
# Where the signature of one item is noted, wherever the app was copied to.
name=$(printf '%s' "${last##*Globe ADE.app}" | tr '/ ' '__')
note="$STATE/signature$name"
case $last in
*globe-voice) id=${FAKE_VOICE_ID:-app.globe-ade.voice} ;;
*globe-snapshots) id=app.globe-ade.snapshots ;;
*"Globe Browser.app") id=app.globe-ade.globe.browser ;;
*) id=app.globe-ade.globe ;;
esac
case " $* " in
*" --sign "*)
    echo "sign $*" | sed "s|$STATE|STATE|g" >>"$STATE/log"
    entitlements=
    while [ $# -gt 1 ]; do
        [ "$1" != --entitlements ] || entitlements=$2
        shift
    done
    if [ -n "$entitlements" ]; then cat "$entitlements" >"$note"; else : >"$note"; fi
    ;;
*" --verify "*)
    case "$* " in *"${FAKE_UNVERIFIED:-never}"*) exit 1 ;; esac
    team=$(printf '%s' "$*" | sed -n 's/.*subject\.OU\] = "\([^"]*\)".*/\1/p')
    [ -z "$team" ] || [ "$team" = "${FAKE_LEAF_TEAM:-TEAM000000}" ]
    ;;
*" --entitlements "*)
    cat "$note" 2>/dev/null || true
    [ -z "${FAKE_DEBUGGABLE:-}" ] || echo get-task-allow
    case $last in
    *globe-snapshots) [ -z "${FAKE_EXTRA_ENTITLEMENT:-}" ] || echo "<key>$FAKE_EXTRA_ENTITLEMENT</key><true/>" ;;
    esac
    ;;
*)
    echo "Identifier=$id" >&2
    echo "CodeDirectory v=20500 flags=0x10000(${FAKE_FLAGS:-runtime}) hashes=1" >&2
    case $last in
    *globe-voice) echo "Authority=${FAKE_VOICE_AUTHORITY:-Developer ID Application: Synthetic (TEAM000000)}" >&2 ;;
    *) echo "Authority=Developer ID Application: Synthetic (TEAM000000)" >&2 ;;
    esac
    echo "Authority=Developer ID Certification Authority" >&2
    echo "Authority=Apple Root CA" >&2
    [ -n "${FAKE_NO_TIMESTAMP:-}" ] || echo "Timestamp=Jan 1, 2027" >&2
    case $last in
    *globe-voice) echo "TeamIdentifier=${FAKE_VOICE_TEAM:-TEAM000000}" >&2 ;;
    *) echo "TeamIdentifier=TEAM000000" >&2 ;;
    esac
    ;;
esac
FAKE
tool xcrun <<'FAKE'
#!/bin/sh
echo "xcrun $*" >>"$STATE/log"
if [ "$1" = --find ]; then
    [ "$2" != "${FAKE_MISSING_TOOL:-none}" ] || exit 1
    echo "/synthetic/$2"
    exit
fi
case "$1 $2" in
"notarytool submit")
    if [ -n "${FAKE_SIGNAL:-}" ]; then
        # Stops the sign-macos.sh that waits for this, as a cancelled CI job would.
        pid=$PPID
        while parent=$(ps -o ppid= -p "$pid" | tr -d ' ') &&
            ps -o args= -p "$parent" | grep -q 'sign-macos.sh release'; do
            pid=$parent
        done
        kill -"$FAKE_SIGNAL" "$pid"
        exit 1
    fi
    status=${FAKE_STATUS:-Accepted}
    [ "$status" = none ] || echo "{\"id\":\"abc\",\"status\":\"$status\"}"
    [ "$status" = Accepted ] || [ "$status" = Invalid ]
    ;;
"notarytool history") [ -z "${FAKE_REFUSED:-}" ] ;;
"stapler validate") [ -z "${FAKE_UNSTAPLED:-}" ] ;;
esac
FAKE
tool security <<'FAKE'
#!/bin/sh
echo "security $*" >>"$STATE/log"
[ "$1" = find-identity ] || exit 1
line="${FAKE_SHA:-0123456789ABCDEF0123456789ABCDEF01234567} \"${FAKE_CERT:-Developer ID Application: Synthetic (TEAM000000)}\""
case " $* " in
*" -v "*)
    if [ -z "${FAKE_EXPIRED:-}" ]; then
        echo "  1) $line"
        [ -z "${FAKE_TWIN:-}" ] ||
            echo "  2) FEDCBA9876543210FEDCBA9876543210FEDCBA98 \"${FAKE_CERT:-Developer ID Application: Synthetic (TEAM000000)}\""
    fi
    echo "     1 valid identities found"
    ;;
*) echo "  1) $line ${FAKE_EXPIRED:+(CSSMERR_TP_CERT_EXPIRED)}" ;;
esac
FAKE
tool plutil <<'FAKE'
#!/bin/sh
[ -z "${FAKE_BAD_PLIST:-}" ]
FAKE
tool spctl <<'FAKE'
#!/bin/sh
echo "accepted" >&2
echo "source=${FAKE_SOURCE:-Notarized Developer ID}" >&2
FAKE

cat >"$root/repo/scripts/bundle.sh" <<'FAKE'
#!/bin/sh
env | grep -E '^GLOBE_(SIGN|NOTARY)' >"$STATE/build-env" || true
echo "$STATE/built/Globe ADE.app"
FAKE
chmod +x "$root/repo/scripts/bundle.sh"

app="$root/state/built/Globe ADE.app"
helper="$app/Contents/Helpers/Globe Browser.app"
make_app() {
    rm -rf "$root/state/built"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$helper/Contents/MacOS"
    for file in "$app/Contents/MacOS/globe" "$app/Contents/MacOS/globe-voice" \
        "$app/Contents/MacOS/globe-snapshots" "$helper/Contents/MacOS/Globe Browser"; do
        printf '\317\372\355\376synthetic' >"$file"
        chmod +x "$file"
    done
    echo license >"$app/Contents/Resources/LICENSE"
}
printf 'synthetic, not a key\n' >"$root/state/key.p8"

# Runs a script with nothing from this shell but the variables given.
run() {
    : >"$root/state/log"
    script=$1
    shift
    (cd "$root/repo" && env -i HOME="$root/home" TMPDIR="$root/tmp" STATE="$root/state" \
        PATH="$root/bin:/usr/bin:/bin" "$@" sh -c "scripts/$script" >"$root/state/out" 2>"$root/state/err")
}
official='GLOBE_SIGNING=developer-id
GLOBE_SIGN_IDENTITY=Developer ID Application: Synthetic (TEAM000000)
GLOBE_NOTARY_KEY_ID=SYNTHETIC
GLOBE_NOTARY_ISSUER=00000000-0000-0000-0000-000000000000'
# Runs with a complete official configuration, then whatever overrides it.
signed() {
    script=$1
    shift
    old=$IFS
    IFS='
'
    # shellcheck disable=SC2086 # One word for each line.
    set -- $official "GLOBE_NOTARY_KEY=$root/state/key.p8" "$@"
    IFS=$old
    run "$script" "$@"
}
die() {
    echo "FAILED: $*" >&2
    cat "$root/state/err" >&2
    exit 1
}
says() {
    grep -q "$1" "$root/state/err" || die "expected the message: $1"
}
archive="$root/repo/target/dist/globe-9.9.9-macos-arm64.zip"
release="sign-macos.sh release '$app' '$archive'"

# Ordinary builds stay ad hoc and call none of Apple's services.
make_app
run package.sh || die "ad hoc package"
[ -f "$archive" ] || die "ad hoc package wrote no archive"
[ ! -s "$root/state/log" ] || die "ad hoc package signed or called xcrun"
[ "$(cat "$root/state/out")" = "$archive" ] || die "package.sh prints more than the path"
run package.sh GLOBE_SIGNING= GLOBE_SIGN_IDENTITY= GLOBE_NOTARY_KEY= || die "empty secrets"

# Partial settings fail before anything is built.
for partial in GLOBE_SIGN_IDENTITY=x GLOBE_NOTARY_PROFILE=x GLOBE_NOTARY_ISSUER=x GLOBE_SIGN_KEYCHAIN=x; do
    rm -f "$root/state/build-env"
    ! run package.sh "$partial" || die "$partial alone passed"
    says 'GLOBE_SIGNING is not developer-id'
    [ ! -f "$root/state/build-env" ] || die "$partial built before failing"
done
! run package.sh GLOBE_SIGNING=yes || die "unknown mode"
! run package.sh GLOBE_SIGNING=developer-id || die "no identity"
says 'GLOBE_SIGN_IDENTITY is missing'
! signed package.sh GLOBE_SIGN_IDENTITY=- || die "ad hoc identity"
says 'Developer ID Application'
for missing in GLOBE_NOTARY_KEY GLOBE_NOTARY_KEY_ID GLOBE_NOTARY_ISSUER; do
    ! signed package.sh "$missing=" || die "no $missing"
    says "$missing is missing"
done
! signed package.sh GLOBE_NOTARY_KEY="$root/state/absent.p8" || die "absent key file"
! signed package.sh GLOBE_NOTARY_PROFILE=x || die "two kinds of credentials"
says 'not both'
! run package.sh GLOBE_SIGNING=developer-id "GLOBE_SIGN_IDENTITY=Developer ID Application: S" || die "no credentials"
says 'notary credentials are missing'

# The identity must be one valid Developer ID Application certificate of the right team,
# found before anything is built.
identity_refused() {
    rm -f "$root/state/build-env"
    ! signed package.sh "$@" || die "$* passed"
    [ ! -f "$root/state/build-env" ] || die "$* built before failing"
}
identity_refused FAKE_CERT='Developer ID Application: Someone Else (OTHER00000)'
says "no valid signing identity"
identity_refused FAKE_EXPIRED=1
says 'CSSMERR_TP_CERT_EXPIRED'
identity_refused FAKE_TWIN=1
says 'several certificates match'
identity_refused GLOBE_TEAM_ID=OTHER00000
says 'belongs to team TEAM000000, but GLOBE_TEAM_ID is OTHER00000'
identity_refused GLOBE_TEAM_ID=lower
says 'ten letters and digits'
identity_refused GLOBE_SIGN_IDENTITY=0123456789abcdef0123456789abcdef01234567 \
    FAKE_CERT='Apple Development: Synthetic (TEAM000000)'
says 'is not a Developer ID Application certificate'
identity_refused GLOBE_SIGN_IDENTITY=0123456789ABCDEF0123456789ABCDEF01234567 FAKE_CERT='Developer ID Application: Synthetic'
says 'Set GLOBE_TEAM_ID'
identity_refused FAKE_MISSING_TOOL=notarytool
says "xcrun can't find notarytool"
identity_refused FAKE_BAD_PLIST=1
says 'not a valid property list'
identity_refused GLOBE_SIGN_KEYCHAIN="$root/state/absent.keychain-db"
says 'GLOBE_SIGN_KEYCHAIN is not a file'

# preflight checks the credentials with Apple's notary service, and sends no app.
signed "sign-macos.sh preflight" || die "preflight"
grep -q '^team: TEAM000000$' "$root/state/out" || die "preflight names no team"
grep -q 'notarytool history' "$root/state/log" || die "preflight asked no history"
! grep -q 'notarytool submit\|^sign ' "$root/state/log" || die "preflight signed or sent"
! signed "sign-macos.sh preflight" FAKE_REFUSED=1 || die "preflight with refused credentials"
says 'refused the credentials'
run "sign-macos.sh preflight" || die "ad hoc preflight"
grep -q 'need no Apple account' "$root/state/out" || die "ad hoc preflight"

# The official path: inside out, notarized, stapled, and the build sees no settings.
signed package.sh || die "official package"
[ -f "$archive" ] || die "no official archive"
[ "$(cat "$root/state/out")" = "$archive" ] || die "package.sh prints more than the path"
[ ! -s "$root/state/build-env" ] || die "the build saw signing settings"
order=$(grep '^sign ' "$root/state/log" | sed 's|.*/Globe ADE\.app||' | tr '\n' ' ')
[ "$order" = "/Contents/MacOS/globe-voice /Contents/MacOS/globe-snapshots /Contents/Helpers/Globe Browser.app  " ] ||
    die "signing order: $order"
[ "$(grep -c -- '--options runtime --timestamp' "$root/state/log")" = 4 ] || die "runtime or timestamp"
# The certificate that was checked, not whichever one a name also matches.
[ "$(grep -c -- '--sign 0123456789ABCDEF0123456789ABCDEF01234567' "$root/state/log")" = 4 ] ||
    die "signed by name instead of the SHA-1"
! grep -q -- --deep "$root/state/log" || die "signed with --deep"
[ "$(grep -c -- '--entitlements' "$root/state/log")" = 2 ] || die "entitlements"
grep -q 'notarytool submit .*--key ' "$root/state/log" || die "no API key"
grep -q 'stapler staple' "$root/state/log" || die "not stapled"
[ -z "$(ls -A "$root/tmp")" ] || die "left temporary files: $(ls -A "$root/tmp")"
[ "$(ls -A "$root/repo/target/dist")" = "$(basename "$archive")" ] || die "left files beside the archive"

# CI signs the archive of the build job, over the same name.
make_app
run package.sh || die "ad hoc package"
signed "sign-macos.sh release '$archive' '$archive'" || die "sign an archive in place"
[ -f "$archive" ] || die "no archive after signing in place"

: >"$root/state/release.keychain-db"
signed "$release" GLOBE_NOTARY_KEY= GLOBE_NOTARY_KEY_ID= GLOBE_NOTARY_ISSUER= GLOBE_NOTARY_PROFILE=p \
    GLOBE_SIGN_KEYCHAIN="$root/state/release.keychain-db" || die "keychain profile"
grep -q "notarytool submit .*--keychain-profile p --keychain $root/state/release.keychain-db" "$root/state/log" ||
    die "profile"
grep -q "security find-identity -v -p codesigning $root/state/release.keychain-db" "$root/state/log" ||
    die "looked for the identity outside the keychain"
signed "$release" GLOBE_SIGN_IDENTITY=0123456789abcdef0123456789abcdef01234567 GLOBE_TEAM_ID=TEAM000000 ||
    die "identity by SHA-1"

# Each failure leaves no archive, not even an older one, and no temporary files.
refused() {
    echo older >"$archive"
    ! signed "$release" "$1" || die "$1 passed"
    says "$2"
    [ ! -e "$archive" ] || die "$1 left an archive"
    [ -z "$(ls -A "$root/tmp")" ] || die "$1 left temporary files"
    [ -z "$(ls -A "$root/repo/target/dist")" ] || die "$1 left files beside the archive"
}
make_app
refused FAKE_STATUS=Invalid 'did not accept'
grep -q 'notarytool log abc' "$root/state/log" || die "no notary log"
refused FAKE_STATUS=Crashed 'did not accept'
refused 'FAKE_STATUS=In Progress' 'xcrun notarytool info abc'
! grep -q 'notarytool log\|stapler staple' "$root/state/log" || die "acted on an unfinished submission"
refused FAKE_STATUS=none 'gave no answer'
refused FAKE_UNVERIFIED=globe-snapshots 'not signed with a Developer ID'
refused FAKE_UNVERIFIED=--deep 'signature of the app is broken'
refused FAKE_LEAF_TEAM=OTHER00000 'not signed with a Developer ID of team TEAM000000'
refused FAKE_FLAGS=adhoc 'hardened runtime'
refused FAKE_NO_TIMESTAMP=1 'secure timestamp'
refused FAKE_VOICE_TEAM=OTHER 'another team'
refused 'FAKE_VOICE_AUTHORITY=Developer ID Application: Synthetic Old (TEAM000000)' 'another identity'
refused FAKE_VOICE_ID=app.globe-ade.globe 'identifier app.globe-ade.globe, not app.globe-ade.voice'
refused FAKE_DEBUGGABLE=1 'get-task-allow'
refused FAKE_EXTRA_ENTITLEMENT=com.apple.security.cs.disable-library-validation 'unexpected entitlements'
refused FAKE_UNSTAPLED=1 'no notarization ticket'
refused 'FAKE_SOURCE=Developer ID' 'Gatekeeper'
refused FAKE_ZIP_EXTRA=1 'the archive must hold only'

# A cancelled run removes what it made. dash skips the EXIT trap when a signal ends it.
for signal in TERM INT; do
    echo older >"$archive"
    old=$IFS
    IFS='
'
    # shellcheck disable=SC2086 # One word for each line.
    ! (cd "$root/repo" && env -i HOME="$root/home" TMPDIR="$root/tmp" STATE="$root/state" \
        PATH="$root/bin:/usr/bin:/bin" $official "GLOBE_NOTARY_KEY=$root/state/key.p8" \
        FAKE_SIGNAL=$signal scripts/sign-macos.sh release "$app" "$archive" \
        >"$root/state/out" 2>"$root/state/err") || die "$signal: passed"
    IFS=$old
    [ ! -e "$archive" ] || die "$signal: left an archive"
    [ -z "$(ls -A "$root/tmp")" ] || die "$signal: left temporary files"
    [ -z "$(ls -A "$root/repo/target/dist")" ] || die "$signal: left files beside the archive"
done

# A helper nobody listed is refused before anything is signed.
printf '\317\372\355\376' >"$app/Contents/Resources/extra.dylib"
refused FAKE_OK=1 'unknown program'
! grep -q '^sign ' "$root/state/log" || die "signed an app with an unknown program"
make_app
printf '#!/bin/sh\n' >"$app/Contents/MacOS/tool"
chmod +x "$app/Contents/MacOS/tool"
refused FAKE_OK=1 'unknown executable'
make_app
ln -s globe "$app/Contents/MacOS/link"
refused FAKE_OK=1 'link or a special file'
make_app
rm "$app/Contents/MacOS/globe-voice"
refused FAKE_OK=1 'has no Contents/MacOS/globe-voice'

# An ad hoc archive is checked after it is unpacked too, and a broken one is not left.
make_app
echo older >"$archive"
! run package.sh FAKE_UNVERIFIED=--deep || die "broken ad hoc archive passed"
says 'the ad hoc archive'
[ ! -e "$archive" ] || die "broken ad hoc archive left"

echo "sign-macos: all checks passed"
