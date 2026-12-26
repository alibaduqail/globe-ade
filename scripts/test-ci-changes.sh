#!/bin/sh
# Compare two trees as CI sees them, including moves across the mobile/ boundary.
set -eu
changes="$(cd "$(dirname "$0")" && pwd)/ci-changes.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q --template=
git config user.email tests@example.invalid
git config user.name Tests
git config commit.gpgsign false

check() {
    got=$("$changes" "$1")
    if [ "$got" != "$2" ]; then
        echo "Expected '$2' for $1, got '$got'" >&2
        exit 1
    fi
}

mkdir -p mobile crates fixtures/remote-protocol
echo phone > mobile/app
echo desktop > crates/lib
git add .
git commit -qm base
base=$(git rev-parse HEAD)
check "$base" ''
check 0000000000000000000000000000000000000000 '' 2>/dev/null

echo text >> mobile/app
git commit -qam phone
check "$base" 'mobile_only=true'
echo rust >> crates/lib
git commit -qam desktop
check HEAD^ ''
check "$base" ''
git mv crates/lib mobile/lib
git commit -qm moved
check HEAD^ ''
echo json > fixtures/remote-protocol/request
git add .
git commit -qm shared
check HEAD^ ''
