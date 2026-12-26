#!/bin/sh
# Installs globe-server for this user, on Linux. See docs/server.md.
#   curl -fsSL <address of a release>/install-server.sh | sh
# GLOBE_DOWNLOAD names another place to download from. An argument names another
# folder than ~/.local/bin.
set -eu

fail() {
    echo "$1" >&2
    exit 1
}

main() {
    from=${GLOBE_DOWNLOAD:-https://github.com/alibaduqail/globe-ade/releases/latest/download}
    folder=${1:-$HOME/.local/bin}
    [ "$(uname -s)" = Linux ] || fail 'globe-server runs on Linux. For a Mac there is the Globe app.'
    case $(uname -m) in
        x86_64 | amd64) machine=x86_64 ;;
        aarch64 | arm64) machine=aarch64 ;;
        *) fail "There is no globe-server for this kind of processor: $(uname -m)." ;;
    esac
    command -v curl >/dev/null || fail 'This needs curl. Install it first.'
    archive=globe-server-$machine-linux.tar.gz

    mkdir -p "$folder"
    # In the same folder, so that putting the program in place is one step.
    work=$(mktemp -d "$folder/.globe-install.XXXXXX")
    trap 'rm -rf "$work"' EXIT
    trap 'exit 1' HUP INT TERM
    for file in "$archive" "$archive.sha256"; do
        curl -fsSL --retry 2 --connect-timeout 20 -o "$work/$file" "$from/$file" ||
            fail "Couldn't download $from/$file. Nothing was installed."
    done
    # The file has the sum, two spaces and the name.
    wanted=$(cut -d ' ' -f 1 "$work/$archive.sha256")
    if command -v sha256sum >/dev/null; then
        found=$(sha256sum "$work/$archive")
    else
        found=$(shasum -a 256 "$work/$archive")
    fi
    if [ "${#wanted}" -ne 64 ] || [ "${found%% *}" != "$wanted" ]; then
        fail 'The download is damaged: its SHA-256 is not the one of the release. Nothing was installed.'
    fi
    tar -xzf "$work/$archive" -C "$work" globe-server || fail 'The download is damaged. Nothing was installed.'
    chmod 755 "$work/globe-server"
    mv -f "$work/globe-server" "$folder/globe-server"

    echo "globe-server is installed in $folder."
    case :$PATH: in
        *:"$folder":*) echo 'Next: globe-server up' ;;
        *) echo "Next: $folder/globe-server up" ;;
    esac
}

# On the last line, so that a download that is cut off runs nothing.
main "$@"
