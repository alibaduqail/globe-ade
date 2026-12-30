#!/bin/sh
# Claude calls this on every session start, including on the owner's Mac.
# CI installs the same packages. A reusable Linux environment can also save a build.
set -eu
case "${1:-}" in
    '') [ "${CLAUDE_CODE_REMOTE:-}" = true ] || exit 0 ;;
    --install|--warm|--image) ;;
    *) echo "Usage: scripts/cloud-setup.sh [--install|--warm|--image]" >&2; exit 2 ;;
esac

cd "$(dirname "$0")/.."
if [ "${1:-}" = --warm ] && [ "$(id -u)" = 0 ]; then
    exec scripts/check-cloud.sh cargo test --locked --no-run
fi
packages="build-essential pkg-config git perl procps python3 time sqlite3 libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype-dev libxcb1-dev"
if [ "${1:-}" = --image ]; then
    packages="$packages ca-certificates rustup"
fi
# shellcheck disable=SC2086 # a list
if ! dpkg -s $packages >/dev/null 2>&1; then
    as_root=
    [ "$(id -u)" = 0 ] || as_root=sudo
    $as_root apt-get update >&2
    # shellcheck disable=SC2086
    $as_root apt-get install -y --no-install-recommends $packages >&2
fi

case "${1:-}" in
    --install) rustup show ;;
    --warm) cargo test --locked --no-run ;;
esac
