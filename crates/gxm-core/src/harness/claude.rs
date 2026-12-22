//! Claude Code, through its `claude` CLI in stream-json mode: the transport the Claude Agent SDK
//! uses under T3 Code's `ClaudeAdapterV2.ts`. A prompt goes in as a `user` message on stdin;
//! out come `system`, `assistant`, `user` (tool results) and finally `result`.
//!
//! Background checks use the CLI’s status command. A stream-json handshake can run project hooks.

use std::path::Path;

use serde_json::{Value, json};

use super::event::Event;
use super::probe::{self, Fault};
use super::session::{Protocol, Said};
use super::{Auth, Driver, Harness, HarnessStatus, RuntimeMode, Start};
use crate::env::Env;

#[cfg(test)]
mod contract;
mod control;
mod delivery;
mod failure;
#[cfg(test)]
mod failure_tests;
mod history;
mod inspect;
mod notices;
mod results;
mod stream;
mod tasks;
#[cfg(test)]
mod tools_tests;

use stream::Stream;

pub struct ClaudeCode;

/// The flags every stream-json session and probe starts with.
const STREAM: [&str; 6] = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"];
const INIT_ID: &str = "gxm-initialize";

pub const SIGNED_OUT: &str = "Claude Code is not authenticated. Run `claude auth login` and try again.";

impl Driver for ClaudeCode {
    fn harness(&self) -> Harness {
        Harness::ClaudeCode
    }

    fn capabilities(&self) -> super::Capabilities {
        super::Capabilities::CLAUDE
    }

    fn modes(&self) -> &'static [RuntimeMode] {
        &RuntimeMode::ALL
    }

    fn archive(&self) -> Option<&dyn super::Archive> {
        Some(self)
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn binary(&self) -> &'static str {
        "claude"
    }

    fn login_args(&self) -> &'static [&'static str] {
        &["auth", "login"]
    }

    fn login_flags(&self) -> &'static [&'static str] {
        &["--claudeai", "--console", "--sso"]
    }

    fn account_variables(&self) -> &'static [&'static str] {
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_CUSTOM_HEADERS",
            "ANTHROPIC_PROFILE",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_ANTHROPIC_AWS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_USE_GATEWAY",
            "CLAUDE_CODE_USE_MANTLE",
            "CLAUDE_CODE_USE_VERTEX",
        ]
    }

    fn config_binding(&self) -> super::ConfigBinding {
        super::ConfigBinding::Environment("CLAUDE_CONFIG_DIR")
    }

    fn install_command(&self) -> &'static str {
        "npm install -g @anthropic-ai/claude-code"
    }

    fn probe(&self, env: &Env, program: &Path) -> HarnessStatus {
        let mut s = HarnessStatus {
            harness: Harness::ClaudeCode,
            path: Some(program.to_path_buf()),
            version: None,
            auth: Auth::Unknown,
            problem: None,
        };
        match probe::version(env, program, probe::VERSION_TIMEOUT) {
            Ok(text) => s.version = probe::parse_version(&text),
            Err(Fault::Timeout) => {
                s.problem = Some("Claude Code is installed but failed to run. Timed out while running command.".into());
                return s;
            }
            Err(_) => {
                s.problem = Some("Claude Code is installed but failed to run.".to_owned());
                return s;
            }
        }
        let status = probe::output(env, program, &["auth", "status", "--json"], probe::AUTH_TIMEOUT);
        let json = match status {
            Ok(text) => Some((text, true)),
            Err(Fault::Exited(Some(1), text)) => Some((text, false)),
            Err(Fault::Timeout) => {
                s.problem = Some("Timed out checking Claude Code sign-in.".into());
                return s;
            }
            Err(_) => None,
        };
        s.auth = json.map_or(Auth::Unknown, |(text, success)| auth(&text, success));
        s.problem = match s.auth {
            Auth::SignedOut => Some(SIGNED_OUT.to_owned()),
            Auth::Unknown => {
                Some("Could not confirm sign-in. Check `claude auth status` and update Claude Code.".into())
            }
            Auth::SignedIn(_) => None,
        };
        s
    }

    fn catalog(&self, env: &Env, program: &Path) -> Result<super::Catalog, String> {
        let mut args = STREAM.to_vec();
        args.push("--no-session-persistence");
        let mut reply = None;
        probe::converse(env, program, &args, vec![initialize()], probe::AUTH_TIMEOUT, |line| {
            if let Ok(v) = serde_json::from_str::<Value>(line)
                && v["type"] == "control_response"
                && v["response"]["request_id"] == INIT_ID
            {
                reply = Some(v);
            }
            (Vec::new(), reply.is_some())
        })
        .map_err(|_| "Could not load models from Claude Code.".to_owned())?;
        let response = reply.ok_or("Claude Code did not report its models.")?;
        catalog(&response["response"]["response"])
    }

    fn launch(&self, start: &Start) -> (Vec<String>, Box<dyn Protocol>) {
        let mut args: Vec<String> = STREAM.iter().map(|a| (*a).to_owned()).collect();
        args.extend(
            [
                "--permission-prompt-tool",
                "stdio",
                "--include-partial-messages",
                "--replay-user-messages",
                "--permission-mode",
                if start.planning { "plan" } else { mode(start.mode) },
            ]
            .map(str::to_owned),
        );
        if start.mode == RuntimeMode::FullAccess {
            args.push("--allow-dangerously-skip-permissions".to_owned());
        }
        for (flag, value) in [
            ("--resume", start.history.source()),
            ("--model", start.model.as_deref()),
            ("--effort", start.effort.as_deref()),
        ] {
            if let Some(value) = value {
                args.extend([flag.to_owned(), value.to_owned()]);
            }
        }
        let mut stream = Stream::new(&start.prompt);
        stream.model.clone_from(&start.model);
        stream.effort.clone_from(&start.effort);
        stream.requested = start.mode;
        stream.planning = start.planning;
        if let super::History::Fork { session, through } = &start.history {
            args.push("--fork-session".to_owned());
            if let Some(cursor) = through {
                args.extend(["--resume-session-at".to_owned(), cursor.clone()]);
            }
            stream.forked_from = Some(session.clone());
        }
        stream.images.clone_from(&start.images);
        (args, Box::new(stream))
    }
}

