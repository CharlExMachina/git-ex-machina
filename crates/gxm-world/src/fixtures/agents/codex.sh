#!/bin/sh
# A chat about the branch. Sessions history is served without opening a turn.
[ "$1" = --version ] && { echo "codex-cli 0.178.0"; exit 0; }
[ "$1" = app-server ] || exit 2
reply() {
  printf '{"id":%s,"result":%s}\n' "$id" "$1"
}
note() {
  printf '{"method":"%s","params":{"threadId":"%s","turnId":"%s",%s}}\n' "$1" "$thread" "$turn" "$2"
}
finish() {
  note item/completed '"item":{"type":"agentMessage","id":"m'"$turn"'","text":"'"$1"'","phase":"final_answer"}'
  note turn/completed '"turn":{"id":"'"$turn"'","items":[],"status":"completed"}'
}
dir=$(cd -P "$HOME/code/atlas-web" && printf %s "$PWD") || exit 2
thread=branch
turn=0
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  case "$line" in
    *'"method":"initialize"'*) reply '{"userAgent":"codex_cli_rs/0.178.0 (Linux)"}' ;;
    *'"method":"account/read"'*) reply '{"account":{"type":"chatgpt","email":"ana@example.com"},"requiresOpenaiAuth":true}' ;;
    *'"method":"configRequirements/read"'*) reply '{"requirements":null}' ;;
    *'"method":"config/read"'*) reply '{"config":{}}' ;;
    *'"method":"model/list"'*) reply '{"data":[{"model":"gpt-6","isDefault":true,"displayName":"GPT-6","supportedReasoningEfforts":[{"reasoningEffort":"medium"},{"reasoningEffort":"high"}]},{"model":"gpt-5.5","displayName":"GPT-5.5","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}],"nextCursor":null}' ;;
    *'"method":"thread/list"'*) reply '{"data":[{"id":"earlier","preview":"Review the avatar cache","cwd":"'"$dir"'","updatedAt":100}]}' ;;
    *'"method":"thread/turns/list"'*) reply '{"data":[{"id":"at-cache","status":"completed","items":[{"type":"userMessage","content":[{"type":"text","text":"Review the avatar cache"}]},{"type":"agentMessage","text":"The cache evicts the least recently used avatar."}]}]}' ;;
    *'"method":"thread/start"'*|*'"method":"thread/resume"'*|*'"method":"thread/fork"'*)
      case "$line" in
        *'"method":"thread/resume"'*) thread=earlier ;;
        *'"lastTurnId":"at-cache"'*) thread=forked ;;
      esac
      reply '{"model":"gpt-6","thread":{"id":"'"$thread"'","cwd":"'"$PWD"'","turns":[]}}' ;;
    *'"method":"turn/start"'*)
      turn=$((turn+1))
      reply '{"turn":{"id":"'"$turn"'","items":[],"status":"inProgress"}}'
      case "$line" in
        *'"mode":"plan"'*)
          note item/completed '"item":{"type":"plan","id":"pl","text":"1. Inspect the changes.\n2. Run the cache tests."}'
          finish 'Ready for review.' ;;
        *'"threadId":"forked"'*) finish 'I started from the selected checkpoint.' ;;
        *'"threadId":"earlier"'*) finish 'The cache review is still in this thread.' ;;
        *'state of my branch'*)
          printf '{"method":"item/commandExecution/requestApproval","id":40,"params":{"threadId":"%s","turnId":"%s","itemId":"cmd-1","startedAtMs":1,"command":"git status --short --branch","cwd":"%s","reason":"Check the branch and working tree."}}\n' "$thread" "$turn" "$PWD" ;;
        *'icon.png'*'"type":"localImage"'*) finish 'I can see the icon. It matches the app artwork.' ;;
        *'Check the design app'*)
          printf '{"method":"mcpServer/elicitation/request","id":52,"params":{"threadId":"%s","turnId":"%s","serverName":"codex_apps","mode":"form","message":"Allow ChatGPT to list designs?","requestedSchema":{"type":"object","properties":{}},"_meta":{"codex_approval_kind":"mcp_tool_call","tool_name":"design_list","tool_params":{"folder":"Brand icons","limit":20},"persist":["session","always"]}}}\n' "$thread" "$turn" ;;
        *'Which files changed?'*) finish 'Three files changed on this branch.\n\n- `src/graph/selection.rs`\n- `src/theme/brass.json`\n- `src/toolbar/context.rs`' ;;
        *) finish 'Ready.' ;;
      esac ;;
    *'"decision":"accept"'*)
      note item/started '"item":{"type":"commandExecution","id":"cmd-1","command":"git status --short --branch","cwd":"'"$PWD"'","status":"inProgress"}'
      note item/completed '"item":{"type":"commandExecution","id":"cmd-1","command":"git status --short --branch","status":"completed","exitCode":0,"aggregatedOutput":"## main...origin/main [ahead 4]\n M src/graph/selection.rs\n M src/theme/brass.json\n M src/toolbar/context.rs\n"}'
      note item/agentMessage/delta '"itemId":"m'"$turn"'","delta":"Your branch is"}'
      finish 'Your branch is four commits ahead of `origin/main`. Review your three uncommitted files before you push.' ;;
    *'"decision":"decline"'*) finish 'I skipped the command.' ;;
    *'"id":52'*'"persist":"always"'*) finish 'I can list designs in future sessions.' ;;
    *'"method":"skills/list"'*) reply '{"data":[{"skills":[{"name":"release-notes","enabled":true}]}]}' ;;
    *'"method":"account/rateLimits/read"'*) reply '{"rateLimits":{"primary":{"usedPercent":15,"windowDurationMins":300}}}' ;;
    *'"method":"mcpServerStatus/list"'*) reply '{"data":[{"name":"docs","authStatus":"oAuth","tools":{}}]}' ;;
    *'"method":"turn/interrupt"'*) reply '{}'; note turn/completed '"turn":{"id":"'"$turn"'","items":[],"status":"interrupted"}' ;;
  esac
done
