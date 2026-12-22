//! A turn's tools, reasoning and notices as Codex reports them, then a subagent's. Frames follow
//! the app-server's v2 schema; ids and text are made up.

use super::*;
use crate::harness::{Notice, ToolEnd, ToolStatus};

fn note(method: &str, mut params: Value) -> String {
    params["threadId"] = json!(THREAD);
    if params.get("turnId").is_none() {
        params["turnId"] = json!(TURN);
    }
    json!({ "method": method, "params": params }).to_string()
}

fn command(id: &str, status: &str, exit: Option<i32>, output: &str) -> Value {
    json!({"type":"commandExecution","id":id,"command":"/bin/zsh -lc \"cargo test\"","cwd":"/w","status":status,
        "exitCode":exit,"aggregatedOutput":output,"commandActions":[{"type":"unknown","command":"cargo test"}]})
}

fn ended(said: &[Said]) -> Vec<ToolEnd> {
    events(said).into_iter().filter_map(|e| if let Event::ToolEnded(end) = e { Some(end) } else { None }).collect()
}

fn lines(said: &[Said]) -> Vec<String> {
    events(said).iter().filter_map(Event::transcript_line).collect()
}

#[test]
fn a_turns_tools_say_how_they_ended_and_only_reasoning_summaries_are_read() {
    let mut s = session(RuntimeMode::Auto, |_| {});
    let turn = s.open_thread();
    assert_eq!(turn["params"]["summary"], "auto", "summaries are asked for whatever the catalogue's default");
    s.feed(TURN_ANSWER);

    // Codex reasons: its published summary is shown once the item ends, the raw reasoning never.
    let summary =
        |delta: &str| note("item/reasoning/summaryTextDelta", json!({"itemId":"rs_1","summaryIndex":0,"delta":delta}));
    let thinking = s.feed_all(&[
        &summary("**Running the tests**\n\nI'll run "),
        &summary("cargo test first."),
        &note("item/reasoning/textDelta", json!({"itemId":"rs_1","contentIndex":0,"delta":"private chain of thought"})),
        &note(
            "item/completed",
            json!({"item":{"type":"reasoning","id":"rs_1","summary":[],"content":["private chain of thought"]}}),
        ),
    ]);
    assert_eq!(
        events(&thinking),
        [Event::Thinking { item: "rs_1:0".into(), text: "**Running the tests**\n\nI'll run cargo test first.".into() }]
    );
    assert_eq!(lines(&thinking), ["∴ Running the tests"]);

    // A command streams whole, scrubbed lines as it runs, and its end keeps the tail.
    let started = s.feed(&note("item/started", json!({"item":command("exec-1","inProgress",None,"")})));
    assert_eq!(lines(&started), ["→ command: cargo test"]);
    let delta = |text: &str| note("item/commandExecution/outputDelta", json!({"itemId":"exec-1","delta":text}));
    let streamed = s.feed_all(&[
        &delta("running 2 tests\ntest a ... "),
        &delta("ok\n\u{1b}[31mGITHUB_TOKEN=ghp_0123456789abcdefABCDEF\u{1b}[0m\n"),
    ]);
    assert_eq!(
        events(&streamed),
        [
            Event::ToolOutput { id: "exec-1".into(), text: "running 2 tests".into() },
            Event::ToolOutput { id: "exec-1".into(), text: "test a ... ok\nGITHUB_TOKEN=[redacted]".into() },
        ]
    );
    assert!(lines(&streamed).is_empty(), "a preview isn't part of the transcript");
    let output = "running 2 tests\ntest a ... ok\ntest b ... FAILED\nerror: test failed, to rerun pass `--lib`\n";
    let failed = s.feed(&note("item/completed", json!({"item":command("exec-1","failed",Some(101),output)})));
    let [end] = &ended(&failed)[..] else { panic!("one end: {failed:?}") };
    assert_eq!((end.tool.id.as_str(), &end.status), ("exec-1", &ToolStatus::Failed { exit: Some(101), error: None }));
    assert_eq!(
        lines(&failed),
        [
            "✗ command: cargo test · exit code 101\n  test a ... ok\n  test b ... FAILED\n  error: test failed, to rerun pass `--lib`"
        ]
    );

    // Auto-review refuses a command: the command's end says why. A refusal with no item says so at once.
    let review = |target: Value, action: Value| {
        note(
            "item/autoApprovalReview/completed",
            json!({"reviewId":"r","targetItemId":target,"action":action,
            "decisionSource":"agent","startedAtMs":1,"completedAtMs":2,
            "review":{"status":"denied","rationale":"It deletes the build cache (password=hunter2).","riskLevel":"high"}}),
        )
    };
    assert!(
        s.feed(&review(
            json!("exec-2"),
            json!({"type":"command","command":"rm -rf target","cwd":"/w","source":"agent"})
        ))
        .is_empty()
    );
    let network = s.feed(&review(
        Value::Null,
        json!({"type":"networkAccess","host":"evil.test","port":443,"protocol":"https","target":"evil.test"}),
    ));
    assert_eq!(
        network,
        [warning("Auto-review refused network access to evil.test: It deletes the build cache (password=[redacted]).")]
    );
    let refused = s.feed(&note("item/completed", json!({"item":command("exec-2","declined",None,"")})));
    assert_eq!(
        lines(&refused),
        ["✗ command: cargo test · declined: Auto-review: It deletes the build cache (password=[redacted])."]
    );

    // One the person declined, one that worked: nothing more to say about either.
    let quiet = s.feed_all(&[
        &note("item/completed", json!({"item":command("exec-3","declined",None,"")})),
        &note("item/completed", json!({"item":command("exec-4","completed",Some(0),"ok")})),
    ]);
    let statuses: Vec<ToolStatus> = ended(&quiet).into_iter().map(|e| e.status).collect();
    assert_eq!(statuses, [ToolStatus::Declined { why: None }, ToolStatus::Completed]);
    assert!(lines(&quiet).is_empty());

    // An MCP call that failed says the server's error.
    let mcp = s.feed(&note(
        "item/completed",
        json!({"item":{"type":"mcpToolCall","id":"mcp-1","server":"github",
        "tool":"search_issues","status":"failed","arguments":{},"error":{"message":"rate limited"},"result":null}}),
    ));
    assert_eq!(lines(&mcp), ["✗ github.search_issues · failed: rate limited"]);
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
    assert!(s.feed(&delta("late\n")).is_empty(), "a turn that's over streams nothing");
}

