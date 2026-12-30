#!/bin/sh
# Every check a change must pass. CI runs this same script.
set -eu
cd "$(dirname "$0")/.."
if [ "$(id -u)" = 0 ]; then
    echo "Globe's permission tests need a regular user. On a cloud VM run scripts/check-cloud.sh." >&2
    exit 2
fi
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
# One run names every test that fails, not only those of the first crate.
cargo test --locked --no-fail-fast
# The desktop's tests again, over a link to an engine, as the app runs them with
# the host. The phone tests run phone access in the window's own process, the
# host tests make their own host and link, and one test makes its engine's side
# by hand.
GLOBE_TEST_LINKED=1 cargo test --locked -p globe --lib -- --skip a_thread_another_client --skip phone \
    --skip shell::host
