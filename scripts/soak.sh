#!/bin/sh
# The long run before a release: ten fake agents take turns through `globe host`
# for as long as you say, and the memory of the host and of the window's side is
# printed along the way. It passes when both processes stayed up.
#   scripts/soak.sh 28800
set -eu
cd "$(dirname "$0")/.."
GLOBE_SOAK_SECONDS="${1:?how many seconds}" cargo test --release --locked -p globe-host \
    --test host ten_agents_for_a_long_time -- --ignored --exact --nocapture
