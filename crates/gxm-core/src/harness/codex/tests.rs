//! The Codex driver through what its users see: [`Codex::launch`]'s protocol fed frames as
//! `codex app-server` sends them, and [`Codex::probe`] and [`Codex::catalog`] against a `codex`
//! that answers the way the real one does.
//!
//! Frames come from T3 Code's recorded fixtures (`message_steering`, `turn_interrupt`,
//! `tool_call_restricted_granular`, `plan_questions`, `subagent_v2_approval`,
//! `provider_thread_resume`), sanitized and trimmed, with request ids as this driver numbers
//! them: `initialize` 1, the thread 2, config 3, the first turn 4.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::Codex;
use crate::env::Env;
use crate::harness::session::{Protocol, Said};
use crate::harness::{
    Ask, Auth, Catalog, Change, Command, Driver, Ending, Event, FileEdit, Model, RuntimeMode, Start, Tool, Usage,
};

pub(super) const THREAD: &str = "01a0d5ed-65ea-7d42-b8e9-d06f045cfa86";
pub(super) const TURN: &str = "01a0d5ed-670e-7032-9a87-707c736491a6";
/// A subagent's thread and turn, which report on the same connection.
pub(super) const CHILD: &str = "01a0da41-bc86-72e1-a30c-e59a4079f55a";
const CHILD_TURN: &str = "01a0da41-bcb8-7a32-ad7a-f16d41eac795";

const INITIALIZED: &str = r#"{"id":1,"result":{"userAgent":"codex_cli_rs/0.178.0 (Debian 13.0.0; x86_64)","codexHome":"/home/replay-user/.codex","platformFamily":"unix","platformOs":"linux"}}"#;
const OPENED: &str = r#"{"id":2,"result":{"thread":{"id":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","sessionId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","parentThreadId":null,"preview":"","ephemeral":false,"modelProvider":"openai","model":"gpt-6-luna","status":{"type":"idle"},"cwd":"<cwd>","cliVersion":"0.178.0","turns":[]},"model":"gpt-6-luna","modelProvider":"openai","cwd":"<cwd>","approvalPolicy":"untrusted","approvalsReviewer":"user","sandbox":{"type":"readOnly"}}}"#;
const TURN_ANSWER: &str = r#"{"id":4,"result":{"turn":{"id":"01a0d5ed-670e-7032-9a87-707c736491a6","items":[],"itemsView":"notLoaded","status":"inProgress","error":null}}}"#;
const TURN_STARTED: &str = r#"{"method":"turn/started","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turn":{"id":"01a0d5ed-670e-7032-9a87-707c736491a6","items":[],"status":"inProgress","error":null}}}"#;
pub(super) const COMPLETED: &str = r#"{"method":"turn/completed","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turn":{"id":"01a0d5ed-670e-7032-9a87-707c736491a6","items":[],"status":"completed","error":null,"durationMs":9924}}}"#;
const INTERRUPTED: &str = r#"{"method":"turn/completed","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turn":{"id":"01a0d5ed-670e-7032-9a87-707c736491a6","items":[],"status":"interrupted","error":null,"durationMs":1544}}}"#;
const CONFIG_WARNING: &str =
    r#"{"method":"configWarning","params":{"summary":"Codex could not find bubblewrap on PATH.","details":null}}"#;
const COMMAND: &str = r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"exec-1a2d","command":"/bin/zsh -lc \"git status\"","cwd":"<cwd>","status":"inProgress","commandActions":[{"type":"unknown","command":"git status"}]},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","startedAtMs":1}}"#;
const MCP: &str = r#"{"method":"item/started","params":{"item":{"type":"mcpToolCall","id":"mcp-1","server":"github","tool":"search_issues","status":"inProgress","arguments":{}},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","startedAtMs":1}}"#;
const SEARCHED: &str = r#"{"method":"item/completed","params":{"item":{"type":"webSearch","id":"ws-1","query":"codex app-server schema","action":null},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","completedAtMs":1}}"#;
const CHANGING: &str = r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"exec-114e","changes":[{"path":"<cwd>/.codex-probe-write-action.txt","kind":{"type":"add"},"diff":"codex app-server approval fixture.\n"}],"status":"inProgress"},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","startedAtMs":1}}"#;
const CHANGED: &str = r#"{"method":"item/completed","params":{"item":{"type":"fileChange","id":"exec-114e","changes":[{"path":"<cwd>/src/lib.rs","kind":{"type":"update","move_path":null},"diff":"-<<<<<<<\n+fn merged() {}\n"},{"path":"<cwd>/NOTES.md","kind":{"type":"add"},"diff":"notes\n"}],"status":"completed"},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","completedAtMs":1}}"#;
const DECLINED_CHANGE: &str = r#"{"method":"item/completed","params":{"item":{"type":"fileChange","id":"exec-2","changes":[{"path":"<cwd>/x.txt","kind":{"type":"add"},"diff":"x"}],"status":"declined"},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","completedAtMs":1}}"#;
const USAGE: &str = r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","tokenUsage":{"total":{"totalTokens":42877,"inputTokens":42860,"cachedInputTokens":28160,"cacheWriteInputTokens":0,"outputTokens":17,"reasoningOutputTokens":0},"last":{"totalTokens":21450,"inputTokens":21442,"cachedInputTokens":21248,"cacheWriteInputTokens":0,"outputTokens":8,"reasoningOutputTokens":0},"modelContextWindow":258400}}}"#;

