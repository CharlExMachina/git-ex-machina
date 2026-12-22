# Bring your own coding agent

Git Ex Machina uses the Codex or Claude Code executable on your computer. The agent signs you in, sends prompts to its service, runs its own tools and keeps its own conversation history. Your account's usage limits, billing and policies apply. Only work in folders you trust. The agent may load instructions, hooks and tools from that folder.

## Start here

1. Open **Settings → Agents**. Use **Copy install command** if you need an agent. Review the command and run it in a terminal.
2. Use **Copy sign-in command** or run `gxm agents login codex` or `gxm agents login claude-code`. Complete sign-in with the provider. Codex also offers `--device-auth`. Claude Code offers `--claudeai`, `--console` and `--sso`.
3. Click **Check again**. Choose **Use Codex** or **Use Claude Code**. A preference applies to every repository. If that account signs out, the next run stops and tells you why.
4. Open a repository and choose **Agent chat**. Select **Plan first** and ask “How would you test this change?” Review the plan. Clear **Plan first** before asking the agent to implement it.

## Work in the desktop app

**Agent chat** opens in the checkout chosen at the left of the toolbar. Check the folder at the top of the chat. Each worktree has its own conversation and draft. Choose the agent, profile, model, effort and permissions before sending. Loading models can run the agent's startup hooks.

- Press Enter to send, or Shift+Enter for a new line. Attach an image with the paperclip or drop it on the composer.
- While the agent works, **Queue** saves a follow-up for the next successful turn. **Steer** sends an instruction to the current turn. A refused instruction is marked **Not sent**.
- Read the full request before allowing a tool. It lists the command and everything the agent asked for with it, such as running outside the sandbox, or a connected tool's arguments. **Allow once** and **Allow for this session** have different scopes. A request for extra permissions offers **Allow for this turn**. If the provider offers **Always allow**, a second confirmation lets it remember that permission in future sessions. For Claude Code you can give a reason when you deny a tool. Use **Dismiss** to skip a question.
- Use **Show output** to inspect a command's result. Long output is shortened to its last 20 lines. Review it before sharing. **Session tools** shows usage, skills and connected MCP servers when the agent provides them.
- **Back to Git** lets work continue. Select the running conversation in the sidebar to return to it. **Needs you** means the agent is waiting for an answer. A background subagent can ask after the turn that started it has finished. **Stop** declines whatever is still waiting. Claude Code's **Tasks** lists background work you can stop individually.
- **Stop** interrupts the turn. **End session** closes a session that is still stopping. Closing the window ends its agents. Changes already written to disk remain.
- **Earlier chats** loads history for this folder and profile. Select a conversation to read it, then send a message to resume. **Fork here** copies the conversation through that turn. It leaves the worktree as it is.

## Resolve conflicts with an agent

In a pull request's **Resolve conflicts** window, **Ask agent to solve** hands the conflicts that are left to the agent chosen in **Settings → Agents**. It uses the same account and sign-in as **Agent chat**.

- The agent runs in `auto-accept-edits` mode, never with full access. It may edit files in that worktree. Claude Code asks before it runs commands, and Codex asks before it leaves its sandbox. The request appears in the window.
- Git Ex Machina tells it not to stage, commit or push. Read what it wrote, then choose **Commit merge & push** yourself.
- **Stop** ends its work. What it already wrote stays for you to review. **Reset** returns a conflict to how git left it. If the agent changed anything else, you choose what goes in the merge.
- One agent works in a worktree at a time. **Agent chat** for that worktree waits while the conflicts are being resolved, and the other way round.

## Work in the terminal

The desktop download includes the CLI. Use the example for your system in a Bash or Zsh terminal. Adjust the install path if you moved the app.

```sh
# Linux
alias gxm='"$HOME/Applications/git-ex-machina-x86_64.AppImage" --cli'

# macOS
alias gxm='/Applications/git-ex-machina.app/Contents/MacOS/git-ex-machina --cli'
```

On Linux without FUSE, extract the AppImage once in an empty folder with `~/Applications/git-ex-machina-x86_64.AppImage --appimage-extract`. Use the resulting `squashfs-root/AppRun --cli` by its full path. For interactive chats, avoid the temporary `--appimage-extract-and-run` wrapper. Ctrl-C can end that wrapper before the CLI has finished stopping.

From source, build with `cargo build -p gxm-cli` and run `target/debug/gxm`. In a repository, try `gxm agents chat --plan "How would you test this change?"`. Review the plan, then send `/plan off` and a new message to start work.

## Accounts, models and effort

Under **Profiles**, choose **Add profile**. Give each account its own config folder. Codex uses `CODEX_HOME`, Claude Code uses `CLAUDE_CONFIG_DIR`. Leave the executable blank for automatic discovery, or choose a trusted executable by absolute path. You can use `~/` for your home folder.

**Save profile** lets you check sign-in and load models before switching. **Use profile** changes the active profile for that agent. Profiles can share a config folder if you just want different model presets. Forgetting a profile leaves the agent's own files and sign-in intact.

A profile with its own folder uses the account signed in there. Git Ex Machina leaves out the API keys, tokens and cloud provider settings in your environment when it runs that profile, so they can't replace its account. The default profile keeps your environment as it is.

```sh
gxm agents
gxm agents profiles
gxm agents models codex --profile Work
gxm agents run --agent codex --profile Work --in ~/code/site "Summarize the pending diff"
gxm agents chat --agent claude-code --image ./layout.png "What differs from this layout?"
```

The first three commands also take `--json`. Use model IDs and effort levels from the selected profile's list with `--model` and `--effort`. Options go before the prompt. Use `--` before a prompt that starts with a dash. Relative folders and images resolve from your terminal's working directory.

