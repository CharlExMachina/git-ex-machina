//! A script runs an agent and reads how it ended from the exit status: 75 when a usage or rate
//! limit stopped it, 77 when its provider rejected the sign-in, 1 for any other failure. The
//! agents here are fake `claude` and `codex` executables that speak the real wire formats.

use std::process::{Command, Output};

use gxm_world::World;

fn gxm(w: &World, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gxm"))
        .args(args)
        .envs(w.env().child_vars())
        .current_dir(w.code())
        .output()
        .unwrap_or_else(|e| panic!("start gxm: {e}"))
}

fn said(out: &Output) -> (String, String) {
    (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// Claude Code that answers each prompt with these frames, then exits.
fn claude(w: &World, frames: &[&str]) {
    let lines: String = frames.iter().map(|f| format!("      printf '%s\\n' '{f}'\n")).collect();
    w.install_tool(
        "claude",
        &format!(
            r#"#!/bin/sh
case "$1" in
  --version) echo "2.1.111 (Claude Code)"; exit 0 ;;
  auth) echo '{{"loggedIn":true,"authMethod":"claude.ai","email":"ana@example.com"}}'; exit 0 ;;
esac
while IFS= read -r line; do
  case "$line" in
    *'"subtype":"initialize"'*) echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"gxm-initialize","response":{{}}}}}}' ;;
    *'"type":"user"'*)
      printf '%s\n' '{{"type":"system","subtype":"init","session_id":"limited-1"}}'
{lines}      exit 0 ;;
  esac
done
"#
        ),
    );
}

/// Codex whose turn sends these notifications once it starts, then waits for more.
fn codex(w: &World, notes: &[String]) {
    let lines: String = notes.iter().map(|n| format!("      printf '%s\\n' '{n}'\n")).collect();
    let reply = |result: &str| format!(r#"printf '%s%s%s\n' '{{"id":' "$id" ',"result":{result}}}'"#);
    w.install_tool(
        "codex",
        &format!(
            r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 0.156.1"; exit 0 ;;
  app-server) ;;
  *) exit 2 ;;
esac
while IFS= read -r line; do
  id=${{line#*\"id\":}}; id=${{id%%,*}}
  case "$line" in
    *'"method":"initialize"'*) {init} ;;
    *'"method":"account/read"'*) {account} ;;
    *'"method":"configRequirements/read"'*) {requirements} ;;
    *'"method":"model/list"'*) {models} ;;
    *'"method":"config/read"'*) {config} ;;
    *'"method":"thread/start"'*) {thread} ;;
    *'"method":"turn/start"'*)
      {turn}
{lines}      ;;
  esac