pub(super) struct Session {
    pub(super) p: Box<dyn Protocol>,
    pub(super) cwd: String,
    _dir: tempfile::TempDir,
}

impl Session {
    /// What a frame means; `<cwd>` stands for the session's folder.
    pub(super) fn feed(&mut self, frame: &str) -> Vec<Said> {
        let replies = self.p.line(&frame.replace("<cwd>", &self.cwd));
        self.with_defaults(replies)
    }

    pub(super) fn prompt(&mut self, text: &str) -> Vec<Said> {
        let replies = self.p.command(Command::Prompt(text.into()));
        self.with_defaults(replies)
    }

    /// Supply the ordinary empty config. The summary tests exercise the round trip itself.
    fn with_defaults(&mut self, mut replies: Vec<Said>) -> Vec<Said> {
        if let Some(read) = sent(&replies).iter().find(|r| r["method"] == "config/read") {
            replies.retain(|s| !matches!(s, Said::Reply(_) | Said::Alarm(_, _)));
            replies.extend(self.p.line(&json!({"id":read["id"],"result":{"config":{}}}).to_string()));
        }
        replies
    }

    pub(super) fn feed_all(&mut self, frames: &[&str]) -> Vec<Said> {
        frames.iter().flat_map(|f| self.feed(f)).collect()
    }

    /// Up to `turn/start`, which comes back.
    fn open_thread(&mut self) -> Value {
        self.p.open();
        self.feed(INITIALIZED);
        let said = self.feed(OPENED);
        assert_eq!(said.first(), Some(&Said::Event(Event::Started { session: THREAD.to_owned() })), "{said:?}");
        sent(&said).pop().unwrap_or_default()
    }
}

pub(super) fn session(mode: RuntimeMode, with: impl FnOnce(&mut Start)) -> Session {
    let dir = tempfile::tempdir().unwrap();
    let mut start =
        Start { dir: dir.path().to_path_buf(), prompt: "Resolve the conflicts".to_owned(), mode, ..Start::default() };
    with(&mut start);
    let (args, p) = Codex.launch(&start);
    assert_eq!(args, ["app-server"]);
    let cwd = dir.path().canonicalize().unwrap().display().to_string();
    Session { p, cwd, _dir: dir }
}

/// A session whose first turn Codex has named.
pub(super) fn live(mode: RuntimeMode) -> Session {
    let mut s = session(mode, |_| {});
    s.open_thread();
    assert_eq!(s.feed(TURN_ANSWER), [Said::TurnStarted]);
    s
}

/// The lines a protocol writes to Codex, read back.
pub(super) fn sent(said: &[Said]) -> Vec<Value> {
    said.iter().filter_map(|s| if let Said::Reply(l) = s { serde_json::from_str(l).ok() } else { None }).collect()
}

pub(super) fn events(said: &[Said]) -> Vec<Event> {
    said.iter().filter_map(|s| if let Said::Event(e) = s { Some(e.clone()) } else { None }).collect()
}

pub(super) fn warning(text: &str) -> Said {
    Said::Event(Event::Warning(text.to_owned()))
}

/// The one ask in what was said.
pub(super) fn asked(said: &[Said]) -> Ask {
    match said {
        [Said::Event(Event::Ask(a))] => a.clone(),
        _ => panic!("expected one ask: {said:?}"),
    }
}

/// The other frame for the same turn, as a subagent's thread or an older turn sends it.
pub(super) fn elsewhere(frame: &str, thread: &str, turn: &str) -> String {
    frame.replace(THREAD, thread).replace(TURN, turn)
}

