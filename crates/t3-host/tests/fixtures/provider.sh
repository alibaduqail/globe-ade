#!/bin/sh
set -eu
n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> received
  case "$line" in
    *'"type":"control_response"'*) printf '%s\n' '{"type":"result","result":"answered"}' ;;
    *'"subtype":"interrupt"'*) printf '%s\n' '{"type":"result","terminal_reason":"aborted_streaming"}' ;;
    *'"type":"user"'*)
      printf '%s\n' '{"type":"system","subtype":"init","session_id":"test","model":"mock","cwd":"/"}'
      case "$line" in
        *approval*) printf '%s\n' '{"type":"control_request","request_id":"offered","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"test-tool","description":"Read a test file","input":{"command":"cat example"},"permission_suggestions":[{"type":"addRules","behavior":"allow","destination":"localSettings","rules":[{"toolName":"Bash","ruleContent":"cat *"}]}]}}' ;;
        *question*) printf '%s\n' '{"type":"control_request","request_id":"offered","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"test-choice","input":{"questions":[{"question":"Which?","allowCustomAnswer":false,"options":[{"label":"A"},{"label":"B"}]},{"question":"What else?","multiSelect":true,"options":[{"label":"C"},{"label":"D"}]}]}}}' ;;
        *blocked*) ;;
        *)
          n=$((n+1))
          case "$line" in
            *wait-for-release*)
              tries=0
              while [ ! -e release ]; do
                test "$tries" -lt 1500 || exit 41
                tries=$((tries+1))
                sleep 0.01
              done
              ;;
            *record-change*)
              printf 'Recorded work %d\n' "$n" >> README.md
              printf '{"type":"assistant","message":{"id":"edit-%d","content":[{"type":"tool_use","id":"tool-%d","name":"Bash","input":{"command":"private command argument"}}]}}\n' "$n" "$n"
              printf '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tool-%d","content":"private result body","is_error":false}]}}\n' "$n"
              ;;
          esac
          printf '%s\n' "$n" >> deliveries
          printf '{"type":"assistant","message":{"id":"msg-%d","content":[{"type":"text","text":"reply %d"}]}}\n' "$n" "$n"
          printf '{"type":"result","result":"reply %d"}\n' "$n"
          ;;
      esac ;;
  esac
done
