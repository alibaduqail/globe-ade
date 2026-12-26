#!/bin/sh
# Times the real app from start to first frame, on generated threads in a private home folder.
# A window shows on screen for under a second per run. Pass the number of runs, 3 by default.
# PROFILE=dev measures the build that `cargo run` starts. The default is release.
set -eu
cd "$(dirname "$0")/.."
profile=${PROFILE:-release}
folder=$([ "$profile" = dev ] && echo debug || echo "$profile")
cargo build --quiet --locked --profile "$profile" -p globe
home=$(mktemp -d)
data="$home/Library/Application Support/Globe ADE"
# A run can quit before it has reached its host, which then stays for ten minutes.
trap 'pkill -f "globe host $home/" || true; rm -rf "$(readlink "$data")" "$home"' EXIT
GLOBE_PERF_HOME="$home" cargo test --quiet --locked --release -p globe --lib \
    shell::perf::write_launch_store -- --ignored >/dev/null
i=0
while [ "$i" -lt "${1:-3}" ]; do
    HOME="$home" GLOBE_PERF_LAUNCH=1 perl -e 'alarm 6; exec @ARGV' "target/$folder/globe" | tr '\n' ' '
    echo
    i=$((i + 1))
done