#[test]
fn notices_are_told_once_for_the_session_and_a_subagents_tools_as_its_own() {
    let mut s = session(RuntimeMode::FullAccess, |_| {});
    s.p.open();
    s.feed(INITIALIZED);
    let mcp = |thread: &str, status: &str, error: Value, reason: Value| {
        json!({"method":"mcpServer/startupStatus/updated","params":{"threadId":thread,"name":"github","status":status,
            "error":error,"failureReason":reason}})
        .to_string()
    };
    let expired =
        mcp(THREAD, "failed", json!("token ghp_0123456789abcdefABCDEF expired"), json!("reauthenticationRequired"));
    assert!(s.feed(&expired).is_empty(), "held until Codex names the thread");
    let opened = s.feed(OPENED);
    let told = Event::Notice(Notice::McpUnavailable {
        server: "github".into(),
        why: "token [redacted] expired".into(),
        fix: "Sign in with `codex mcp login github`, then start a new session.".into(),
    });
    assert_eq!(
        told.line(),
        "! MCP server github didn't start: token [redacted] expired. Sign in with `codex mcp login github`, then start a new session."
    );
    assert_eq!(events(&opened)[1..], *std::slice::from_ref(&told));
    assert!(s.feed(&expired).is_empty(), "a reload doesn't repeat it");
    assert!(s.feed(&mcp(CHILD, "failed", json!("boom"), Value::Null)).is_empty(), "nor does a subagent's copy");
    s.feed(&mcp(THREAD, "ready", Value::Null, Value::Null));
    assert_eq!(events(&s.feed(&expired)), [told], "it's news again once the server had started");
    // A hook that runs as the session starts belongs to no turn.
    let session_hook = json!({"method":"hook/completed","params":{"threadId":THREAD,"turnId":null,"run":{"id":"h0",
        "eventName":"sessionStart","source":"user","status":"completed","entries":[{"kind":"warning","text":"no notes"}],
        "displayOrder":0,"executionMode":"sync","handlerType":"command","scope":"thread",
        "sourcePath":"/h/.codex/hooks.json","startedAt":1}}});
    assert_eq!(lines(&s.feed(&session_hook.to_string())), ["! The SessionStart (user) hook: no notes"]);
    s.feed(TURN_ANSWER);

    let rerouted = s.feed(&note(
        "model/rerouted",
        json!({"fromModel":"gpt-6","toModel":"gpt-6-mini","reason":"highRiskCyberActivity"}),
    ));
    assert_eq!(
        lines(&rerouted),
        ["! The model changed from gpt-6 to gpt-6-mini: Codex flagged the request as high-risk cyber activity"]
    );
    let hook = |status: &str, kind: &str, text: &str| {
        note(
            "hook/completed",
            json!({"run":{"id":"h","eventName":"stop","source":"project","status":status,
            "entries":[{"kind":kind,"text":text}],"displayOrder":0,"executionMode":"sync","handlerType":"command",
            "scope":"turn","sourcePath":"/w/.codex/hooks.json","startedAt":1}}),
        )
    };
    assert_eq!(
        lines(&s.feed(&hook("completed", "warning", "lint is slow"))),
        ["! The Stop (project) hook: lint is slow"]
    );
    assert_eq!(
        lines(&s.feed(&hook("stopped", "stop", "tests must pass first"))),
        ["! The Stop (project) hook stopped the agent: tests must pass first"]
    );
    assert!(s.feed(&hook("completed", "context", "added context")).is_empty());

    // Ada, a subagent: what its tools do is told as hers; its turn is hers alone.
    let child = |method: &str, params: Value| json!({"method":method,"params":params}).to_string();
    s.feed(&child("thread/started", json!({"thread":{"id":CHILD,"parentThreadId":THREAD,"agentNickname":"Ada"}})));
    s.feed(&child("turn/started", json!({"threadId":CHILD,"turn":{"id":"child-turn"}})));
    let hers = |method: &str, mut params: Value| {
        params["threadId"] = json!(CHILD);
        params["turnId"] = json!("child-turn");
        child(method, params)
    };
    let work = s.feed_all(&[
        &hers("item/started", json!({"item":command("exec-9","inProgress",None,"")})),
        &hers("item/commandExecution/outputDelta", json!({"itemId":"exec-9","delta":"compiling\n"})),
        &hers(
            "item/completed",
            json!({"item":command("exec-9","failed",Some(1),"compiling\nerror[E0425]: cannot find value")}),
        ),
        &hers("warning", json!({"message":"Ada hit a slow disk"})),
        &hers("model/rerouted", json!({"fromModel":"gpt-6","toModel":"gpt-6-mini","reason":"highRiskCyberActivity"})),
        &hers("item/agentMessage/delta", json!({"itemId":"m","delta":"her words reach the parent as a result"})),
        &hers("thread/tokenUsage/updated", json!({"tokenUsage":{"total":{"inputTokens":9}}})),
    ]);
    assert_eq!(
        lines(&work),
        [
            "  Ada → command: cargo test",
            "  Ada ✗ command: cargo test · exit code 1\n    compiling\n    error[E0425]: cannot find value",
            "! Ada: Ada hit a slow disk",
            "! Ada's model changed from gpt-6 to gpt-6-mini: Codex flagged the request as high-risk cyber activity",
        ]
    );
    assert!(matches!(&events(&work)[1], Event::ToolOutput { id, .. } if id == "exec-9"));
    let done = note(
        "item/completed",
        json!({"item":{"type":"subAgentActivity","id":"act-2","kind":"completed","agentPath":"/root/ada","agentThreadId":CHILD}}),
    );
    assert_eq!(lines(&s.feed(&done)), ["· Ada finished"]);
    assert!(s.feed(&done).is_empty(), "told once");
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
}
