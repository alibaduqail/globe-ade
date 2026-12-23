#!/bin/sh
# Every check a change must pass. CI runs this same script.
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
