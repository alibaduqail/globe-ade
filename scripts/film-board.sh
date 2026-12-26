#!/bin/sh
# Draws the message board off screen and saves pictures of it: scripts/film-board.sh <out-dir>
# A made-up host writes what is on the board. No window opens and no agent runs.
set -eu
[ $# -eq 1 ] || { sed -n '2,3p' "$0" >&2; exit 2; }
mkdir -p "$1"
out=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
FILM_OUT="$out" cargo test --quiet --locked -j4 -p globe --lib shell::board::film -- \
    --ignored --nocapture
