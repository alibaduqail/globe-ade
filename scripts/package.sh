#!/bin/sh
# Builds the archive that people download, for the system this runs on, and prints its path.
# Needs cargo-about, which collects the license of every library in the program.
set -eu
cd "$(dirname "$0")/.."
version=$(cargo pkgid --locked -p globe | sed 's/.*[#@]//')
out=target/dist
rm -rf "${out:?}"
mkdir -p "$out"
licenses="$out/THIRD_PARTY_LICENSES.txt"
cargo about generate --locked --fail -m crates/globe/Cargo.toml -o "$licenses" about.hbs >&2
case $(uname -s) in
Darwin)
    archive="$out/globe-$version-macos-$(uname -m).zip"
    app=$(LICENSES="$licenses" scripts/bundle.sh | tail -n 1)
    codesign --verify --strict "$app"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$archive"
    ;;
Linux)
    name="globe-$version-linux-$(uname -m)"
    archive="$out/$name.tar.gz"
    cargo build --release --locked -p globe >&2
    mkdir "$out/$name"
    cp target/release/globe LICENSE "$licenses" "$out/$name/"
    tar -C "$out" -czf "$archive" "$name"
    ;;
*)
    echo "Globe runs on macOS and Linux." >&2
    exit 1
    ;;
esac
echo "$archive"
