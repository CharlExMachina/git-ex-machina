use gxm_core::harness::{
    Answer, ApprovalKind, Ask, AskId, Cause, Choice, Failure, Grants, Notice, Question, Request, TaskUpdate, Tool,
    ToolEnd, ToolStatus,
};

use super::*;

/// What the inputs print, and what else they do.
fn feed(t: &mut Run, inputs: Vec<Input>) -> (String, Vec<Out>) {
    let (mut text, mut acts) = (String::new(), Vec::new());
    for out in inputs.into_iter().flat_map(|i| t.step(i)) {
        match out {
            Out::Print(p) => text.push_str(&p),
            other => acts.push(other),
        }
    }
    (text, acts)
}

fn run(agent: Harness, interactive: bool) -> Run {
    Run::new(&Profile::default_for(agent), interactive)
}

fn ev(e: Event) -> Input {
    Input::Event(e)
}

fn typed(line: &str) -> Input {
    Input::Line(line.to_owned())
}

fn approval(detail: &str, allow_session: bool) -> Ask {
    let request = Request::Approval {
        kind: ApprovalKind::Command,
        detail: detail.to_owned(),
        grants: Grants::with_session(allow_session),
    };
    Ask { id: AskId::fresh(), request }
}

fn exited(message: &str, status: u8) -> Failed {
    Failed { message: message.to_owned(), status }
}

fn started() -> Input {
    ev(Event::Started { session: "s-1".to_owned() })
}

#[test]
fn a_run_streams_its_messages_once_and_ends() {
    let mut t = run(Harness::Codex, true);
    let delta = |text: &str| ev(Event::Delta { item: "m1".to_owned(), text: text.to_owned() });
    let command = |id: &str, detail: &str| Tool {
        id: id.to_owned(),
        name: "command".to_owned(),
        detail: detail.to_owned(),
        by: None,
    };
    let ended = |tool: Tool, status: ToolStatus, output: &str| ev(Event::ToolEnded(ToolEnd::new(tool, status, output)));
    let (text, acts) = feed(
        &mut t,
        vec![
            started(),
            delta("Resolv"),
            delta("ed:"),
            ev(Event::Tool(command("c1", "git status"))),
            // Output as it runs, and a call that ended as expected, add nothing to the terminal.
            ev(Event::ToolOutput { id: "c1".to_owned(), text: "On branch main".to_owned() }),
            ended(command("c1", "git status"), ToolStatus::Completed, "On branch main"),
            ev(Event::Message { item: "m1".to_owned(), text: "Resolved: README.md says so.".to_owned() }),
            ev(Event::Thinking { item: "r1".to_owned(), text: "**Checking the tests**\n\nThey ran.".to_owned() }),
            ev(Event::Tool(command("c2", "cargo test"))),
            ended(
                command("c2", "cargo test"),
                ToolStatus::Failed { exit: Some(101), error: None },
                "test a ... FAILED\n",
            ),
            ev(Event::Notice(Notice::mcp("github", "", "Its tools are unavailable in this session."))),
            ev(Event::Usage(Usage { input: 1200, output: 80, cached: 1000, window: None })),
            ev(Event::Ended(Ending::Completed)),
            ev(Event::Text("too late".to_owned())),
        ],
    );
    assert_eq!(
        text,
        "● started session s-1\nResolved:\n→ command: git status\n README.md says so.\n∴ Checking the tests\n→ command: cargo test\n\
         ✗ command: cargo test · exit code 101\n  test a ... FAILED\n\
         ! MCP server github didn't start. Its tools are unavailable in this session.\n\
         ✓ done · 1200 input · 80 output · 1000 cached tokens\n"
    );
    assert_eq!(acts, [Out::Exit(Ok(()))]);
}

#[test]
fn with_no_one_at_the_terminal_every_request_is_refused_at_once() {
    let mut t = run(Harness::ClaudeCode, false);
    let push = approval("git push --force\n\u{1b}]0;owned\u{7}", true);
    let question = Question {
        id: "q".to_owned(),
        prompt: "Which branch?".to_owned(),
        options: vec![Choice { label: "main".to_owned(), description: String::new() }],
        multiple: false,
        free_text: false,
        secret: false,
        required: true,
    };
    let asked = Ask { id: AskId::fresh(), request: Request::Questions(vec![question]) };
    let (text, acts) = feed(&mut t, vec![ev(Event::Ask(push.clone())), ev(Event::Ask(asked.clone()))]);
    assert_eq!(
        text,
        "✋ Claude Code asks to run a command:\n    git push --force\n    \\u{1b}]0;owned\\u{7}\n  denied: no one is at the terminal to answer\n? Which branch?\n  dismissed: no one is at the terminal to answer\n"
    );
    assert_eq!(acts, [Out::Answer(push.id, Answer::Deny), Out::Answer(asked.id, Answer::Cancel)]);
}

