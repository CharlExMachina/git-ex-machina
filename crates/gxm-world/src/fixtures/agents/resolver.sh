#!/bin/sh
# Keep both sides of every conflict in this folder, then ask to run `cargo check`.
case "$1" in
  --version) echo '2.1.353 (Claude Code)'; exit 0 ;;
  auth) [ "$2" = status ] || exit 2; echo '{"loggedIn":true,"authMethod":"claude.ai","email":"ana@example.com"}'; exit 0 ;;
  -p) ;;
  *) exit 2 ;;
esac
# It edits without asking only when it was started that way, and never with every permission.
case " $* " in
  *skip-permissions*|*bypassPermissions*) echo 'Started with full access.' >&2; exit 2 ;;
  *' --permission-mode acceptEdits '*) ;;
  *) echo 'Started without permission to edit.' >&2; exit 2 ;;
esac
session=7d295979-f2e5-43cb-a9ee-b05f140f3ed8
nl='
'
say() {
  printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"%s"}]},"session_id":"%s"}\n' "$1" "$session"
}
finished() {
  printf '{"type":"user","message":{"role":"user","content":[{"tool_use_id":"%s","type":"tool_result","content":"%s"}]},"session_id":"%s"}\n' "$1" "$2" "$session"
}
both_sides() {
  n=0
  for f in * */* */*/* */*/*/*; do
    [ -f "$f" ] || continue
    out=; state=0; had=
    while IFS= read -r l || [ -n "$l" ]; do
      case "$state:$l" in
        0:'<<<<<<<'*) state=1; had=1 ;;
        1:'|||||||'*) state=2 ;;
        [12]:'=======') state=3 ;;
        3:'>>>>>>>'*) state=0 ;;
        2:*) ;;
        *) out="$out$l$nl" ;;
      esac
    done < "$f"
    [ -n "$had" ] || continue
    n=$((n + 1))
    printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"edit-%s","name":"Edit","input":{"file_path":"%s","old_string":"<<<<<<<","new_string":""}}]},"session_id":"%s"}\n' "$n" "$f" "$session"
    printf '%s' "$out" > "$f"
    finished "edit-$n" "$f has been updated."
  done
}
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*)
      id=${line#*\"request_id\":\"}; id=${id%%\"*}
      printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"models":[{"value":"default","displayName":"Default"}],"commands":[],"account":{"email":"ana@example.com","tokenSource":"claude.ai","apiProvider":"firstParty"}}}}\n' "$id" ;;
    *'"subtype":"interrupt"'*)
      printf '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"%s"}\n' "$session" ;;
    *'"behavior":"deny"'*)
      say "I kept both sides in $n files. I haven't checked that they build."
      printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session" ;;
    *'"behavior":"allow"'*)
      # The world says when the check is over.
      read -r done < "$HOME/.agent-check"
      finished check 'Finished dev profile'
      say "I kept both sides in $n files: this branch's calls, on main's new spring. cargo check passes."
      printf '{"type":"result","subtype":"success","is_error":false,"session_id":"%s"}\n' "$session" ;;
    *'"type":"user"'*)
      printf '{"type":"system","subtype":"init","permissionMode":"acceptEdits","session_id":"%s"}\n' "$session"
      say "I'll keep what both sides meant in each conflict."
      both_sides
      say 'Both sides are in. I want to check that they build together.'
      printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"check","name":"Bash","input":{"command":"cargo check"}}]},"session_id":"%s"}\n' "$session"
      echo '{"type":"control_request","request_id":"check","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"check","input":{"command":"cargo check","description":"Check that the merge builds"}}}' ;;
    *'"type":"control_response"'*) echo 'Unexpected answer.' >&2; exit 2 ;;
  esac
done
