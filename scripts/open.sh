#!/bin/sh
# Opens this checkout's Globe for the owner to try, and leaves it open.
# macOS starts it, so it outlives the shell and the agent turn that ran this.
# Bundles the build that `cargo run` starts. Set PROFILE=release for the shipped one.
set -eu
cd "$(dirname "$0")/.."
# The process that runs the agents has the same name, and may go on without a window.
windows() {
    for pid in $(pgrep -x globe); do
        case $(ps -o command= -p "$pid") in
        */globe\ host\ *) ;;
        *) echo "$pid" ;;
        esac
    done
}
running=$(windows)
if [ -n "$running" ]; then
    echo "Globe is already open. Two copies would save over the same threads." >&2
    ps -o pid=,comm= -p "$(echo "$running" | paste -sd, -)" >&2
    echo "Ask the owner to quit it with Command-Q, which saves their drafts, then run this again." >&2
    exit 1
fi
app="$PWD/$(PROFILE="${PROFILE:-dev}" scripts/bundle.sh | tail -n 1)"
# `open` hands its variables to the app, and an agent's session variables would
# reach the agents that Globe starts. Pass only what the Dock would.
env -i HOME="$HOME" USER="$USER" LOGNAME="$USER" SHELL="${SHELL:-/bin/zsh}" TMPDIR="${TMPDIR:-/tmp}" \
    PATH=/usr/bin:/bin:/usr/sbin:/sbin /usr/bin/open -n "$app"
pid=
for _ in 1 2 3 4 5 6 7 8 9 10; do
    pid=$(windows | head -n 1)
    [ -z "$pid" ] || break
    sleep 0.5
done
[ -n "$pid" ] || { echo "Globe did not start." >&2; exit 1; }
swift scripts/window-id.swift "$pid" >/dev/null
# A crash on launch shows a window first.
sleep 2
kill -0 "$pid" 2>/dev/null || { echo "Globe opened, then quit." >&2; exit 1; }
# Another app can take the front while the build runs.
open "$app"
changes=$([ -z "$(git status --porcelain)" ] || echo ", with uncommitted changes")
echo "Globe is open from $(git branch --show-current) at $(git rev-parse --short HEAD)$changes. Process $pid."
