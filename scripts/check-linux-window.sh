#!/usr/bin/env bash
# Exercise the real window binary built by the integration suite. Only ever
# capture a private X display containing this disposable project.
set -euo pipefail
cd "$(dirname "$0")/.."
binary="${CARGO_TARGET_DIR:-$PWD/target}/debug/globe"
[[ $(uname -s) == Linux && -x $binary ]] || { echo "Build Globe on Linux first." >&2; exit 1; }
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
mkdir -p "$home/Northwind" "$home/.config/Globe ADE" target/test-windows
git -C "$home/Northwind" init --quiet -b main
git -C "$home/Northwind" -c user.name=Fixture -c user.email=test@example.invalid \
    -c core.hooksPath=/dev/null -c commit.gpgSign=false commit --allow-empty --quiet -m "Initial state"
jq -n --arg root "$home/Northwind" \
    '{projects:[{root:$root,theme:{top:"Lagoon",bottom:"Slate",grain:15},instructions:false}],
      notify:false,stay_awake:false}' > "$home/.config/Globe ADE/spaces.json"
env -i PATH=/usr/bin:/bin HOME="$home" XDG_CONFIG_HOME="$home/.config" \
    XDG_RUNTIME_DIR="$home" LANG=C.UTF-8 GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
    timeout -k 5s 90s xvfb-run -a -s "-screen 0 1440x900x24 -nolisten tcp" \
    dbus-run-session -- bash -eu -s -- "$binary" "$PWD/target/test-windows" <<'SESSION'
openbox --sm-disable &
wm=$!
trap 'kill "${pid:-$wm}" "$wm" 2>/dev/null || true' EXIT
until xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'; do
    kill -0 "$wm"
    sleep 0.1
done
"$1" &
pid=$!
window=$(xdotool search --sync --onlyvisible --pid "$pid" | head -1)
xdotool windowactivate --sync "$window"
for width in 1210 680; do
    xdotool windowsize "$window" "$width" 660
    # Wait for the window manager, then a full repaint on the software GPU.
    until xdotool getwindowgeometry --shell "$window" | grep -qx "WIDTH=$width"; do
        kill -0 "$pid"
        sleep 0.1
    done
    sleep 2
    kill -0 "$pid"
    xprop -id "$window" _NET_FRAME_EXTENTS
    import -window root "$2/globe-$width.png"
done
kill -TERM "$pid"
wait "$pid" || true
unset pid
SESSION
