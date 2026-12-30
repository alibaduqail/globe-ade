#!/bin/sh
# Only the process whose lifetime the test controls owns the foreground config.
set -eu
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
case "$*" in
    "status --json") cat "$dir/status" ;;
    "serve status --json")
        if [ -s "$dir/pid" ] && kill -0 "$(cat "$dir/pid")" 2>/dev/null; then
            cat "$dir/active"
        else
            cat "$dir/before"
        fi ;;
    "serve --https=8790 http://127.0.0.1:4000")
        if [ -f "$dir/denied" ]; then
            echo "access denied: serve config denied" >&2
            exit 1
        fi
        echo $$ > "$dir/pid"
        echo "ready"
        exec sleep 30 ;;
    *) exit 2 ;;
esac
