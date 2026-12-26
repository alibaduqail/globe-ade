#!/bin/sh
# A stand-in for `codex login`. A file named after it with `.approved` is the
# person who approves the code on OpenAI's page. It ends with the test's folder.
case "$*" in
"login status")
  if [ -f "$0.session" ]; then
    echo "Logged in using ChatGPT" >&2
  else
    echo "Not logged in" >&2
    exit 1
  fi
  ;;
"login --device-auth")
  echo $$ >"$0.pid"
  printf 'https://auth.openai.com/codex/device\n2. Enter this one-time code\nABCD-1234\n'
  while [ -f "$0" ] && [ ! -f "$0.approved" ]; do sleep 0.01; done
  touch "$0.session"
  ;;
*) exit 2 ;;
esac
