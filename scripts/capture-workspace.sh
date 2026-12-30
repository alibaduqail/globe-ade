#!/bin/sh
# Draw Globe's linked workspace at two sizes. macOS only.
set -eu
[ "$(uname -s)" = Darwin ] || { echo "Workspace capture requires macOS." >&2; exit 1; }
[ "$#" -le 1 ] || { echo "usage: $0 [output-directory]" >&2; exit 2; }
out=${1:-.verify/globe/workspace}
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$(dirname "$0")/.."

# Only the test runs in the empty home. Cargo retains its normal toolchain,
# cache, target directory and build queue. Keep socket paths short on macOS.
home=$(mktemp -d /tmp/globe-capture.XXXXXXXX)
trap 'rm -rf "$home"' EXIT
runner="env -i HOME=$home TMPDIR=$home PATH=/usr/bin:/bin:/usr/sbin:/sbin GIT_CONFIG_NOSYSTEM=1 GLOBE_CAPTURE_DIR=$home"
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="$runner"
export CARGO_TARGET_X86_64_APPLE_DARWIN_RUNNER="$runner"
status=0
cargo test --locked -p globe --lib shell::tests::captures::workspace::workspace_windows -- \
    --exact --ignored --test-threads=1 --nocapture || status=$?
set -- "$home"/*.png
if [ "$status" -ne 0 ]; then
    if [ -f "$1" ]; then
        failed=$(mktemp -d "$out/failed.XXXXXXXX")
        mv "$@" "$failed/"
        printf 'Saved partial captures in %s\n' "$failed" >&2
    fi
    exit "$status"
fi
[ -f "$1" ] || { echo "The workspace test produced no captures." >&2; exit 1; }
mv "$@" "$out/"
printf 'Saved workspace captures in %s\n' "$out"
