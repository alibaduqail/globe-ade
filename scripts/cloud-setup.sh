#!/bin/sh
# Prepares a Claude Code cloud session to build and test Globe. `.claude/settings.json`
# runs it when a session starts. Anywhere else it does nothing.
set -eu
[ "${CLAUDE_CODE_REMOTE:-}" = true ] || exit 0
# The same packages as in .github/workflows/ci.yml.
packages="sqlite3 libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype-dev libxcb1-dev"
# shellcheck disable=SC2086 # a list
dpkg -s $packages >/dev/null 2>&1 && exit 0
as_root=
[ "$(id -u)" = 0 ] || as_root=sudo
# What this prints would go into the conversation.
{
    $as_root apt-get update
    # shellcheck disable=SC2086
    $as_root apt-get install -y $packages
} >/tmp/globe-cloud-setup.log 2>&1 || {
    echo "Globe can't build here yet: installing its packages failed. See /tmp/globe-cloud-setup.log" >&2
    exit 2
}
