#!/bin/sh
# Run on the cloud machine. Cache Cargo and Rustup per checkout in the user's home.
set -eu
cd "$(dirname "$0")/.."
cache=$(pwd -P | cksum | cut -d' ' -f1)
image="globe-checks:$cache"
network=default
set -- "$image" "$@"

# Claude's package proxy listens on the VM's loopback address. Only its public
# CA bundle goes into the container, never the agent's home or credentials.
if [ "${CLAUDE_CODE_REMOTE:-}" = true ]; then
    network=host
    folder=$(mktemp -d)
    trap 'rm -f "$folder/ca.crt"; rmdir "$folder"' EXIT
    cp "${SSL_CERT_FILE:-$HOME/.ccr/ca-bundle.crt}" "$folder/ca.crt"
    chmod 644 "$folder/ca.crt"
    set -- --network host -e HTTPS_PROXY -e NO_PROXY \
        -v "$folder/ca.crt:/cloud-ca.crt:ro" \
        -e SSL_CERT_FILE=/cloud-ca.crt -e CARGO_HTTP_CAINFO=/cloud-ca.crt "$@"
fi

tar -cf - scripts/cloud.Dockerfile scripts/cloud-setup.sh |
    docker build --network "$network" -f scripts/cloud.Dockerfile -t "$image" -
docker run --rm --init -v "$PWD:/globe:ro" -v "globe-checks-$cache:/home/ubuntu" "$@"