fn mode(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "default",
        RuntimeMode::AutoAcceptEdits => "acceptEdits",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => "bypassPermissions",
    }
}

/// The SDK's first control request: it answers with the session's capabilities and account.
fn initialize() -> String {
    json!({ "type": "control_request", "request_id": INIT_ID, "request": { "subtype": "initialize" } }).to_string()
}

fn auth(text: &str, success: bool) -> Auth {
    let Ok(status) = serde_json::from_str::<Value>(text) else { return Auth::Unknown };
    match status["loggedIn"].as_bool() {
        Some(false) => Auth::SignedOut,
        Some(true) if success => {
            let label =
                status["email"].as_str().filter(|s| !s.is_empty()).or_else(|| match status["authMethod"].as_str() {
                    Some("api_key" | "apiKey") => Some("API key"),
                    Some("bedrock") => Some("Amazon Bedrock"),
                    _ => None,
                });
            Auth::SignedIn(label.map(str::to_owned))
        }
        _ => Auth::Unknown,
    }
}

fn catalog(response: &Value) -> Result<super::Catalog, String> {
    let rows = response["models"].as_array().ok_or("Claude Code did not report a model list.")?;
    let models = rows
        .iter()
        .filter_map(|row| {
            let id = row["value"].as_str().filter(|v| !v.is_empty())?;
            Some(super::Model {
                id: if id == "default" { String::new() } else { id.to_owned() },
                name: row["displayName"].as_str().unwrap_or(id).to_owned(),
                efforts: row["supportedEffortLevels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            })
        })
        .collect();
    let mut modes = RuntimeMode::ALL.to_vec();
    if !rows.iter().any(|m| m["supportsAutoMode"] == true) || response["auto_mode_disabled"] == true {
        modes.retain(|m| *m != RuntimeMode::Auto);
    }
    if response["bypass_permissions_disabled"] == true {
        modes.retain(|m| *m != RuntimeMode::FullAccess);
    }
    Ok(super::Catalog { models, modes })
}

impl Stream {
    /// The agent's own message: its words, its reasoning's summary, its plan and its tool calls.
    fn assistant(&mut self, message: &Value) -> Vec<Said> {
        let mut out = Vec::new();
        let id = message["id"].as_str().unwrap_or_default();
        for (n, block) in message["content"].as_array().into_iter().flatten().enumerate() {
            match block["type"].as_str() {
                Some("text") => {
                    let t = block["text"].as_str().unwrap_or_default();
                    if !t.trim().is_empty() {
                        out.push(self.text(t));
                    }
                }
                Some("thinking") if self.summaries != Some(false) => {
                    if let Some(t) = block["thinking"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                        out.push(Said::Event(Event::Thinking {
                            item: format!("{id}:{n}"),
                            text: super::redact::redact(t),
                        }));
                    }
                }
                Some("tool_use") if block["name"] == "TodoWrite" => out.extend(control::todos(&block["input"])),
                Some("tool_use") if block["name"] == "ExitPlanMode" => {}
                Some("tool_use") => out.extend(self.calls.call(block, None)),
                _ => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Cause, Change, Ending, Failure, FileEdit, Tool};

    /// Lines as Claude Code prints them, from T3 Code's recorded fixtures (`tool_call_read_only`,
    /// `tool_call_denied_write`, `claude_result_is_error`), trimmed.
    const INIT: &str = r#"{"type":"system","subtype":"init","apiKeySource":"none","claude_code_version":"2.1.111","cwd":"/tmp/w","tools":[],"model":"claude-sonnet-4-6","permissionMode":"default","session_id":"473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9"}"#;
    const READS: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Let me read both files."},{"type":"text","text":"I'll read both files simultaneously!"},{"type":"tool_use","id":"toolu_017Q","name":"Read","input":{"file_path":"/tmp/w/package.json"}}]},"session_id":"473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9"}"#;
    const EDIT: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_01ED","name":"Edit","input":{"file_path":"src/lib.rs","old_string":"<<<<<<<","new_string":"fn merged() {}"}}]}}"#;
    const EDITED: &str = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_01ED","type":"tool_result","content":"The file src/lib.rs has been updated."}]},"parent_tool_use_id":null}"#;
    const WRITE: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_016S","name":"Write","input":{"file_path":"/tmp/w/.denied.txt","content":"approval fixture"}}]}}"#;
    const DECLINED: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"User declined tool execution.","is_error":true,"tool_use_id":"toolu_016S"}]}}"#;
    const DONE: &str = r#"{"type":"result","subtype":"success","is_error":false,"api_error_status":null,"duration_ms":4122,"num_turns":3,"result":"read only tool fixture complete","stop_reason":"end_turn","session_id":"473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9","total_cost_usd":0.0055614}"#;
    const DENIED: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"I need permission","permission_denials":[{"tool_name":"Bash","tool_use_id":"toolu_9","tool_input":{"command":"cargo test"}}]}"#;
    const UNAUTHORIZED: &str = r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Failed to authenticate. API Error: 401 Invalid authentication credentials"}"#;
    const ABORTED: &str =
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming"}"#;

    fn events(lines: &[&str]) -> Vec<Said> {
        let mut s = Stream::new("Resolve the conflicts");
        lines.iter().flat_map(|l| s.line(l)).collect()
    }

    #[test]
    fn declining_optional_summaries_neither_blocks_nor_repeats_the_user_message() {
        let (args, mut s) =
            ClaudeCode.launch(&Start { dir: "/w".into(), prompt: "Resolve the conflicts".into(), ..Start::default() });
        assert!(!args.iter().any(|a| a == "--thinking-display"));
        let opening = s.open();
        let [first, Said::Reply(optional)] = opening.as_slice() else { panic!("opening: {opening:?}") };
        assert_eq!(first, &Said::Reply(initialize()));
        let control: Value = serde_json::from_str(optional).unwrap();
        assert_eq!(control["type"], "control_request");
        assert_eq!(control["request"], json!({"subtype":"get_settings"}));
        let refused = json!({"type":"control_response","response":{
            "request_id":control["request_id"],"subtype":"error","error":"Unknown control request"
        }});
        assert!(s.line(&refused.to_string()).is_empty());
        let opened = s.line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}"#);
        let [Said::Reply(line)] = opened.as_slice() else { panic!("one reply: {opened:?}") };
        let v: Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            (v["type"].as_str(), v["message"]["content"].as_str()),
            (Some("user"), Some("Resolve the conflicts"))
        );
        assert!(s.line(&refused.to_string()).is_empty());
    }

    #[test]
    fn claude_summaries_follow_the_profiles_effective_settings() {
        for (effective, enabled) in [
            (json!({}), true),
            (json!({"alwaysThinkingEnabled":false}), false),
            (json!({"showThinkingSummaries":false}), false),
            (json!({"alwaysThinkingEnabled":false, "showThinkingSummaries":true}), false),
        ] {
            let mut s = Stream::new("Please read");
            s.open();
            let reply=json!({"type":"control_response","response":{"request_id":"gxm-settings","subtype":"success","response":{"effective":effective}}}).to_string();
            let out = s.line(&reply);
            if enabled {
                let [Said::Reply(raw)] = out.as_slice() else { panic!("a summary request: {out:?}") };
                let msg: Value = serde_json::from_str(raw).unwrap();
                assert_eq!(
                    msg["request"],
                    json!({"subtype":"set_max_thinking_tokens","thinking_display":"summarized"})
                );
            } else {
                assert!(out.is_empty(), "{out:?}");
            }
            assert!(s.line(&reply).is_empty(), "a duplicate reply has no effect");
            let said = s.line(READS);
            assert_eq!(said.iter().any(|event| matches!(event, Said::Event(Event::Thinking { .. }))), enabled);
            assert!(said.iter().any(|event| matches!(event, Said::Event(Event::Text(_)))));
        }
    }

    #[test]
    fn a_session_streams_text_tools_and_edits_then_completes() {
        let said = events(&[INIT, READS, "not json", EDIT, EDITED, DONE]);
        assert_eq!(
            said,
            [
                Said::Event(Event::Started { session: "473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9".to_owned() }),
                Said::TurnStarted,
                Said::Event(Event::Thinking { item: ":0".to_owned(), text: "Let me read both files.".to_owned() }),
                Said::Event(Event::Text("I'll read both files simultaneously!".to_owned())),
                Said::Event(Event::Tool(Tool {
                    id: "toolu_017Q".to_owned(),
                    name: "Read".to_owned(),
                    detail: "/tmp/w/package.json".to_owned(),
                    by: None
                })),
                Said::Event(Event::Edit(vec![FileEdit { path: "src/lib.rs".to_owned(), change: Change::Modified }])),
                Said::TurnEnded(Ending::Completed),
            ]
        );
    }

    #[test]
    fn a_declined_edit_is_no_edit_and_refusals_are_named() {
        let said = events(&[WRITE, DECLINED, DENIED]);
        assert_eq!(
            said,
            [
                Said::Event(Event::Warning(
                    "Write /tmp/w/.denied.txt didn't happen: User declined tool execution.".into()
                )),
                Said::Event(Event::Text("I need permission".into())),
                Said::Event(Event::Warning("Claude Code declined Bash cargo test".into())),
                Said::TurnEnded(Ending::Completed),
            ]
        );
    }

    #[test]
    fn errors_and_aborts_end_the_turn_as_they_should() {
        let why = "Failed to authenticate. API Error: 401 Invalid authentication credentials";
        let failed = Ending::Failed(Failure::new(Cause::SignIn, why));
        assert_eq!(events(&[UNAUTHORIZED]), [Said::TurnEnded(failed)]);
        assert_eq!(events(&[ABORTED]), [Said::TurnEnded(Ending::Stopped)]);
    }

    #[test]
    fn account_checks_require_an_explicit_login_and_never_start_a_turn() {
        assert_eq!(
            auth(r#"{"loggedIn":true,"email":"ana@example.com"}"#, true),
            Auth::SignedIn(Some("ana@example.com".into()))
        );
        assert_eq!(auth(r#"{"loggedIn":true,"authMethod":"api_key"}"#, true), Auth::SignedIn(Some("API key".into())));
        assert_eq!(auth(r#"{"loggedIn":false}"#, false), Auth::SignedOut);
        assert_eq!(auth(r#"{"loggedIn":true}"#, false), Auth::Unknown);
        assert_eq!(auth("{}", true), Auth::Unknown);
    }

    #[test]
    fn runtime_modes_map_to_permission_modes() {
        let start = |mode| Start { dir: "/w".into(), prompt: "p".to_owned(), mode, ..Start::default() };
        let (asks, _) = ClaudeCode.launch(&start(RuntimeMode::ApprovalRequired));
        assert!(asks.windows(2).any(|w| w == ["--permission-mode", "default"]), "{asks:?}");
        let (free, _) = ClaudeCode.launch(&start(RuntimeMode::FullAccess));
        assert!(free.contains(&"--allow-dangerously-skip-permissions".to_owned()), "{free:?}");
        assert!(free.starts_with(&STREAM.map(str::to_owned)));
    }
}