#[test]
fn a_session_grant_cannot_be_accepted_with_the_key_for_allow_once() {
    let mut t = run(Harness::Codex, true);
    let id = AskId::fresh();
    let ask = Ask {
        id,
        request: Request::Approval {
            kind: ApprovalKind::Edit,
            detail: "Write access to /work".into(),
            grants: Grants::Session,
        },
    };
    let (text, acts) = feed(&mut t, vec![started(), ev(Event::Ask(ask)), typed("a")]);
    assert!(text.contains("s  allow for the rest of this session"), "{text}");
    assert!(!text.contains("allow once"), "{text}");
    assert!(text.ends_with("s or d › "), "{text}");
    assert!(acts.is_empty());
    let (_, acts) = feed(&mut t, vec![typed("s")]);
    assert_eq!(acts, [Out::Answer(id, Answer::AllowSession)]);
}

#[test]
fn a_request_waits_for_an_explicit_choice_and_can_be_settled_elsewhere() {
    let mut t = run(Harness::Codex, true);
    let (first, second) = (approval("rm -rf target", false), approval("cargo publish", true));
    let (text, acts) = feed(&mut t, vec![started(), ev(Event::Ask(first.clone())), ev(Event::Ask(second.clone()))]);
    assert_eq!(
        text,
        "● started session s-1\n✋ Codex asks to run a command:\n    rm -rf target\n  a  allow once\n  d  deny\na or d › \n  (another request is waiting for you)\na or d › "
    );
    assert!(acts.is_empty());
    assert!(!t.awaits_agent(), "while someone is asked, the agent's silence is no fault");

    let (text, acts) = feed(&mut t, vec![typed(""), typed("s")]);
    assert_eq!(
        text,
        "  Type a to allow once, or d to deny\na or d ›   This can't be allowed for the whole session: a or d\na or d › "
    );
    assert!(acts.is_empty(), "nothing is answered without a valid choice: {acts:?}");

    let (text, acts) = feed(&mut t, vec![ev(Event::Resolved(first.id))]);
    assert!(
        text.starts_with("\n  closed without your answer\n✋ Codex asks to run a command:\n    cargo publish\n"),
        "{text}"
    );
    assert!(text.ends_with("  s  allow for the rest of this session\n  d  deny\na, s or d › "), "{text}");
    assert!(acts.is_empty());

    let (text, acts) = feed(&mut t, vec![typed("s")]);
    assert!(text.contains("nothing was sent") && acts.is_empty(), "it could have been for the first: {text}");
    let (text, acts) = feed(&mut t, vec![typed("s"), ev(Event::Resolved(second.id))]);
    assert_eq!(text, "  allowed for the rest of this session\n");
    assert_eq!(acts, [Out::Answer(second.id, Answer::AllowSession)]);
    let (text, _) = feed(&mut t, vec![typed("thanks")]);
    assert!(text.starts_with("  This run takes one prompt"), "{text}");
}

#[test]
fn a_run_stops_on_ctrl_c_and_says_it_did_not_finish() {
    let mut t = run(Harness::ClaudeCode, false);
    let (text, acts) = feed(&mut t, vec![started(), Input::Interrupt, ev(Event::Ended(Ending::Stopped))]);
    assert_eq!(text, "● started session s-1\n■ stopping… Ctrl-C again quits at once\n■ stopped\n");
    assert_eq!(acts, [Out::Stop, Out::Exit(Err(exited("Claude Code didn't finish", Failed::OTHER)))]);
}

