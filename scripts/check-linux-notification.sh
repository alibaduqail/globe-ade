#!/usr/bin/env bash
# On Ubuntu install dbus-daemon dbus-bin dunst libglib2.0-bin xvfb xauth jq.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $(uname -s) != Linux ]]; then
    echo "The notification check needs Linux." >&2
    exit 1
fi

# Build outside the temporary home so Cargo can use its usual toolchain and cache.
test_binary=$(
    timeout -k 5s 10m cargo test --locked --workspace --lib --no-run --message-format=json-render-diagnostics |
        jq -rs 'map(select(.reason == "compiler-artifact" and .target.name == "globe_host" and .executable)) | if length == 1 then .[0].executable else error("Missing or ambiguous host test binary") end'
)
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
env -i PATH="$PATH" HOME="$home" XDG_RUNTIME_DIR="$home" LANG=C.UTF-8 \
    timeout -k 2s 30s xvfb-run -a dbus-run-session -- bash -eu -s -- "$test_binary" <<'SESSION'
printf '[urgency_normal]\ntimeout = 0\n' > "$HOME/dunstrc"
dunst -config "$HOME/dunstrc" &
daemon=$!
stdbuf -oL dbus-monitor --session "type='method_call',member='AddMatch'" > "$HOME/matches" &
monitor=$!
trap 'kill "$daemon" "$monitor" ${probe:+"$probe"} 2>/dev/null || true' EXIT
gdbus wait --session --timeout 5 org.freedesktop.Notifications
# The daemon can finish registering before the monitor starts. Send a
# distinct subscription until the monitor sees one on this private bus.
until grep -q 'ProbeReady' "$HOME/matches"; do
    kill -0 "$monitor"
    dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus.AddMatch "string:type='signal',member='ProbeReady'" >/dev/null
    sleep 0.05
done

GLOBE_TEST_NOTIFICATION_BUS="$DBUS_SESSION_BUS_ADDRESS" \
    "$1" --ignored --exact notify::default_action_routes_the_thread_once &
probe=$!

# notify-rust subscribes to actions after dunst has accepted the notification.
until grep -q 'ActionInvoked' "$HOME/matches" && [[ $(dunstctl count displayed) == 1 ]]; do
    kill -0 "$probe"
    sleep 0.05
done
kill -0 "$probe"
dunstctl action
wait "$probe"
SESSION
