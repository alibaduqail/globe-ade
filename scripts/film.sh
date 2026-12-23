#!/bin/sh
# Draws a scripted turn off screen and saves pictures of it: scripts/film.sh <out-dir> [ms,ms,…]
# FILM_GRAIN=0..100, FILM_THEME=<space number>, FILM_WIDTH, FILM_HEIGHT and FILM_STILL=true (Reduce
# Motion) change the scene. FILM_TEXT=<absolute path> takes the first reply from a Markdown file.
# Without times it saves a picture for every 250 ms.
set -eu
[ $# -ge 1 ] || { sed -n '2,5p' "$0" >&2; exit 2; }
mkdir -p "$1"
out=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."
FILM_OUT="$out" FILM_AT="${2:-}" cargo test --quiet --locked -p globe --lib live::film::film -- \
    --ignored --nocapture
