#!/bin/sh
# A change to shared fixtures, an empty diff or an unreadable base still runs Rust.
set -eu
status=0
git diff --quiet "$1" HEAD -- mobile || status=$?

# Git reports 1 for a difference and a larger number for an error.
if [ "$status" -eq 1 ] && git diff --quiet "$1" HEAD -- . ':(exclude)mobile/'; then
    echo mobile_only=true
fi
