#!/bin/sh
# Runs sign-macos.sh and package.sh against stand-ins for Apple's tools, in a temporary HOME.
# It signs nothing real, reads no keychain and sends nothing.
set -eu
source=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/home" "$root/tmp" "$root/bin" "$root/repo/scripts" "$root/state"
cp -R "$source/sign-macos.sh" "$source/package.sh" "$source/entitlements" "$root/repo/scripts/"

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
    ;;
*" --entitlements "*)
    cat "$note" 2>/dev/null || true
    [ -z "${FAKE_DEBUGGABLE:-}" ] || echo get-task-allow
    ;;
*)
    echo "CodeDirectory v=20500 flags=0x10000(${FAKE_FLAGS:-runtime}) hashes=1" >&2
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
case "$1 $2" in
"notarytool submit")
    echo "{\"id\":\"abc\",\"status\":\"${FAKE_STATUS:-Accepted}\"}"
    [ "${FAKE_STATUS:-Accepted}" != Crashed ]
    ;;
"stapler validate") [ -z "${FAKE_UNSTAPLED:-}" ] ;;
esac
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

# The official path: inside out, notarized, stapled, and the build sees no settings.
signed package.sh || die "official package"
[ -f "$archive" ] || die "no official archive"
[ "$(cat "$root/state/out")" = "$archive" ] || die "package.sh prints more than the path"
[ ! -s "$root/state/build-env" ] || die "the build saw signing settings"
order=$(grep '^sign ' "$root/state/log" | sed 's|.*/Globe ADE\.app||' | tr '\n' ' ')
[ "$order" = "/Contents/MacOS/globe-voice /Contents/MacOS/globe-snapshots /Contents/Helpers/Globe Browser.app  " ] ||
    die "signing order: $order"
[ "$(grep -c -- '--options runtime --timestamp' "$root/state/log")" = 4 ] || die "runtime or timestamp"
! grep -q -- --deep "$root/state/log" || die "signed with --deep"
[ "$(grep -c -- '--entitlements' "$root/state/log")" = 2 ] || die "entitlements"
grep -q 'notarytool submit .*--key ' "$root/state/log" || die "no API key"
grep -q 'stapler staple' "$root/state/log" || die "not stapled"

# CI signs the archive of the build job, over the same name.
make_app
run package.sh || die "ad hoc package"
signed "sign-macos.sh release '$archive' '$archive'" || die "sign an archive in place"
[ -f "$archive" ] || die "no archive after signing in place"

signed "$release" GLOBE_NOTARY_KEY= GLOBE_NOTARY_KEY_ID= GLOBE_NOTARY_ISSUER= GLOBE_NOTARY_PROFILE=p \
    GLOBE_SIGN_KEYCHAIN=/synthetic || die "keychain profile"
grep -q 'notarytool submit .*--keychain-profile p --keychain /synthetic' "$root/state/log" || die "profile"

# Each failure leaves no archive, not even an older one.
refused() {
    echo older >"$archive"
    ! signed "$release" "$1" || die "$1 passed"
    says "$2"
    [ ! -e "$archive" ] || die "$1 left an archive"
}
make_app
refused FAKE_STATUS=Invalid 'did not accept'
grep -q 'notarytool log abc' "$root/state/log" || die "no notary log"
refused FAKE_STATUS=Crashed 'did not accept'
refused FAKE_UNVERIFIED=globe-snapshots 'not signed with a Developer ID'
refused FAKE_UNVERIFIED=--deep 'signature of the app is broken'
refused FAKE_FLAGS=adhoc 'hardened runtime'
refused FAKE_NO_TIMESTAMP=1 'secure timestamp'
refused FAKE_VOICE_TEAM=OTHER 'another team'
refused FAKE_DEBUGGABLE=1 'get-task-allow'
refused FAKE_UNSTAPLED=1 'no notarization ticket'
refused 'FAKE_SOURCE=Developer ID' 'Gatekeeper'

# A helper nobody listed is refused before anything is signed.
printf '\317\372\355\376' >"$app/Contents/Resources/extra.dylib"
refused FAKE_OK=1 'unknown program'
[ ! -s "$root/state/log" ] || die "signed an app with an unknown program"
make_app
printf '#!/bin/sh\n' >"$app/Contents/MacOS/tool"
chmod +x "$app/Contents/MacOS/tool"
refused FAKE_OK=1 'unknown executable'
make_app
rm "$app/Contents/MacOS/globe-voice"
refused FAKE_OK=1 'has no Contents/MacOS/globe-voice'

echo "sign-macos: all checks passed"
