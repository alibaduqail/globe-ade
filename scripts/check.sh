#!/bin/sh
# Every check a change must pass. CI runs this same script.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
# One run names every test that fails, not only those of the first crate.
cargo test --locked --no-fail-fast
