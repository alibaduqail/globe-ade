#!/bin/sh
# Frees disk space in this checkout. Cargo adds to `target` with every build and removes
# nothing, so it reaches 50 GB. This removes what was built of Globe itself and keeps the
# libraries, which take five to ten minutes to build again.
# Pass --dry-run to only see how much it would free.
set -eu
cd "$(dirname "$0")/.."
folder="$(pwd -P)/target"
[ -d "$folder" ] || { echo "Nothing was built here."; exit 0; }
# What runs or is read, by its full path. Linux may have no lsof.
running=$({ [ -d /proc/self ] && readlink /proc/[0-9]*/exe || lsof -d txt -Fn; } 2>/dev/null |
    sed 's/^n//' | grep -F "$folder/" | sort -u) || true
if [ -n "$running" ]; then
    echo "This folder is in use. Quit the Globe or wait for the build that uses it, then try again." >&2
    echo "$running" | head -n 3 >&2
    exit 1
fi
for crate in crates/*/; do
    set -- "$@" -p "$(basename "$crate")"
done
# Cargo cleans one profile at a time, and waits for a build that is running.
for profile in dev release; do
    cargo clean --locked --profile "$profile" "$@"
done
echo "The build folder now takes $(du -sh "$folder" | cut -f1). To remove all of it, run cargo clean."
