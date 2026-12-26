#!/bin/sh
# Stands in for `tailscale` in tests. It keeps its serve config beside itself,
# as the real one keeps its own, and files there change what it does:
#   status.json    what `status --json` prints
#   hangs          no command ever answers
#   fail           every command fails with this on stderr
#   fail-once      as `fail`, for the next command only
#   serve-fails    `serve` fails with this on stderr, and changes nothing
#   serve-ignored  `serve` changes nothing and reports success
set -eu
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
[ ! -f "$dir/hangs" ] || exec sleep 60
if [ -f "$dir/fail-once" ]; then
    cat "$dir/fail-once" >&2
    rm "$dir/fail-once"
    exit 1
fi
if [ -f "$dir/fail" ]; then
    cat "$dir/fail" >&2
    exit 1
fi
case "$*" in
'status --json')
    cat "$dir/status.json"
    ;;
'serve status --json')
    if [ -f "$dir/serve.json" ]; then cat "$dir/serve.json"; else echo '{}'; fi
    ;;
serve\ *)
    if [ -f "$dir/serve-fails" ]; then
        cat "$dir/serve-fails" >&2
        exit 1
    fi
    [ ! -f "$dir/serve-ignored" ] || exit 0
    case "$*" in
    'serve --bg --https='*)
        port=${3#--https=}
        printf '{"TCP":{"%s":{"HTTPS":true}},"Web":{"studio.tail-net.ts.net:%s":{"Handlers":{"/":{"Proxy":"%s"}}}}}\n' \
            "$port" "$port" "$4" > "$dir/serve.json"
        ;;
    *' --set-path=/ off')
        echo '{}' > "$dir/serve.json"
        ;;
    *)
        echo "unexpected: $*" >&2
        exit 1
        ;;
    esac
    ;;
*)
    echo "unexpected: $*" >&2
    exit 1
    ;;
esac