For scripts, `gxm agents run` and noninteractive `gxm agents chat` return **0** on success, **75** when the provider reports a usage or rate limit, **77** for a rejected sign-in or a signed-out selected profile, and **1** for other failures. Interactive chat stays open after a failed turn when the provider session is still available. A provider may omit a structured failure code, in which case GXM reports a general failure.

## Choose how much the agent can do

The provider enforces the mode. Its organization and project settings can restrict what is available. **Full access can change files outside the project and run commands without asking.** Only enable it for a task and environment you trust.

| `--mode` | Codex | Claude Code |
| --- | --- | --- |
| `supervised` (default) | Read-only sandbox, ask about untrusted commands | Normal permission prompts |
| `auto-accept-edits` | Workspace writes, ask on request | Accept edits |
| `auto` | Workspace writes, automatic approval review | Native Auto mode |
| `full-access` | Full filesystem access, MCP requests still possible | Bypass permissions |

In a terminal, answer with the keys shown. Enter alone never grants approval. Type the full word `always` only if you want the provider to remember a permission across sessions. When Claude Code offers a reason, type `d Please review only` to decline and explain why. To dismiss a question, use `/cancel`. An answer only counts for the request on your screen: if that request closes while you type, the line isn't sent. If either input or output is a pipe, Git Ex Machina declines approval prompts and dismisses questions. The agent can still use permissions it already has.

## Continue a conversation

Run `gxm agents sessions --agent codex` or `gxm agents sessions --agent claude-code` to find a conversation in this folder. Read it with `gxm agents history SESSION --agent NAME`. Both commands take `--in DIR`, `--profile NAME` and `--json`. They don't send a prompt.

When you resume or fork in chat, the terminal shows the earlier prompts and replies up to the selected turn. It leaves out tool payloads and private reasoning. Codex lists conversations visible to the current account in the exact folder. Claude Code keeps [project transcripts](https://code.claude.com/docs/en/sessions) in its own configuration folder. Accounts that share this folder also share local history. Use separate profile folders to keep them apart. Git Ex Machina doesn't save another copy.

`run` sends one prompt. In `chat`, a message typed while the agent is working waits for its next turn. Use `/steer TEXT` for the current turn. If a long shell command or subagent blocks a new instruction, Git Ex Machina asks Claude Code to move it to the background. Some tools must finish first.

A provider can start a follow-up turn when a background command finishes. You can queue another message or stop that turn. Both `run` and a chat with closed input wait for reported background tasks. When a task ends on its own between turns, Claude Code has up to two minutes to start a reply. Use `/stop-task ID` to stop waiting for it.

An active monitor can keep a command running until you interrupt it. If the provider exits with a task still running or goes silent for an hour while it owes a response, the command reports an error and stops the remaining work. To end an interactive chat and its tasks immediately, use `/quit`.

| In chat | What happens |
| --- | --- |
| `/attach PATH`, `/detach` | Add an image to the next message or clear pending images. |
| `/plan on`, `/plan off` | Ask for a plan or return to the selected permissions. |
| `/mode MODE`, `/model ID` | Change between turns. To enable full access in Claude Code, start a new session with that mode. |
| `/usage`, `/skills`, `/mcp` | Ask the provider for limits, available skills or MCP server status. |
| `/tasks`, `/stop-task ID` | List Claude Code background tasks or stop one by ID. |
| `/compact` | Ask the agent to summarize its context. |
| `/checkpoints` | List completed turns available to copy. |
| `/interrupt`, Ctrl-C | Interrupt this turn. A second Ctrl-C closes the session. |
| `/help`, `/quit` | List commands or finish the chat. |

Use the resume command printed when you exit. To branch without changing the original conversation, use `--fork SESSION`, optionally with `--through CHECKPOINT`. Use the same provider, account and folder. GXM checks the session and any checkpoint against that profile’s history in the selected folder before sending the prompt. If the history has been removed or cannot be verified, start a new conversation. A fork copies conversation context. It leaves files on disk as they are.

## How it connects

Codex speaks the [app-server protocol](https://developers.openai.com/codex/app-server/). The Claude Code driver uses the installed binary's bidirectional stream-json protocol, including live tool decisions. Git Ex Machina ships neither CLI. It stores profile settings in `agents.json` in its app config folder. Provider credentials stay with the provider.

The integration was exercised on Linux with Codex 0.178.0 and Claude Code 2.1.353. Protocols and supported options can change with CLI updates. If startup fails, check the account and executable in Settings, run the provider's own status command and check `gxm agents models NAME` again.

To add another provider, register its stable ID in [Harness](../crates/gxm-core/src/harness/mod.rs). Implement `Driver` for discovery, configuration, sign-in, models and launch, and [Protocol](../crates/gxm-core/src/harness/session.rs) for its native messages. Declare the modes and [capabilities](../crates/gxm-core/src/harness/capabilities.rs) the driver supports. Add [Archive](../crates/gxm-core/src/harness/history.rs) only if the provider can list and read past turns. Exercise the adapter with a scripted peer in the [conversation tests](../crates/gxm-core/tests/conversation.rs).

Drivers offering resume or fork must implement `Archive` to verify a session in its original profile and worktree. Antigravity would need an Agent Client Protocol adapter. A driver can already pass a profile folder as a launch argument with `ConfigBinding::Argument`. This release includes Codex and Claude Code.

`cargo xtask verify` runs the offline fixture tests. The optional live checks below each send **three metered prompts** to a signed-in agent in a disposable Git repository. They check a follow-up, resume and a clean working tree.

```sh
cargo run -p gxm-core --example agent_check -- --live codex
cargo run -p gxm-core --example agent_check -- --live claude-code
```
