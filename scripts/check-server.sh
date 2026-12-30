#!/bin/sh
# Checks a globe-server that was built for other Linux machines: it needs
# nothing that a machine may not have, and it starts.
#   scripts/check-server.sh target/x86_64-unknown-linux-musl/server/globe-server
set -eu
program=$1
if readelf --program-headers --dynamic "$program" | grep -E 'INTERP|NEEDED'; then
    echo "$program is not static." >&2
    exit 1
fi
"$program" --version
