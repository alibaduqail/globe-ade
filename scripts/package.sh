#!/bin/sh
# Builds the archive that people download, for the system this runs on, and prints its path.
# Needs cargo-about, which collects the license of every library in the program.
# On a Mac, GLOBE_SIGNING=developer-id signs and notarizes it. See docs/macos-release.md.
set -eu
cd "$(dirname "$0")/.."
# Wrong settings fail here, before the long build.
[ "$(uname -s)" != Darwin ] || signing=$(scripts/sign-macos.sh check)
version=$(cargo pkgid --locked -p globe | sed 's/.*[#@]//')
target=${CARGO_TARGET_DIR:-"$PWD/target"}
out="$target/dist"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
# dash and bash don't run the EXIT trap when a signal ends them.
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
licenses="$stage/THIRD_PARTY_LICENSES.txt"
cargo about generate --locked --fail -m crates/globe/Cargo.toml -o "$licenses" about.hbs >&2
case $(uname -s) in
Darwin)
    archive="$out/globe-$version-macos-$(uname -m).zip"
    # The build runs the code of other people's libraries, so it gets no signing settings.
    app=$(
        unset GLOBE_SIGNING GLOBE_SIGN_IDENTITY GLOBE_SIGN_KEYCHAIN GLOBE_NOTARY_PROFILE \
            GLOBE_NOTARY_KEY GLOBE_NOTARY_KEY_ID GLOBE_NOTARY_ISSUER
        PROFILE=release LICENSES="$licenses" scripts/bundle.sh
    )
    codesign --verify --strict "$app"
    if [ "$signing" = developer-id ]; then
        scripts/sign-macos.sh release "$app" "$archive" >&2
    else
        rm -f "$archive"
        ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/archive.zip"
        # What people download is the archive, so check what comes out of it.
        mkdir "$stage/delivered"
        ditto -x -k "$stage/archive.zip" "$stage/delivered"
        codesign --verify --deep --strict "$stage/delivered/Globe ADE.app" || {
            echo "package: the signature in the ad hoc archive is broken." >&2
            exit 1
        }
        mv "$stage/archive.zip" "$archive"
    fi
    ;;
Linux)
    name="globe-$version-linux-$(uname -m)"
    archive="$out/$name.tar.xz"
    cargo build --release --locked -p globe >&2
    mkdir "$stage/$name"
    cp "$target/release/globe" LICENSE LICENSE-T3 "$licenses" assets/fonts/NotoSans-OFL.txt assets/linux/* "$stage/$name/"
    cp crates/globe/src/collaboration/icons/LICENSE-LUCIDE "$stage/$name/"
    cp assets/providers/LICENSE "$stage/$name/LICENSE-provider-artwork"
    cp assets/icons/deep-jade.png "$stage/$name/app.globe-ade.globe.png"
    # The program keeps the names of its functions, because `crash.log` is no use without
    # them. They take 1 MB of this archive. With gzip it would be 8 MB larger.
    XZ_OPT=-9e tar -C "$stage" -cJf "$archive" "$name"
    ;;
*)
    echo "Globe runs on macOS and Linux." >&2
    exit 1
    ;;
esac
echo "$archive"