#[test]
fn failures_end_the_command_with_their_reason() {
    let mut failed = run(Harness::Codex, false);
    let (text, acts) = feed(&mut failed, vec![ev(Event::Ended(Ending::Failed("the agent exited with 1".into())))]);
    assert_eq!(text, "✗ failed: the agent exited with 1\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);

    let mut gone = run(Harness::Codex, false);
    let (text, acts) = feed(&mut gone, vec![Input::Gone, Input::Gone]);
    assert_eq!(text, "✗ Codex stopped without saying why\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);

    let mut quiet = run(Harness::Codex, false);
    let (text, acts) = feed(&mut quiet, vec![started(), Input::Silence]);
    assert_eq!(text, "● started session s-1\n✗ no word from Codex in an hour\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);
}

#[test]
fn closing_input_declines_what_is_still_asked() {
    let mut t = run(Harness::Codex, true);
    let ask = approval("make deploy", false);
    let (_, acts) = feed(&mut t, vec![ev(Event::Ask(ask.clone())), Input::Closed]);
    assert_eq!(acts, [Out::Answer(ask.id, Answer::Deny)]);
    let (_, acts) = feed(&mut t, vec![ev(Event::Ask(approval("make deploy", false)))]);
    assert!(matches!(&acts[..], [Out::Answer(_, Answer::Deny)]), "{acts:?}");
    let (_, acts) = feed(&mut t, vec![ev(Event::Ended(Ending::Completed))]);
    assert_eq!(acts, [Out::Exit(Ok(()))]);
}

#[test]
fn a_denial_can_tell_claude_code_why() {
    let mut t = run(Harness::ClaudeCode, true);
    let ask = approval("git push --force origin main", false);
    let (text, _) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone()))]);
    assert!(text.ends_with("  a  allow once\n  d  deny, or d REASON to tell it why\na or d › "), "{text}");
    let (text, acts) = feed(&mut t, vec![typed("d Push to a branch: main is protected")]);
    assert_eq!(text, "  denied, and told why\n");
    let why = Answer::DenyWithReason("Push to a branch: main is protected".into());
    assert_eq!(acts, [Out::Answer(ask.id, why)]);
}

#[test]
fn codex_is_never_sent_a_reason_it_cannot_take() {
    let mut t = run(Harness::Codex, true);
    let ask = approval("make deploy", false);
    let (text, _) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone()))]);
    assert!(text.ends_with("  a  allow once\n  d  deny\na or d › "), "{text}");
    let (text, acts) = feed(&mut t, vec![typed("d use staging"), typed("d")]);
    assert_eq!(text, "  This agent can't hear a reason: type d to deny\na or d ›   denied\n");
    assert_eq!(acts, [Out::Answer(ask.id, Answer::Deny)]);
}

#[test]
fn a_limit_and_a_rejected_sign_in_end_a_script_with_statuses_of_their_own() {
    let limit =
        || Failure::new(Cause::Limit { reset: "2030-01-01T00:00:00Z".parse().ok() }, "You've hit your usage limit.");
    let mut limit_run = run(Harness::Codex, false);
    let (text, acts) = feed(&mut limit_run, vec![started(), ev(Event::Ended(Ending::Failed(limit())))]);
    assert_eq!(
        text,
        "● started session s-1\n✗ limit reached: You've hit your usage limit. · resets 2030-01-01 00:00 UTC\n"
    );
    assert_eq!(acts, [Out::Exit(Err(exited("Codex reached a usage limit", Failed::LIMIT)))]);

    let mut script = run(Harness::ClaudeCode, false);
    let signed_out = Failure::new(Cause::SignIn, "Failed to authenticate. API Error: 401");
    let (text, acts) = feed(&mut script, vec![started(), ev(Event::Ended(Ending::Failed(signed_out)))]);
    assert_eq!(
        text,
        "● started session s-1\n✗ sign-in rejected: Failed to authenticate. API Error: 401\n  sign in again with: gxm agents login claude-code --profile 'Default'\n"
    );
    assert_eq!(acts, [Out::Exit(Err(exited("Claude Code needs you to sign in again", Failed::SIGN_IN)))]);
}

#[test]
fn a_provider_continuation_owns_the_turn_until_its_own_result() {
    let mut t = run(Harness::ClaudeCode, false);
    let task = ev(Event::Task(TaskUpdate::Started { id: "b".into(), description: "check".into() }));
    let finished = ev(Event::Task(TaskUpdate::Finished { id: "b".into(), status: "completed".into(), summary: None }));
    let ended = || ev(Event::TurnEnded(Ending::Completed));
    let (_, acts) = feed(&mut t, vec![started(), task, ended(), ev(Event::Continuation), finished]);
    assert!(acts.is_empty(), "{acts:?}");
    assert!(t.awaits_agent());
    let (_, acts) = feed(&mut t, vec![ev(Event::Ended(Ending::Completed))]);
    assert_eq!(acts, [Out::Exit(Ok(()))]);
}

