#!/bin/sh
# Prints the cost of startup, streaming, the waiting globe, saving, frames and the project graph.
# Tests run one at a time so they don't compete. Pass a test name to run only that one.
# PROFILE=dev measures the build that `cargo run` starts. The default is release.
set -eu
cd "$(dirname "$0")/.."
cargo test --quiet --profile "${PROFILE:-release}" --locked -p globe --lib "shell::perf::${1:-}" -- \
    --ignored --nocapture --test-threads=1 2>&1 | grep -oE 'PERF.*|.*panicked.*|error.*|test result.*'