done
"#,
            init = reply(r#"{"userAgent":"codex_cli_rs/0.156.1 (Ubuntu 24.4.0; x86_64)","platformFamily":"unix","platformOs":"linux"}"#),
            account = reply(r#"{"account":{"type":"chatgpt","email":"ana@example.com","planType":"plus"},"requiresOpenaiAuth":true}"#),
            requirements = reply(r#"{"requirements":null}"#),
            models = reply(r#"{"data":[{"model":"gpt-6","isDefault":true,"displayName":"GPT-6","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}],"nextCursor":null}"#),
            config = reply(r#"{"config":{}}"#),
            thread = reply(r#"{"thread":{"id":"thread-1","cwd":"'"$PWD"'","turns":[]},"approvalPolicy":"untrusted"}"#),
            turn = reply(r#"{"turn":{"id":"turn-1","items":[],"status":"inProgress","error":null}}"#),
        ),
    );
}

fn note(method: &str, params: &str) -> String {
    format!(r#"{{"method":"{method}","params":{params}}}"#)
}

fn codex_error(retry: bool, info: &str, message: &str) -> String {
    note(
        "error",
        &format!(
            r#"{{"threadId":"thread-1","turnId":"turn-1","willRetry":{retry},"error":{{"message":"{message}","codexErrorInfo":{info}}}}}"#
        ),
    )
}

fn codex_failed(info: &str, message: &str) -> String {
    note(
        "turn/completed",
        &format!(
            r#"{{"threadId":"thread-1","turn":{{"id":"turn-1","items":[],"status":"failed","error":{{"message":"{message}","codexErrorInfo":{info}}}}}}}"#
        ),
    )
}

#[test]
fn a_script_tells_a_limit_from_a_rejected_sign_in_and_from_any_other_failure() {
    let w = World::new();

    // Claude Code's account is blocked: the run says so once, with when it lifts, and exits 75.
    let limited = "You have hit your limit";
    claude(
        &w,
        &[
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","resetsAt":1893456000},"session_id":"limited-1"}"#,
            &format!(
                r#"{{"type":"assistant","message":{{"id":"m","model":"<synthetic>","content":[{{"type":"text","text":"{limited}"}}]}},"error":"rate_limit","session_id":"limited-1"}}"#
            ),
            &format!(
                r#"{{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"terminal_reason":"api_error","result":"{limited}","session_id":"limited-1"}}"#
            ),
        ],
    );
    let run = gxm(&w, &["agents", "run", "--agent", "claude-code", "Resolve the conflicts"]);
    let (stdout, stderr) = said(&run);
    assert_eq!(run.status.code(), Some(75), "{stdout}{stderr}");
    assert_eq!(stdout.matches(limited).count(), 1, "{stdout}");
    assert!(stdout.ends_with(&format!("✗ limit reached: {limited} · resets 2030-01-01 00:00 UTC\n")), "{stdout}");
    assert_eq!(stderr, "gxm: Claude Code reached a usage limit\n");

    // Any other failure is still 1.
    claude(
        &w,
        &[
            r#"{"type":"result","subtype":"success","is_error":true,"api_error_status":500,"terminal_reason":"api_error","result":"API Error: 500 Internal server error","session_id":"limited-1"}"#,
        ],
    );
    let broken = gxm(&w, &["agents", "run", "--agent", "claude-code", "Resolve the conflicts"]);
    let (stdout, stderr) = said(&broken);
    assert_eq!(broken.status.code(), Some(1), "{stdout}{stderr}");
    assert!(stdout.ends_with("✗ failed: API Error: 500 Internal server error\n"), "{stdout}");

    // Codex retries on a rate limit, then its sign-in is refused: a chat no one types into ends 77.
    codex(
        &w,
        &[
            codex_error(true, r#""rateLimitExceeded""#, "Reconnecting... 1/5"),
            codex_error(false, r#""unauthorized""#, "Your access token could not be refreshed."),
            codex_failed(r#""unauthorized""#, "Your access token could not be refreshed."),
        ],
    );
    let chat = gxm(&w, &["agents", "chat", "--agent", "codex", "Fix it"]);
    let (stdout, stderr) = said(&chat);
    assert_eq!(chat.status.code(), Some(77), "{stdout}{stderr}");
    assert!(stdout.contains("! Reconnecting... 1/5\n"), "a retry is news: {stdout}");
    assert!(
        stdout.contains(
            "✗ sign-in rejected: Your access token could not be refreshed.\n  sign in again with: gxm agents login codex --profile 'Default'\n"
        ),
        "{stdout}"
    );
    assert_eq!(stderr, "gxm: Codex needs you to sign in again\n");

    // Codex names a usage limit: a run exits 75.
    codex(&w, &[codex_failed(r#""usageLimitExceeded""#, "You have hit your usage limit.")]);
    let run = gxm(&w, &["agents", "run", "--agent", "codex", "Fix it"]);
    let (stdout, stderr) = said(&run);
    assert_eq!(run.status.code(), Some(75), "{stdout}{stderr}");
    assert!(stdout.ends_with("✗ limit reached: You have hit your usage limit.\n"), "{stdout}");
}

#[test]
fn resume_and_fork_verify_scope_before_a_provider_receives_the_prompt() {
    use gxm_world::fixtures::agents;

    let w = World::new();
    for name in ["atlas-web", "other"] {
        std::fs::create_dir_all(w.code().join(name)).unwrap_or_else(|e| panic!("test folder: {e}"));
    }
    agents::codex_chat(&w);
    agents::claude_chat(&w);
    for (name, command, option, dir) in [
        ("codex", "run", "--resume", "other"),
        ("codex", "chat", "--fork", "other"),
        ("claude-code", "run", "--resume", "other"),
        ("claude-code", "chat", "--fork", "other"),
    ] {
        let output =
            gxm(&w, &["agents", command, "--agent", name, "--in", dir, option, "earlier", "private follow-up"]);
        let (stdout, stderr) = said(&output);
        assert!(
            !output.status.success() && stderr.contains("folder and profile"),
            "{name} {option}: {stdout} {stderr}"
        );
        assert!(!stdout.contains("started session") && !stdout.contains("private follow-up"));
    }
    let invalid = gxm(
        &w,
        &[
            "agents",
            "run",
            "--agent",
            "codex",
            "--in",
            "atlas-web",
            "--fork",
            "earlier",
            "--through",
            "does-not-exist",
            "private follow-up",
        ],
    );
    assert!(!invalid.status.success() && said(&invalid).1.contains("checkpoint"), "{invalid:?}");
    let valid = gxm(
        &w,
        &[
            "agents",
            "run",
            "--agent",
            "codex",
            "--in",
            "atlas-web",
            "--fork",
            "earlier",
            "--through",
            "at-cache",
            "Continue",
        ],
    );
    assert!(valid.status.success() && said(&valid).0.contains("selected checkpoint"), "{valid:?}");
}

const START_TASK: &str =
    r#"{"type":"system","subtype":"task_started","task_id":"b1","task_type":"local_bash","description":"Run tests"}"#;
const FIRST_RESULT: &str = r#"{"type":"result","subtype":"success","result":"Started in background"}"#;

#[test]
fn a_run_and_a_piped_chat_wait_for_the_reply_after_a_background_task() {
    let w = World::new();
    claude(
        &w,
        &[
            START_TASK,
            FIRST_RESULT,
            r#"{"type":"system","subtype":"task_updated","task_id":"b1","patch":{"status":"completed"}}"#,
            r#"{"type":"system","subtype":"task_notification","task_id":"b1","status":"completed","summary":"Suite finished"}"#,
            r#"{"type":"system","subtype":"init","session_id":"limited-1"}"#,
            r#"{"type":"result","subtype":"success","result":"Everything passed"}"#,
        ],
    );
    for mode in ["run", "chat"] {
        let out = gxm(&w, &["agents", mode, "--agent", "claude-code", "Test it"]);
        let (text, err) = said(&out);
        assert!(out.status.success(), "{mode}: {text} {err}");
        assert!(text.contains("Started in background"), "{text}");
        assert!(text.contains("Everything passed"), "{mode}: {text}");
        assert_eq!(text.matches("Task b1 completed: Suite finished").count(), 1, "{text}");
        assert!(!text.split_once("Everything passed").unwrap().0.contains("✓ done"), "{text}");
    }
}

#[test]
fn an_agent_that_exits_early_does_not_report_success_with_a_running_task() {
    let w = World::new();
    claude(&w, &[START_TASK, FIRST_RESULT]);
    for mode in ["run", "chat"] {
        let out = gxm(&w, &["agents", mode, "--agent", "claude-code", "Test it"]);
        let (text, err) = said(&out);
        assert_eq!(out.status.code(), Some(1), "{mode}: {text} {err}");
        assert!(format!("{text}{err}").contains("background"), "{text} {err}");
    }
}

#[test]
fn an_agents_words_cannot_control_the_terminal_through_an_error() {
    let w = World::new();
    w.install_tool(
        "codex",
        r#"#!/bin/sh
case "$1" in --version) echo "codex-cli 0.156.1"; exit 0 ;; esac
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%,*}
  case "$line" in
    *'"method":"initialize"'*) printf '%s%s%s\n' '{"id":' "$id" ',"result":{"userAgent":"codex/0.156.1"}}' ;;
    *'"method":"account/read"'*) printf '%s%s%s\n' '{"id":' "$id" ',"error":{"code":-1,"message":"\u001b]0;owned\u0007cleared"}}' ;;
    *'"method":"model/list"'*) printf '%s%s%s\n' '{"id":' "$id" ',"error":{"code":-1,"message":"\u001b]52;c;cm0gLXJm\u0007cleared"}}' ;;
  esac
done
"#,
    );
    for args in [&["agents", "models", "codex"][..], &["agents", "run", "--agent", "codex", "hi"][..]] {
        let out = gxm(&w, args);
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("cleared"), "{args:?} says why: {err}");
        assert!(!err.contains(|c: char| c.is_control() && c != '\n'), "{args:?} wrote a control character: {err:?}");
    }
}