#[test]
fn the_opening_prompt_runs_in_a_thread_scoped_to_the_canonical_folder() {
    let mut s = session(RuntimeMode::ApprovalRequired, |st| {
        st.model = Some("gpt-6-luna".to_owned());
        st.effort = Some("high".to_owned());
        st.images = vec![PathBuf::from("/tmp/screenshot.png")];
    });
    let hello = sent(&s.p.open());
    assert_eq!((hello[0]["id"].as_u64(), hello[0]["method"].as_str()), (Some(1), Some("initialize")));
    assert_eq!(hello[0]["params"]["clientInfo"]["name"], "git-ex-machina");

    let opening = sent(&s.feed(INITIALIZED));
    assert_eq!(opening[0], json!({ "method": "initialized" }));
    assert_eq!(opening[1]["method"], "thread/start");
    let thread = json!({ "cwd": s.cwd, "model": "gpt-6-luna", "config": { "model_reasoning_effort": "high" } });
    assert_eq!(opening[1]["params"], thread);

    let said = s.feed(OPENED);
    assert_eq!(said[0], Said::Event(Event::Started { session: THREAD.to_owned() }));
    assert!(!said.contains(&Said::TurnStarted), "a turn Codex hasn't named can't be interrupted yet: {said:?}");
    let turn = &sent(&said)[0];
    assert_eq!((turn["id"].as_u64(), turn["method"].as_str()), (Some(4), Some("turn/start")));
    let input = json!([
        { "type": "text", "text": "Resolve the conflicts" },
        { "type": "localImage", "path": "/tmp/screenshot.png" },
    ]);
    assert_eq!(turn["params"]["input"], input);
    assert_eq!((turn["params"]["threadId"].as_str(), turn["params"]["cwd"].as_str()), (Some(THREAD), Some(&*s.cwd)));
    assert_eq!(
        (turn["params"]["model"].as_str(), turn["params"]["effort"].as_str()),
        (Some("gpt-6-luna"), Some("high"))
    );

    assert_eq!(s.feed(TURN_ANSWER), [Said::TurnStarted]);
    assert!(s.feed(TURN_STARTED).is_empty(), "a turn named twice starts once");
    let stop = sent(&s.p.interrupt());
    assert_eq!(stop[0]["method"], "turn/interrupt");
    assert_eq!(stop[0]["params"], json!({ "threadId": THREAD, "turnId": TURN }));
    assert_eq!(s.feed(r#"{"id":5,"result":{}}"#), []);
    assert_eq!(s.feed(INTERRUPTED), [Said::TurnEnded(Ending::Stopped)]);
}

#[test]
fn runtime_modes_are_codexs_own_policies() {
    let granular = json!({ "granular": {
        "mcp_elicitations": true, "request_permissions": false, "rules": false,
        "sandbox_approval": false, "skill_approval": false,
    }});
    let modes = [
        (RuntimeMode::ApprovalRequired, json!("untrusted"), "user", "readOnly"),
        (RuntimeMode::AutoAcceptEdits, json!("on-request"), "user", "workspaceWrite"),
        (RuntimeMode::Auto, json!("on-request"), "auto_review", "workspaceWrite"),
        (RuntimeMode::FullAccess, granular, "user", "dangerFullAccess"),
    ];
    for (mode, approval, reviewer, sandbox) in modes {
        let turn = session(mode, |_| {}).open_thread();
        let p = &turn["params"];
        assert_eq!(
            (&p["approvalPolicy"], p["approvalsReviewer"].as_str(), p["sandboxPolicy"]["type"].as_str()),
            (&approval, Some(reviewer), Some(sandbox)),
            "{mode:?}"
        );
    }
}

#[test]
fn a_resumed_thread_must_be_the_one_asked_for_in_this_folder() {
    let resumed = "01a0d5ef-62bd-7c20-861b-0528ff7d86bd";
    let mut s =
        session(RuntimeMode::AutoAcceptEdits, |st| st.history = crate::harness::History::Resume(resumed.to_owned()));
    s.p.open();
    let load = &sent(&s.feed(INITIALIZED))[1];
    assert_eq!(load["method"], "thread/resume");
    let p = &load["params"];
    assert_eq!(
        (p["threadId"].as_str(), p["cwd"].as_str(), p["excludeTurns"].as_bool()),
        (Some(resumed), Some(&*s.cwd), Some(true))
    );
    assert_eq!(
        (p["approvalPolicy"].as_str(), p["approvalsReviewer"].as_str(), p["sandbox"].as_str()),
        (Some("on-request"), Some("user"), Some("read-only")),
        "a load is no freer than the mode, before its turn sets it"
    );
    let opened = s.feed(&OPENED.replace(THREAD, resumed));
    assert_eq!(opened[0], Said::Event(Event::Started { session: resumed.to_owned() }));
    assert_eq!(sent(&opened)[0]["params"]["threadId"], resumed);

    let mut other =
        session(RuntimeMode::FullAccess, |st| st.history = crate::harness::History::Resume(resumed.to_owned()));
    other.p.open();
    assert_eq!(sent(&other.feed(INITIALIZED))[1]["params"]["sandbox"], "danger-full-access");
    let failed = other.feed(OPENED);
    assert_eq!(
        failed,
        [Said::TurnEnded(Ending::Failed(format!("Codex opened thread {THREAD}, not {resumed}").into()))]
    );
}

#[test]
fn a_thread_codex_opens_elsewhere_or_not_at_all_fails_the_opening_turn_once() {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.p.open();
    s.feed(INITIALIZED);
    let moved = OPENED.replace("<cwd>", "/somewhere/else");
    let failed = s.feed(&moved);
    assert_eq!(
        failed,
        [Said::TurnEnded(Ending::Failed(format!("Codex opened the thread in /somewhere/else, not {}", s.cwd).into()))]
    );
    assert!(s.feed(TURN_ANSWER).is_empty(), "nothing more happens");
    assert_eq!(s.prompt("again"), [warning("Codex's session didn't start.")]);

    let mut nameless = session(RuntimeMode::ApprovalRequired, |_| {});
    nameless.p.open();
    nameless.feed(INITIALIZED);
    let failed = nameless.feed(r#"{"id":2,"result":{"thread":{"cwd":"<cwd>"},"cwd":"<cwd>"}}"#);
    assert_eq!(failed, [Said::TurnEnded(Ending::Failed("Codex opened no thread".into()))]);

    let mut refused = session(RuntimeMode::ApprovalRequired, |_| {});
    refused.p.open();
    let failed = refused.feed(r#"{"id":1,"error":{"code":-32603,"message":"failed to load config.toml"}}"#);
    assert_eq!(failed, [Said::TurnEnded(Ending::Failed("failed to load config.toml".into()))]);
}

#[test]
fn only_answers_to_what_this_side_asked_count() {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.p.open();
    assert!(s.feed(&INITIALIZED.replace(r#""id":1"#, r#""id":"1""#)).is_empty(), "a string id isn't ours");
    assert!(s.feed(&INITIALIZED.replace(r#""id":1"#, r#""id":7"#)).is_empty(), "an id never used");
    let mut fresh = session(RuntimeMode::ApprovalRequired, |_| {});
    fresh.p.open();
    assert!(fresh.feed(OPENED).is_empty(), "the thread answer before it was asked for");
    assert_eq!(sent(&fresh.feed(INITIALIZED))[1]["method"], "thread/start");
    assert_eq!(events(&fresh.feed(OPENED)), [Event::Started { session: THREAD.to_owned() }]);
    assert!(fresh.feed(OPENED).is_empty(), "an answer counts once");
}

#[test]
fn messages_stream_with_stable_ids_then_end_with_their_final_text() {
    let mut s = live(RuntimeMode::FullAccess);
    let delta = |text: &str| {
        format!(
            r#"{{"method":"item/agentMessage/delta","params":{{"threadId":"{THREAD}","turnId":"{TURN}","itemId":"msg_082e","delta":"{text}"}}}}"#
        )
    };
    let done = |item: &str, text: &str, phase: &str| {
        format!(
            r#"{{"method":"item/completed","params":{{"item":{{"type":"agentMessage","id":"{item}","text":"{text}","phase":"{phase}"}},"threadId":"{THREAD}","turnId":"{TURN}","completedAtMs":1}}}}"#
        )
    };
    let said = s.feed_all(&[
        &delta("ste"),
        &delta("ering"),
        CONFIG_WARNING,
        &done("msg_082e", "steering fixture observed", "final_answer"),
    ]);
    assert_eq!(
        events(&said),
        [
            Event::Delta { item: "msg_082e".to_owned(), text: "ste".to_owned() },
            Event::Delta { item: "msg_082e".to_owned(), text: "ering".to_owned() },
            Event::Message { item: "msg_082e".to_owned(), text: "steering fixture observed".to_owned() },
        ]
    );
    let note = s.feed(&done("msg_08bf", "I will create the requested fixture file.", "commentary"));
    assert_eq!(
        events(&note),
        [Event::Message { item: "msg_08bf".to_owned(), text: "I will create the requested fixture file.".to_owned() }]
    );
    assert!(
        s.feed(&done("msg_empty", "", "final_answer")).is_empty(),
        "an empty message that never streamed says nothing"
    );
    let streamed_empty =
        s.feed_all(&[&delta("x").replace("msg_082e", "msg_gone"), &done("msg_gone", "", "final_answer")]);
    assert_eq!(
        events(&streamed_empty)[1],
        Event::Message { item: "msg_gone".to_owned(), text: String::new() },
        "the preview ends"
    );
}

#[test]
fn tools_edits_usage_and_errors_become_events() {
    let mut s = live(RuntimeMode::FullAccess);
    let said = s.feed_all(&[COMMAND, MCP, SEARCHED, CHANGING, CHANGED, DECLINED_CHANGE, USAGE]);
    let named = |id: &str, n: &str, d: &str| {
        Event::Tool(Tool { id: id.to_owned(), name: n.to_owned(), detail: d.to_owned(), by: None })
    };
    assert_eq!(
        events(&said),
        [
            named("exec-1a2d", "command", "git status"),
            named("mcp-1", "github.search_issues", ""),
            named("ws-1", "web search", "codex app-server schema"),
            Event::Edit(vec![
                FileEdit { path: "src/lib.rs".to_owned(), change: Change::Modified },
                FileEdit { path: "NOTES.md".to_owned(), change: Change::Added },
            ]),
            Event::Usage(Usage { input: 42860, output: 17, cached: 28160, window: Some(258400) }),
        ]
    );
    let error = |retry: bool, message: &str| {
        format!(
            r#"{{"method":"error","params":{{"threadId":"{THREAD}","turnId":"{TURN}","willRetry":{retry},"error":{{"message":"{message}"}}}}}}"#
        )
    };
    assert_eq!(s.feed(&error(true, "Reconnecting 1/5")), [warning("Reconnecting 1/5")]);
    assert!(s.feed(&error(false, "You have hit your usage limit.")).is_empty());
    let failed = s.feed(&COMPLETED.replace(r#""status":"completed""#, r#""status":"failed""#));
    assert_eq!(failed, [Said::TurnEnded(Ending::Failed("You have hit your usage limit.".into()))]);
}

#[test]
fn a_subagents_traffic_and_a_finished_turns_late_words_are_not_this_turns() {
    let mut s = live(RuntimeMode::FullAccess);
    let child = [COMMAND, MCP, CHANGED, USAGE, COMPLETED, TURN_STARTED].map(|f| elsewhere(f, CHILD, CHILD_TURN));
    let late = [COMMAND, CHANGED, USAGE, COMPLETED].map(|f| elsewhere(f, THREAD, "01a0d5ed-0000-old-turn"));
    for frame in child.iter().chain(&late) {
        assert!(s.feed(frame).is_empty(), "not this turn's: {frame}");
    }
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
    assert!(s.feed(COMPLETED).is_empty(), "a turn ends once");
    assert!(s.feed(COMMAND).is_empty(), "nor talks after it ends");
    assert!(s.feed(TURN_STARTED).is_empty(), "nor starts again");
}

#[test]
fn an_idle_conversation_takes_prompts_and_compactions_and_a_live_one_is_steered() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let busy = warning("Codex is working on a turn: steer it, or wait for it to end.");
    assert_eq!(s.prompt("and another"), std::slice::from_ref(&busy));
    assert_eq!(s.p.command(Command::Compact), std::slice::from_ref(&busy));
    let steer = sent(&s.p.command(Command::Steer("Actually, use rebase".to_owned())));
    assert_eq!(steer[0]["method"], "turn/steer");
    let p = json!({ "threadId": THREAD, "expectedTurnId": TURN, "input": [{ "type": "text", "text": "Actually, use rebase" }] });
    assert_eq!(steer[0]["params"], p);
    let refused =
        format!(r#"{{"id":{},"error":{{"code":-32600,"message":"expected turn mismatch"}}}}"#, steer[0]["id"]);
    assert_eq!(
        s.feed(&refused),
        [Said::Event(Event::SteerRejected {
            text: "Actually, use rebase".into(),
            reason: "expected turn mismatch".into(),
        })]
    );
    let changed = events(&s.p.command(Command::SetMode(RuntimeMode::FullAccess)));
    assert_eq!(changed[0], Event::ModeChanged(RuntimeMode::FullAccess));
    assert_eq!(changed[1], Event::Progress("Codex takes the new permissions from its next turn.".to_owned()));
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
    assert_eq!(s.p.command(Command::Steer("late".to_owned())), [warning("No turn is running to steer.")]);

    // The next prompt is a turn of its own, in the mode now chosen.
    let next = sent(&s.prompt("Now run the tests"));
    assert_eq!(next[0]["method"], "turn/start");
    assert_eq!(next[0]["params"]["sandboxPolicy"]["type"], "dangerFullAccess");
    assert_eq!(next[0]["params"]["input"], json!([{ "type": "text", "text": "Now run the tests" }]));
    assert_eq!(s.prompt("twice"), [busy]);
    let second = "01a0d5ed-7777-7032-9a87-707c736491a6";
    let answer = format!(
        r#"{{"id":{},"result":{{"turn":{{"id":"{second}","items":[],"status":"inProgress"}}}}}}"#,
        next[0]["id"]
    );
    assert_eq!(s.feed(&answer), [Said::TurnStarted]);
    assert_eq!(s.feed(&elsewhere(COMPLETED, THREAD, second)), [Said::TurnEnded(Ending::Completed)]);

    // A compaction is a turn Codex names when it starts it.
    let compact = sent(&s.p.command(Command::Compact));
    assert_eq!(
        (compact[0]["method"].as_str(), &compact[0]["params"]),
        (Some("thread/compact/start"), &json!({ "threadId": THREAD }))
    );
    assert!(s.feed(&format!(r#"{{"id":{},"result":{{}}}}"#, compact[0]["id"])).is_empty());
    let compaction = "01a0d5ed-8888-7032-9a87-707c736491a6";
    assert_eq!(s.feed(&elsewhere(TURN_STARTED, THREAD, compaction)), [Said::TurnStarted]);
    let compacted = r#"{"method":"item/completed","params":{"item":{"type":"contextCompaction","id":"cc-1"},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","completedAtMs":1}}"#;
    assert_eq!(
        events(&s.feed(&elsewhere(compacted, THREAD, compaction))),
        [Event::Progress("Compacted the conversation".to_owned())]
    );
    assert_eq!(s.feed(&elsewhere(COMPLETED, THREAD, compaction)), [Said::TurnEnded(Ending::Completed)]);

    // A turn Codex starts by itself (a goal it carries on) is followed, and can be stopped.
    let own = "01a0d5ed-9999-7032-9a87-707c736491a6";
    assert_eq!(s.feed(&elsewhere(TURN_STARTED, THREAD, own)), [Said::TurnStarted]);
    assert_eq!(sent(&s.p.interrupt())[0]["params"]["turnId"], own);
    assert_eq!(s.feed(&elsewhere(INTERRUPTED, THREAD, own)), [Said::TurnEnded(Ending::Stopped)]);

    // A turn Codex won't start ends failed, and the conversation carries on.
    let retry = sent(&s.prompt("once more"));
    let refused =
        format!(r#"{{"id":{},"error":{{"code":-32600,"message":"model gpt-0 is not supported"}}}}"#, retry[0]["id"]);
    assert_eq!(s.feed(&refused), [Said::TurnEnded(Ending::Failed("model gpt-0 is not supported".into()))]);
    assert_eq!(sent(&s.prompt("and again"))[0]["method"], "turn/start");
}

#[test]
fn a_stop_before_codex_names_the_turn_takes_effect_once_it_does() {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.open_thread();
    assert!(s.p.interrupt().is_empty(), "nothing to interrupt yet");
    let said = s.feed(TURN_ANSWER);
    assert_eq!(said[0], Said::TurnStarted);
    assert_eq!(sent(&said)[0]["params"], json!({ "threadId": THREAD, "turnId": TURN }));
    assert_eq!(s.feed(INTERRUPTED), [Said::TurnEnded(Ending::Stopped)]);

    let mut early = session(RuntimeMode::ApprovalRequired, |_| {});
    early.p.open();
    assert!(early.p.interrupt().is_empty());
    early.feed(INITIALIZED);
    let opened = early.feed(OPENED);
    assert_eq!(opened, [Said::Event(Event::Started { session: THREAD.to_owned() }), Said::TurnEnded(Ending::Stopped)]);
    assert!(sent(&opened).is_empty(), "the opening prompt never goes");
}

/// A `codex` on a sandbox's path that answers each request it recognizes with the lines given
/// for it, as the app-server does. Patterns are tried in order, so the more specific goes first.
fn fake(answers: &[(&str, &[&str])]) -> (tempfile::TempDir, Env, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let env = Env::sandbox(home.path(), jiff::Timestamp::UNIX_EPOCH);
    let bin = home.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cases: String = answers
        .iter()
        .map(|(pattern, lines)| {
            let prints: String = lines.iter().map(|l| format!("      printf '%s\\n' '{l}'\n")).collect();
            format!("    *'{pattern}'*)\n{prints}      ;;\n")
        })
        .collect();
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && {{ echo 'codex-cli 0.178.0'; exit 0; }}\nwhile IFS= read -r line; do\n  case \"$line\" in\n{cases}  esac\ndone\n"
    );
    let program = bin.join("codex");
    // A shell writes it, not this process. Another test's fork could otherwise still hold this
    // process's write handle when the probe runs it, and Linux won't run a file open for writing.
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(&program)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut sh.stdin.take().unwrap(), script.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success(), "couldn't write the fake codex");
    (home, env, program)
}

const HELLO: (&str, &[&str]) = ("\"method\":\"initialize\"", &[INITIALIZED]);

#[test]
fn the_probe_signs_in_only_on_an_account_codex_names() {
    let probe = |account: &str| {
        let (_home, env, program) = fake(&[HELLO, ("\"method\":\"account/read\"", &[account])]);
        Codex.probe(&env, &program)
    };
    let chatgpt = probe(
        r#"{"id":2,"result":{"account":{"type":"chatgpt","email":"ana@example.com","planType":"plus"},"requiresOpenaiAuth":true}}"#,
    );
    assert_eq!(
        (chatgpt.version.as_deref(), &chatgpt.auth),
        (Some("0.178.0"), &Auth::SignedIn(Some("ana@example.com".to_owned())))
    );
    assert!(chatgpt.usable());
    let key = probe(r#"{"id":2,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}"#);
    assert_eq!(key.auth, Auth::SignedIn(Some("OpenAI API key".to_owned())));
    let other_provider = probe(r#"{"id":2,"result":{"account":null,"requiresOpenaiAuth":false}}"#);
    assert_eq!(other_provider.auth, Auth::SignedIn(None));
    let out = probe(r#"{"id":2,"result":{"account":null,"requiresOpenaiAuth":true}}"#);
    assert_eq!((&out.auth, out.problem.as_deref()), (&Auth::SignedOut, Some(super::SIGNED_OUT)));

    let refused = probe(r#"{"id":2,"error":{"code":-32603,"message":"failed to read auth.json: permission denied"}}"#);
    assert_eq!(refused.auth, Auth::Unknown, "an error is no sign-in");
    assert_eq!(
        refused.problem.as_deref(),
        Some("Codex app-server provider probe failed: failed to read auth.json: permission denied.")
    );
    assert!(!refused.usable());
    let garbled = probe(r#"{"id":2,"result":{"account":{"email":"ana@example.com"}}}"#);
    assert_eq!((&garbled.auth, garbled.usable()), (&Auth::Unknown, false));

    // An answer to something it wasn't asked doesn't count, and a server's request isn't an answer.
    let (_home, env, program) = fake(&[
        HELLO,
        (
            "\"method\":\"account/read\"",
            &[
                r#"{"id":7,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":true}}"#,
                r#"{"id":2,"method":"item/tool/requestUserInput","params":{}}"#,
                r#"{"id":2,"result":{"account":null,"requiresOpenaiAuth":true}}"#,
            ],
        ),
    ]);
    assert_eq!(Codex.probe(&env, &program).auth, Auth::SignedOut);
}

#[test]
fn the_catalog_lists_every_model_page_and_the_modes_codex_allows() {
    let page = |id: u64, models: &str, next: &str| {
        format!(r#"{{"id":{id},"result":{{"data":[{models}],"nextCursor":{next}}}}}"#)
    };
    let luna = r#"{"id":"gpt-6-luna","model":"gpt-6-luna","displayName":"GPT-6 Luna","description":"fast","hidden":false,"isDefault":false,"defaultReasoningEffort":"medium","supportedReasoningEfforts":[{"reasoningEffort":"low","description":"l"},{"reasoningEffort":"medium","description":"m"}]}"#;
    let hidden = r#"{"id":"gpt-internal","model":"gpt-internal","displayName":"Internal","description":"","hidden":true,"isDefault":false,"defaultReasoningEffort":"low","supportedReasoningEfforts":[]}"#;
    let terra = r#"{"id":"gpt-5.6-terra","model":"gpt-5.6-terra","displayName":"GPT-5.6 Terra","description":"deep","hidden":false,"isDefault":true,"defaultReasoningEffort":"high","supportedReasoningEfforts":[{"reasoningEffort":"high","description":"h"},{"reasoningEffort":"xhigh","description":"x"}]}"#;
    let first = page(3, &format!("{luna},{hidden}"), r#""page-2""#);
    let second = page(4, terra, "null");
    let required = r#"{"id":2,"result":{"requirements":{"allowedSandboxModes":["read-only","workspace-write"]}}}"#;
    let (_home, env, program) = fake(&[
        HELLO,
        ("\"method\":\"configRequirements/read\"", &[required]),
        ("\"cursor\":\"page-2\"", &[&second]),
        ("\"method\":\"model/list\"", &[&first]),
    ]);
    let catalog = Codex.catalog(&env, &program).unwrap();
    let model = |id: &str, name: &str, efforts: &[&str]| Model {
        id: id.to_owned(),
        name: name.to_owned(),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
    };
    assert_eq!(
        catalog,
        Catalog {
            models: vec![
                model("gpt-5.6-terra", "GPT-5.6 Terra", &["high", "xhigh"]),
                model("gpt-6-luna", "GPT-6 Luna", &["low", "medium"]),
            ],
            modes: vec![RuntimeMode::ApprovalRequired, RuntimeMode::AutoAcceptEdits, RuntimeMode::Auto],
        }
    );

    let unrequired = r#"{"id":2,"error":{"code":-32601,"message":"method not found"}}"#;
    let (_home, env, program) = fake(&[
        HELLO,
        ("\"method\":\"configRequirements/read\"", &[unrequired]),
        ("\"method\":\"model/list\"", &[&page(3, luna, "null")]),
    ]);
    assert_eq!(Codex.catalog(&env, &program).map(|c| c.modes), Ok(RuntimeMode::ALL.to_vec()));

    let (_home, env, program) = fake(&[
        HELLO,
        ("\"method\":\"configRequirements/read\"", &[required]),
        ("\"method\":\"model/list\"", &[r#"{"id":3,"error":{"code":-32603,"message":"not signed in"}}"#]),
    ]);
    assert_eq!(Codex.catalog(&env, &program), Err("Codex couldn't list its models: not signed in".to_owned()));
}

#[test]
fn a_fork_uses_the_native_turn_as_its_boundary_and_must_get_a_new_id() {
    let mut original = live(RuntimeMode::ApprovalRequired);
    original.feed(COMPLETED);
    assert_eq!(original.p.checkpoint(), Some(TURN));
    let fork = || {
        session(RuntimeMode::ApprovalRequired, |start| {
            start.history = crate::harness::History::Fork { session: THREAD.into(), through: Some(TURN.into()) };
        })
    };
    let mut s = fork();
    s.p.open();
    let request = &sent(&s.feed(INITIALIZED))[1];
    assert_eq!(request["method"], "thread/fork");
    assert_eq!(request["params"]["threadId"], THREAD);
    assert_eq!(request["params"]["lastTurnId"], TURN);
    assert!(matches!(&s.feed(OPENED)[..], [Said::TurnEnded(Ending::Failed(_))]));
    let mut other = fork();
    other.p.open();
    other.feed(INITIALIZED);
    let opened = other.feed(&OPENED.replace(THREAD, CHILD));
    assert_eq!(sent(&opened)[0]["params"]["threadId"], CHILD);
}

#[test]
fn an_account_restricting_approvals_is_not_offered_every_mode() {
    let rules = json!({"requirements":{"allowedApprovalPolicies":["on-request"],"allowedSandboxModes":["workspace-write","danger-full-access"]}});
    assert_eq!(super::allowed_modes(&rules), Some(vec![RuntimeMode::AutoAcceptEdits, RuntimeMode::Auto]));
    assert_eq!(super::allowed_modes(&json!({"requirements":{"allowedSandboxModes":[]}})), Some(Vec::new()));
}

mod inspection;

mod effort;
mod summary;
mod tools;

#[test]
fn codex_can_reject_a_sign_in_or_limit_before_a_turn_starts() {
    use crate::harness::{Cause, Failure};
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.p.open();
    s.feed(INITIALIZED);
    let denied = s.feed(
        r#"{"id":2,"error":{"code":-32603,"message":"Request refused","data":{"codexErrorInfo":"unauthorized"}}}"#,
    );
    assert_eq!(denied, [Said::TurnEnded(Ending::Failed(Failure::new(Cause::SignIn, "Request refused")))]);
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.open_thread();
    let limited = s.feed(r#"{"id":4,"error":{"code":-32603,"message":"Request refused","data":{"codexErrorInfo":"usageLimitExceeded"}}}"#);
    assert_eq!(
        limited,
        [Said::TurnEnded(Ending::Failed(Failure::new(Cause::Limit { reset: None }, "Request refused")))]
    );
    assert_eq!(sent(&s.prompt("Try again"))[0]["method"], "turn/start");
}
