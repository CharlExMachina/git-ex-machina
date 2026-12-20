//! Claude Code, through its `claude` CLI in stream-json mode: the transport the Claude Agent SDK
//! uses under T3 Code's `ClaudeAdapterV2.ts`. A prompt goes in as a `user` message on stdin;
//! out come `system`, `assistant`, `user` (tool results) and finally `result`.
//!
//! Background checks use the CLI’s status command. A stream-json handshake can run project hooks.

use std::path::Path;

use serde_json::{Value, json};

use super::event::{Change, Ending, Event, FileEdit, Tool};
use super::probe::{self, Fault};
use super::session::{Protocol, Said};
use super::{Auth, Driver, Harness, HarnessStatus, RuntimeMode, Start};
use crate::env::Env;

#[cfg(test)]
mod contract;
mod control;
mod delivery;
mod history;
mod inspect;
mod stream;
mod tasks;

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
        &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN"]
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
    fn assistant(&mut self, content: &Value) -> Vec<Said> {
        let mut out = Vec::new();
        for block in content.as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    let t = block["text"].as_str().unwrap_or_default();
                    if !t.trim().is_empty() {
                        out.push(self.text(t));
                    }
                }
                Some("tool_use") => {
                    let name = block["name"].as_str().unwrap_or("tool").to_owned();
                    let input = &block["input"];
                    if name == "TodoWrite" {
                        out.extend(control::todos(input));
                        continue;
                    }
                    if name == "ExitPlanMode" {
                        continue;
                    }
                    if let ("Edit" | "MultiEdit" | "Write" | "NotebookEdit", Some(path)) =
                        (name.as_str(), input["file_path"].as_str().or(input["notebook_path"].as_str()))
                    {
                        let change = if name == "Write" { Change::Added } else { Change::Modified };
                        let id = block["id"].as_str().unwrap_or_default().to_owned();
                        self.edits.insert(id, (name, FileEdit { path: path.to_owned(), change }));
                    } else {
                        out.push(Said::Event(Event::Tool(Tool { detail: detail(input), name })));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// Tool results: an edit happened once its result comes back without an error.
    fn results(&mut self, content: &Value) -> Vec<Said> {
        let mut out = Vec::new();
        for block in content.as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
            let Some((tool, edit)) = block["tool_use_id"].as_str().and_then(|id| self.edits.remove(id)) else {
                continue;
            };
            if block["is_error"].as_bool() == Some(true) {
                let why = block_text(&block["content"]);
                let why = probe::last_words(&why).unwrap_or_default();
                out.push(Said::Event(Event::Warning(format!("{tool} {} didn't happen: {why}", edit.path))));
            } else {
                out.push(Said::Event(Event::Edit(vec![edit])));
            }
        }
        out
    }
}

/// A tool's input on one line: the part a person recognises.
fn detail(input: &Value) -> String {
    let first = ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"]
        .iter()
        .find_map(|k| input[*k].as_str());
    first.and_then(|s| s.lines().next()).unwrap_or_default().to_owned()
}

/// A tool result's content: a string, or text blocks.
fn block_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// The turn's end, as T3 Code's `terminalStatusFromResult` reads it; with what was refused for
/// want of approval first.
fn result(v: &Value) -> Vec<Said> {
    let mut out: Vec<Said> = v["permission_denials"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let tool = d["tool_name"].as_str().unwrap_or("tool");
            let what = detail(&d["tool_input"]);
            Said::Event(Event::Warning(format!("Claude Code declined {tool} {what}").trim_end().to_owned()))
        })
        .collect();
    let aborted = v["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted"));
    let failed = v["is_error"].as_bool() == Some(true) || v["subtype"].as_str().is_some_and(|s| s != "success");
    let ending = if aborted {
        Ending::Stopped
    } else if failed {
        let errors: Vec<&str> = v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let why = v["result"]
            .as_str()
            .map(str::to_owned)
            .filter(|r| !r.is_empty())
            .or_else(|| (!errors.is_empty()).then(|| errors.join("; ")));
        Ending::Failed(
            why.unwrap_or_else(|| format!("Claude Code ended with {}", v["subtype"].as_str().unwrap_or("an error"))),
        )
    } else {
        Ending::Completed
    };
    out.push(Said::TurnEnded(ending));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_prompt_goes_in_as_a_user_message() {
        let mut s = Stream::new("Resolve the conflicts");
        let opening = s.open();
        assert_eq!(opening, [Said::Reply(initialize())]);
        let opened = s.line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}"#);
        let [Said::Reply(line)] = opened.as_slice() else { panic!("one reply: {opened:?}") };
        let v: Value = serde_json::from_str(line).unwrap();
        assert_eq!(
            (v["type"].as_str(), v["message"]["content"].as_str()),
            (Some("user"), Some("Resolve the conflicts"))
        );
    }

    #[test]
    fn a_session_streams_text_tools_and_edits_then_completes() {
        let said = events(&[INIT, READS, "not json", EDIT, EDITED, DONE]);
        assert_eq!(
            said,
            [
                Said::Event(Event::Started { session: "473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9".to_owned() }),
                Said::TurnStarted,
                Said::Event(Event::Text("I'll read both files simultaneously!".to_owned())),
                Said::Event(Event::Tool(Tool { name: "Read".to_owned(), detail: "/tmp/w/package.json".to_owned() })),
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
        let failed = Ending::Failed("Failed to authenticate. API Error: 401 Invalid authentication credentials".into());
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
