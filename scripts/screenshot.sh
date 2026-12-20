#!/bin/sh
# Builds the app, launches it, saves a picture of its window, and quits the copy it started.
# Needs Screen Recording permission for the terminal that runs it.
# The window appears on screen for about two seconds.
set -eu

out=${1:?usage: scripts/screenshot.sh <out.png>}
root=$(cd "$(dirname "$0")/.." && pwd)

cargo build --quiet --manifest-path "$root/Cargo.toml"

"$root/target/debug/globe" &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT

window=$(swift "$root/scripts/window-id.swift" "$pid")
sleep 1
mkdir -p "$(dirname "$out")"
screencapture -x -o -l "$window" "$out"
echo "$out"
