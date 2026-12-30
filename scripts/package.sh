#!/bin/sh
# Builds the archive that people download, for the system this runs on, and prints its path.
# Needs cargo-about, which collects the license of every library in the program.
set -eu
cd "$(dirname "$0")/.."
version=$(cargo pkgid --locked -p globe | sed 's/.*[#@]//')
target=${CARGO_TARGET_DIR:-"$PWD/target"}
out="$target/dist"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
licenses="$stage/THIRD_PARTY_LICENSES.txt"
cargo about generate --locked --fail -m crates/globe/Cargo.toml -o "$licenses" about.hbs >&2
case $(uname -s) in
Darwin)
    archive="$out/globe-$version-macos-$(uname -m).zip"
    app=$(PROFILE=release LICENSES="$licenses" scripts/bundle.sh)
    codesign --verify --strict "$app"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$archive"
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