#[test]
fn a_timeout_names_the_background_work_that_will_stop() {
    let mut run = run(Harness::ClaudeCode, false);
    let task = ev(Event::Task(TaskUpdate::Started { id: "b7".into(), description: "test".into() }));
    feed(&mut run, vec![started(), task, ev(Event::TurnEnded(Ending::Completed))]);
    let (text, acts) = feed(&mut run, vec![Input::Silence]);
    assert!(text.contains("stopping background tasks: b7"), "{text}");
    assert!(matches!(acts.as_slice(), [Out::Exit(Err(_))]));
}

#[test]
fn a_line_typed_for_a_request_that_closed_never_answers_the_next_one() {
    let mut t = run(Harness::Codex, true);
    let (first, second) = (approval("git status", false), approval("rm -rf build", true));
    let (text, acts) = feed(
        &mut t,
        vec![
            started(),
            ev(Event::Ask(first.clone())),
            ev(Event::Ask(second.clone())),
            // Codex settles the first while the person is typing its answer.
            ev(Event::Resolved(first.id)),
            typed("a"),
        ],
    );
    assert!(acts.is_empty(), "nothing approves what wasn't read: {acts:?}");
    assert!(text.contains("closed before your answer, so nothing was sent"), "{text}");
    assert!(text.trim_end().ends_with("a, s or d ›") && text.matches("rm -rf build").count() == 2, "{text}");
    let (_, acts) = feed(&mut t, vec![typed("a")]);
    assert_eq!(acts, [Out::Answer(second.id, Answer::Allow)]);

    // The terminal knows which request a line was typed under when Enter came first.
    let third = approval("cargo publish", false);
    let (text, acts) = feed(&mut t, vec![ev(Event::Ask(third)), Input::Stale]);
    assert!(acts.is_empty() && text.matches("cargo publish").count() == 2, "{text}");
}

#[test]
fn a_line_typed_for_a_request_that_closed_is_not_sent_as_a_message() {
    let mut t = run(Harness::Codex, true);
    let ask = approval("git status", false);
    feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), ev(Event::Resolved(ask.id))]);
    let (text, _) = feed(&mut t, vec![typed("a")]);
    assert!(text.contains("nothing was sent"), "{text}");
    let (text, acts) = feed(&mut t, vec![typed("Also run the tests")]);
    assert!(acts.is_empty() && text.contains("one prompt"), "{text} {acts:?}");

    // A private answer must never become a message.
    let secret = Question {
        id: "token".into(),
        prompt: "Token?".into(),
        options: Vec::new(),
        multiple: false,
        free_text: true,
        required: true,
        secret: true,
    };
    let secret = Ask { id: AskId::fresh(), request: Request::Questions(vec![secret]) };
    let (text, acts) =
        feed(&mut t, vec![ev(Event::Ask(secret.clone())), ev(Event::Resolved(secret.id)), typed("hunter2")]);
    assert!(acts.is_empty() && !text.contains("hunter2"), "{text} {acts:?}");
}

#[test]
fn a_run_only_accepts_answers_to_open_requests() {
    let mut t = run(Harness::Codex, true);
    let ask = approval("rm -rf build", false);
    let (_, acts) = feed(&mut t, vec![started(), typed("a"), ev(Event::Ask(ask.clone())), Input::Stale]);
    assert!(acts.is_empty(), "{acts:?}");
    let (_, acts) = feed(&mut t, vec![typed("/cancel"), typed("next"), ev(Event::Ended(Ending::Completed))]);
    assert_eq!(acts, [Out::Answer(ask.id, Answer::Deny), Out::Exit(Ok(()))]);
}

#[test]
fn a_background_agents_request_can_be_answered_after_the_turn_ends() {
    let mut t = run(Harness::ClaudeCode, true);
    let ask = approval("cargo test", false);
    let task = ev(Event::Task(TaskUpdate::Started { id: "b1".into(), description: "test".into() }));
    let (text, _) =
        feed(&mut t, vec![started(), task, ev(Event::Ask(ask.clone())), ev(Event::TurnEnded(Ending::Completed))]);
    assert!(text.ends_with("a or d › "), "still asked: {text}");
    let (_, acts) = feed(&mut t, vec![typed("a")]);
    assert_eq!(acts, [Out::Answer(ask.id, Answer::Allow)]);
}
