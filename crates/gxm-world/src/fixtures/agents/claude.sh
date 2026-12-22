#!/bin/sh
# Ask a question, ask to edit, then wait until the next turn is stopped.
case "$1" in
  --version) echo '2.1.353 (Claude Code)'; exit 0 ;;
  auth) [ "$2" = status ] || exit 2; echo '{"loggedIn":true,"authMethod":"claude.ai","email":"ana@example.com"}'; exit 0 ;;
  -p) ;;
  *) exit 2 ;;
esac
session=8315a55f-0a30-4c72-9e07-337683fd9219
say() {
  printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"%s"}]},"session_id":"%s"}\n' "$1" "$session"
}
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*)
      id=${line#*\"request_id\":\"}; id=${id%%\"*}
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"models":[{"value":"default","displayName":"Default"}],"commands":[],"account":{"email":"ana@example.com","tokenSource":"claude.ai","apiProvider":"firstParty"}}}}\n' "$id" ;;
    *'"subtype":"stop_task"'*'"task_id":"job42"'*)
      id=${line#*\"request_id\":\"}; id=${id%%\"*}
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id"
      printf '{"type":"system","subtype":"task_notification","task_id":"job42","status":"stopped","session_id":"%s"}\n' "$session" ;;
    *'"subtype":"interrupt"'*)
      printf '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"%s"}\n' "$session" ;;
    *'"request_id":"scope"'*'"answers":{"What should I review?":"Selection"}'*|*'"answers":{"What should I review?":"Selection"}'*'"request_id":"scope"'*)
      echo '{"type":"control_request","request_id":"edit","request":{"subtype":"can_use_tool","tool_name":"Edit","tool_use_id":"fix","input":{"file_path":"src/graph/selection.rs","old_string":"selection.extend_to(row);","new_string":"selection.extend_to(row.next());"}}}' ;;
    *'"behavior":"deny"'*'review only'*)
      say 'I will leave selection.rs untouched and only review the change.'
      printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session" ;;
    *'"request_id":"audit"'*'"behavior":"deny"'*|*'"behavior":"deny"'*'"request_id":"audit"'*)
      printf '{"type":"system","subtype":"task_notification","task_id":"job44","status":"completed","session_id":"%s"}\n' "$session"
      printf '{"type":"system","subtype":"init","permissionMode":"default","session_id":"%s"}\n' "$session"
      say 'The theme audit could not run its script, so I left it out.'
      printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session" ;;
    *'"priority":"next"'*)
      id=${line#*\"uuid\":\"}; id=${id%%\"*}
      printf '{"type":"command_lifecycle","command_uuid":"%s","state":"refused"}\n' "$id" ;;
    *'"type":"user"'*)
      printf '{"type":"system","subtype":"init","permissionMode":"default","session_id":"%s"}\n' "$session"
      case "$line" in
        *'Review my changes'*)
          echo '{"type":"control_request","request_id":"scope","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"scope-1","input":{"questions":[{"header":"Scope","question":"What should I review?","options":[{"label":"Selection","description":"Check the new row selection logic"},{"label":"Theme","description":"Review the accent color change"}]}]}}}' ;;
        *'Audit the theme'*)
          printf '{"type":"system","subtype":"task_started","task_id":"job44","task_type":"local_agent","description":"Audit the theme","session_id":"%s"}\n' "$session"
          say 'A subagent is auditing the theme.'
          printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session"
          # The subagent asks once its parent's turn is over.
          echo '{"type":"control_request","request_id":"audit","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"audit-1","agent_id":"theme-audit","input":{"command":"./scripts/theme-audit --all","description":"Compare every theme color","dangerouslyDisableSandbox":true}}}' ;;
        *'in the background'*)
          printf '{"type":"system","subtype":"task_started","task_id":"job42","description":"Run selection tests","session_id":"%s"}\n' "$session"
          say 'The selection tests are running in the background.'
          printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session" ;;
        *'Check the tests.'*)
          printf '{"type":"system","subtype":"task_started","task_id":"job43","task_type":"local_bash","description":"Run selection tests","session_id":"%s"}\n' "$session"
          printf '{"type":"result","subtype":"success","result":"The suite is running.","session_id":"%s"}\n' "$session"
          printf '{"type":"system","subtype":"task_notification","task_id":"job43","status":"completed","session_id":"%s"}\n' "$session"
          printf '{"type":"system","subtype":"init","permissionMode":"default","session_id":"%s"}\n' "$session"
          say 'Checking the selection tests now.' ;;
      esac ;;
    *'"type":"control_response"'*) echo 'Unexpected answer.' >&2; exit 2 ;;
  esac
done
