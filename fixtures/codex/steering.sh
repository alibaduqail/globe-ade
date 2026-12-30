#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
echo '{"id":0,"result":{"userAgent":"codex"}}'
recv
recv
id=1
case "$msg" in
  *config/read*) echo '{"id":1,"result":{"config":{}}}'; recv; id=2 ;;
esac
printf '{"id":%d,"result":{"thread":{"id":"provider-thread"},"model":"local","modelProvider":"openai","cwd":"%s","sandbox":{"type":"readOnly"},"approvalPolicy":"untrusted","approvalsReviewer":"user"}}\n' "$id" "$PWD"
recv
printf '{"id":%d,"result":{"turn":{"id":"private-turn","status":"inProgress"}}}\n' "$((id+1))"
echo '{"method":"turn/started","params":{"threadId":"provider-thread","turn":{"id":"private-turn","status":"inProgress"}}}'
recv
printf '{"id":%d,"result":{"turnId":"private-turn"}}\n' "$((id+2))"
echo '{"method":"turn/completed","params":{"threadId":"provider-thread","turn":{"id":"private-turn","status":"completed"}}}'
