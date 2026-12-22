use gxm_core::harness::{
    Answer, ApprovalKind, Ask, AskId, Cause, Choice, Failure, Grants, Notice, Question, Request, RuntimeMode,
    TaskUpdate, Tool, ToolEnd, ToolStatus,
};

use super::*;

/// What the inputs print, and what else they do.
fn feed(t: &mut Talk, inputs: Vec<Input>) -> (String, Vec<Out>) {
    let (mut text, mut acts) = (String::new(), Vec::new());
    for out in inputs.into_iter().flat_map(|i| t.step(i)) {
        match out {
            Out::Print(p) => text.push_str(&p),
            other => acts.push(other),
        }
    }
    (text, acts)
}

fn talk(agent: Harness, chat: bool, interactive: bool, opened: bool) -> Talk {
    Talk::new(&Profile::default_for(agent), Path::new("/work"), chat, interactive, opened)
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
fn a_retry_warning_does_not_send_the_next_prompt_early() {
    let mut t = talk(Harness::Codex, true, false, true);
    let (_, acts) = feed(&mut t, vec![typed("next"), ev(Event::Warning("Retrying…".into()))]);
    assert!(acts.is_empty(), "the agent is still working");
    let (_, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(acts, [Out::Send(Command::Prompt("next".into()))]);
}

#[test]
fn a_run_streams_its_messages_once_and_ends() {
    let mut t = talk(Harness::Codex, false, true, true);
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
    let mut t = talk(Harness::ClaudeCode, false, false, true);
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
    assert_eq!(
        acts,
        [Out::Send(Command::Answer(push.id, Answer::Deny)), Out::Send(Command::Answer(asked.id, Answer::Cancel))]
    );
}

#[test]
fn a_session_grant_cannot_be_accepted_with_the_key_for_allow_once() {
    let mut t = talk(Harness::Codex, true, true, true);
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
    assert_eq!(acts, [Out::Send(Command::Answer(id, Answer::AllowSession))]);
}

#[test]
fn a_request_waits_for_an_explicit_choice_and_can_be_settled_elsewhere() {
    let mut t = talk(Harness::Codex, false, true, true);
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
    assert_eq!(acts, [Out::Send(Command::Answer(second.id, Answer::AllowSession))]);
    let (text, _) = feed(&mut t, vec![typed("thanks")]);
    assert!(text.starts_with("  This run takes no messages"), "{text}");
}

#[test]
fn a_message_waits_until_the_agent_confirms_the_new_permissions() {
    let mut t = talk(Harness::ClaudeCode, true, true, true);
    let (_, acts) = feed(
        &mut t,
        vec![
            started(),
            ev(Event::TurnEnded(Ending::Completed)),
            typed("/mode supervised"),
            typed("Review this"),
            ev(Event::Warning("Retrying".into())),
        ],
    );
    assert_eq!(acts, [Out::Send(Command::SetMode(RuntimeMode::ApprovalRequired))]);
    let (_, acts) = feed(&mut t, vec![ev(Event::ModeChanged(RuntimeMode::ApprovalRequired))]);
    assert_eq!(acts, [Out::Send(Command::Prompt("Review this".into()))]);
}

#[test]
fn rejection_never_sends_a_prompt_under_the_previous_settings() {
    let mut t = talk(Harness::ClaudeCode, true, true, true);
    let (shown, acts) = feed(
        &mut t,
        vec![
            started(),
            ev(Event::TurnEnded(Ending::Completed)),
            typed("/model sonnet"),
            typed("Apply this"),
            ev(Event::SettingRejected("refused".into())),
        ],
    );
    assert!(shown.contains("refused") && shown.contains("were not sent"));
    assert_eq!(acts, [Out::Send(Command::SetModel("sonnet".into()))]);
    let (_, acts) = feed(&mut t, vec![typed("different")]);
    assert_eq!(acts, [Out::Send(Command::Prompt("different".into()))]);
}

#[test]
fn a_script_cannot_carry_on_under_stale_permissions() {
    for (after, command) in [(false, "/mode supervised"), (true, "/mode typo"), (true, "/model")] {
        let mut t = talk(Harness::ClaudeCode, true, false, true);
        feed(&mut t, vec![started()]);
        if after {
            feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
        }
        let (_, acts) = feed(&mut t, vec![typed(command), typed("Apply these changes")]);
        assert!(matches!(&acts[..], [Out::Exit(Err(_))]), "{command} {acts:?}");
    }
}

#[test]
fn an_attachment_belongs_to_the_next_message_even_when_it_is_queued() {
    let mut t = talk(Harness::Codex, true, true, true);
    let (text, acts) =
        feed(&mut t, vec![started(), typed("/attach one image.png"), typed("read it"), typed("and remember")]);
    assert!(text.contains("Attached one image.png"), "{text}");
    assert!(acts.is_empty());
    let (_, acts) =
        feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed)), ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(acts.len(), 2);
    assert_eq!(
        acts[0],
        Out::Send(Command::Prompt(Prompt { text: "read it".into(), images: vec!["one image.png".into()] }))
    );
    assert_eq!(acts[1], Out::Send(Command::Prompt("and remember".into())));
}

#[test]
fn a_failed_chat_turn_cannot_report_success_to_a_pipeline() {
    let mut t = talk(Harness::Codex, true, false, true);
    let (_, acts) = feed(
        &mut t,
        vec![
            started(),
            typed("must not run"),
            Input::Closed,
            ev(Event::TurnEnded(Ending::Failed("Could not open the attachment".into()))),
        ],
    );
    assert!(matches!(&acts[..], [Out::Exit(Err(_))]), "{acts:?}");
}

#[test]
fn a_chat_queues_follow_ups_steers_and_changes_mode_between_turns() {
    let mut t = talk(Harness::ClaudeCode, true, true, true);
    let (text, acts) =
        feed(&mut t, vec![started(), typed("also add tests"), typed("/steer use the v2 API"), typed("/mode auto")]);
    assert_eq!(
        text,
        "● started session s-1\n  queued until this turn ends (/steer adds it to the turn now)\n  Wait for this turn to end first.\n"
    );
    assert_eq!(acts, [Out::Send(Command::Steer("use the v2 API".to_owned()))]);

    let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(text, "✓ done\n› also add tests\n");
    assert_eq!(acts, [Out::Send(Command::Prompt("also add tests".into()))]);

    // A harness that can't take the message says so, and the chat is ready for another.
    let refused = ev(Event::PromptRejected("The requested action is unavailable in this session.".to_owned()));
    let (text, _) = feed(&mut t, vec![refused]);
    assert_eq!(text, "! The requested action is unavailable in this session.\n› ");

    let (text, acts) = feed(
        &mut t,
        vec![typed("/mode yolo"), typed("/mode full-access"), ev(Event::ModeChanged(RuntimeMode::FullAccess))],
    );
    assert_eq!(
        text,
        "  no mode named \"yolo\" (supervised, auto-accept-edits, auto, full-access)\n› Permissions changed to Full access\n› "
    );
    assert_eq!(acts, [Out::Send(Command::SetMode(RuntimeMode::FullAccess))]);

    let (_, acts) = feed(&mut t, vec![typed("/compact"), ev(Event::TurnEnded(Ending::Completed)), typed("/run-tests")]);
    assert_eq!(acts, [Out::Send(Command::Compact), Out::Send(Command::Prompt("/run-tests".into()))]);

    let (text, acts) = feed(&mut t, vec![typed("one more"), Input::Closed]);
    assert_eq!(
        text,
        "  queued until this turn ends (/steer adds it to the turn now)\n  The session ends when this turn does.\n"
    );
    assert!(acts.is_empty());
    let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(text, "✓ done\n› one more\n");
    assert_eq!(acts, [Out::Send(Command::Prompt("one more".into()))]);
    let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed)), ev(Event::Ended(Ending::Completed))]);
    assert_eq!(
        text,
        "✓ done\n● session ended\n  continue with: gxm agents chat --agent claude-code --profile 'Default' --in '/work' --resume s-1\n"
    );
    assert_eq!(acts, [Out::Stop, Out::Exit(Ok(()))]);
}

#[test]
fn ctrl_c_interrupts_the_turn_then_ends_the_session_then_quits() {
    let mut t = talk(Harness::Codex, true, true, true);
    let ask = approval("git push", false);
    let (_, acts) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), Input::Interrupt]);
    assert_eq!(acts, [Out::Interrupt]);
    let (text, _) =
        feed(&mut t, vec![ev(Event::Resolved(ask.id)), ev(Event::TurnEnded(Ending::Stopped)), Input::Interrupt]);
    assert_eq!(text, "\n  closed without your answer\n■ stopped\n› \n  Ctrl-C again, or /quit, ends the session\n› ");
    let (text, acts) = feed(&mut t, vec![Input::Interrupt]);
    assert_eq!(text, "\n■ ending the session… Ctrl-C again quits at once\n");
    assert_eq!(acts, [Out::Stop]);
    let (text, acts) = feed(&mut t, vec![Input::Interrupt, ev(Event::Ended(Ending::Stopped))]);
    // The terminal echoed ^C on the line, so what follows starts on the next.
    assert_eq!(text, "\n■ quit without waiting for the agent to stop\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);
}

#[test]
fn a_run_stops_on_ctrl_c_and_says_it_did_not_finish() {
    let mut t = talk(Harness::ClaudeCode, false, false, true);
    let (text, acts) = feed(&mut t, vec![started(), Input::Interrupt, ev(Event::Ended(Ending::Stopped))]);
    assert_eq!(text, "● started session s-1\n■ stopping… Ctrl-C again quits at once\n■ stopped\n");
    assert_eq!(acts, [Out::Stop, Out::Exit(Err(exited("Claude Code didn't finish", Failed::OTHER)))]);
}

#[test]
fn a_chat_starts_with_the_first_message_typed() {
    let mut t = talk(Harness::Codex, true, true, false);
    let mut text = String::new();
    for out in t.greet("~/code/site") {
        if let Out::Print(p) = out {
            text.push_str(&p);
        }
    }
    assert_eq!(text, "Codex in ~/code/site · /help lists commands · Ctrl-C interrupts\n› ");
    let (text, acts) = feed(&mut t, vec![typed("/steer now"), typed(" "), typed("Fix the build")]);
    // Each Enter moves the terminal to a fresh line, where the marker shows again.
    assert_eq!(text, "  Send a message first.\n› › ");
    assert_eq!(acts, [Out::Open("Fix the build".into())]);

    // Piped in, the first line is the prompt and the transcript shows it.
    let mut piped = talk(Harness::Codex, true, false, false);
    let (text, acts) = feed(&mut piped, vec![typed("Fix it"), started(), ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(text, "› Fix it\n● started session s-1\n✓ done\n");
    assert_eq!(acts, [Out::Open("Fix it".into())]);
    let mut empty = talk(Harness::Codex, true, false, false);
    assert_eq!(feed(&mut empty, vec![Input::Closed]).1, [Out::Exit(Ok(()))]);
}

#[test]
fn failures_end_the_command_with_their_reason() {
    let mut failed = talk(Harness::Codex, true, false, true);
    let (text, acts) = feed(&mut failed, vec![ev(Event::Ended(Ending::Failed("the agent exited with 1".into())))]);
    assert_eq!(text, "✗ failed: the agent exited with 1\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);

    let mut gone = talk(Harness::Codex, false, false, true);
    let (text, acts) = feed(&mut gone, vec![Input::Gone, Input::Gone]);
    assert_eq!(text, "✗ Codex stopped without saying why\n");
    assert_eq!(acts, [Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]);

    let mut quiet = talk(Harness::Codex, true, false, true);
    let (_, acts) = feed(&mut quiet, vec![started(), ev(Event::TurnEnded(Ending::Completed)), Input::Silence]);
    assert!(acts.is_empty(), "an idle chat may be quiet: {acts:?}");
    let (text, acts) = feed(&mut quiet, vec![typed("next"), Input::Silence]);
    assert_eq!(text, "› next\n✗ no word from Codex in an hour\n");
    assert_eq!(
        acts,
        [Out::Send(Command::Prompt("next".into())), Out::Exit(Err(exited("Codex didn't finish", Failed::OTHER)))]
    );
}

#[test]
fn closing_input_declines_what_is_still_asked() {
    let mut t = talk(Harness::Codex, true, true, true);
    let ask = approval("make deploy", false);
    let (_, acts) = feed(&mut t, vec![ev(Event::Ask(ask.clone())), Input::Closed]);
    assert_eq!(acts, [Out::Send(Command::Answer(ask.id, Answer::Deny))]);
    let (_, acts) = feed(&mut t, vec![ev(Event::Ask(approval("make deploy", false)))]);
    assert!(matches!(&acts[..], [Out::Send(Command::Answer(_, Answer::Deny))]), "{acts:?}");
    let (_, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed)), ev(Event::Ended(Ending::Completed))]);
    assert_eq!(acts, [Out::Stop, Out::Exit(Ok(()))]);
}

#[test]
fn a_pipeline_waits_for_native_reports_without_prompting_the_model() {
    use gxm_core::harness::{Inspection, Report};
    let mut t = talk(Harness::Codex, true, false, true);
    let (_, acts) = feed(&mut t, vec![typed("/usage"), typed("/skills"), typed("/mcp"), Input::Closed]);
    assert!(acts.is_empty(), "{acts:?}");
    let (_, acts) = feed(&mut t, vec![started(), ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(acts, [Out::Send(Command::Inspect(Inspection::Usage))]);
    let (text, acts) = feed(&mut t, vec![ev(Event::Report(Report::Usage(vec![])))]);
    assert!(text.contains("Usage limits · none reported"));
    assert_eq!(acts, [Out::Send(Command::Inspect(Inspection::Skills))]);
    let (text, acts) = feed(&mut t, vec![ev(Event::Report(Report::Skills(vec!["test-drive".into()])))]);
    assert!(text.contains("test-drive"));
    assert_eq!(acts, [Out::Send(Command::Inspect(Inspection::Servers))]);
    let (_, acts) = feed(&mut t, vec![ev(Event::Report(Report::Servers(vec![])))]);
    assert_eq!(acts, [Out::Stop]);
}

#[test]
fn a_plan_toggle_cannot_become_a_prompt_or_start_the_queued_work_early() {
    let mut t = talk(Harness::Codex, true, true, true);
    let (_, acts) = feed(
        &mut t,
        vec![started(), ev(Event::TurnEnded(Ending::Completed)), typed("/plan on"), typed("outline the fix")],
    );
    assert_eq!(acts.len(), 1);
    assert_eq!(acts, [Out::Send(Command::SetPlanning(true))]);
    let (_, acts) = feed(&mut t, vec![ev(Event::PlanningChanged(true))]);
    assert_eq!(acts, [Out::Send(Command::Prompt("outline the fix".into()))]);
}

#[test]
fn an_idle_interrupt_does_not_count_against_the_next_turn() {
    let mut t = talk(Harness::Codex, true, true, true);
    let (_, acts) = feed(
        &mut t,
        vec![
            started(),
            ev(Event::TurnEnded(Ending::Completed)),
            Input::Interrupt,
            typed("start working"),
            Input::Interrupt,
        ],
    );
    assert_eq!(acts, [Out::Send(Command::Prompt("start working".into())), Out::Interrupt]);
}

#[test]
fn a_denial_can_tell_claude_code_why_and_a_task_stops_by_the_id_it_reported() {
    let mut t = talk(Harness::ClaudeCode, true, true, true);
    let ask = approval("git push --force origin main", false);
    let (text, _) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone()))]);
    assert!(text.ends_with("  a  allow once\n  d  deny, or d REASON to tell it why\na or d › "), "{text}");
    let (text, acts) = feed(&mut t, vec![typed("d Push to a branch: main is protected")]);
    assert_eq!(text, "  denied, and told why\n");
    let why = Answer::DenyWithReason("Push to a branch: main is protected".into());
    assert_eq!(acts, [Out::Send(Command::Answer(ask.id, why))]);

    let task = ev(Event::Task(TaskUpdate::Started { id: "b1x9".into(), description: "cargo test".into() }));
    let (text, acts) = feed(&mut t, vec![task, typed("/tasks"), typed("/stop-task"), typed("/stop-task b1x9")]);
    assert_eq!(
        text,
        "· Task b1x9 started: cargo test\n  b1x9  cargo test\n  /stop-task takes the id that a task's progress line shows.\n  stopping task b1x9\n"
    );
    assert_eq!(acts, [Out::Send(Command::StopTask("b1x9".into()))]);
    let finished = ev(Event::Task(TaskUpdate::Finished { id: "b1x9".into(), status: "stopped".into(), summary: None }));
    let (text, acts) = feed(&mut t, vec![finished, typed("/tasks")]);
    assert!(text.ends_with("No background tasks are running.\n"));
    assert!(acts.is_empty());
}

#[test]
fn codex_is_never_sent_a_reason_or_a_stop_it_cannot_take() {
    let mut t = talk(Harness::Codex, true, true, true);
    let ask = approval("make deploy", false);
    let (text, _) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone()))]);
    assert!(text.ends_with("  a  allow once\n  d  deny\na or d › "), "{text}");
    let (text, acts) = feed(&mut t, vec![typed("d use staging"), typed("/stop-task b1"), typed("d")]);
    assert_eq!(
        text,
        "  This agent can't hear a reason: type d to deny\na or d ›   Codex can't stop background tasks.\na or d ›   denied\n"
    );
    assert_eq!(acts, [Out::Send(Command::Answer(ask.id, Answer::Deny))]);
}

#[test]
fn a_limit_and_a_rejected_sign_in_end_a_script_with_statuses_of_their_own() {
    let limit =
        || Failure::new(Cause::Limit { reset: "2030-01-01T00:00:00Z".parse().ok() }, "You've hit your usage limit.");
    let mut run = talk(Harness::Codex, false, false, true);
    let (text, acts) = feed(&mut run, vec![started(), ev(Event::Ended(Ending::Failed(limit())))]);
    assert_eq!(
        text,
        "● started session s-1\n✗ limit reached: You've hit your usage limit. · resets 2030-01-01 00:00 UTC\n"
    );
    assert_eq!(acts, [Out::Exit(Err(exited("Codex reached a usage limit", Failed::LIMIT)))]);

    let mut script = talk(Harness::ClaudeCode, true, false, true);
    let signed_out = Failure::new(Cause::SignIn, "Failed to authenticate. API Error: 401");
    let (text, acts) = feed(
        &mut script,
        vec![started(), typed("must not run"), Input::Closed, ev(Event::TurnEnded(Ending::Failed(signed_out)))],
    );
    assert_eq!(
        text,
        "● started session s-1\n✗ sign-in rejected: Failed to authenticate. API Error: 401\n  sign in again with: gxm agents login claude-code --profile 'Default'\n"
    );
    assert_eq!(acts, [Out::Exit(Err(exited("Claude Code needs you to sign in again", Failed::SIGN_IN)))]);
}

#[test]
fn a_person_at_the_terminal_reads_the_limit_and_follows_up_once_it_lifts() {
    let mut t = talk(Harness::Codex, true, true, true);
    let limit = Failure::new(Cause::Limit { reset: None }, "You've hit your usage limit.");
    let (text, acts) = feed(&mut t, vec![started(), ev(Event::TurnEnded(Ending::Failed(limit)))]);
    assert!(text.contains("✗ limit reached: You've hit your usage limit.\n"), "{text}");
    assert!(acts.is_empty(), "the chat goes on: {acts:?}");
    let (_, acts) = feed(&mut t, vec![typed("Try again"), ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(acts, [Out::Send(Command::Prompt("Try again".into()))]);
    let (_, acts) = feed(&mut t, vec![typed("/quit"), ev(Event::Ended(Ending::Completed))]);
    assert_eq!(acts, [Out::Stop, Out::Exit(Ok(()))]);
}

#[test]
fn a_provider_continuation_owns_the_turn_until_its_own_result() {
    let mut t = talk(Harness::ClaudeCode, true, false, true);
    let task = ev(Event::Task(TaskUpdate::Started { id: "b".into(), description: "check".into() }));
    let finished = ev(Event::Task(TaskUpdate::Finished { id: "b".into(), status: "completed".into(), summary: None }));
    let ended = || ev(Event::TurnEnded(Ending::Completed));
    let (_, acts) =
        feed(&mut t, vec![started(), task, ended(), ev(Event::Continuation), finished, typed("next"), Input::Closed]);
    assert!(acts.is_empty(), "{acts:?}");
    assert!(t.awaits_agent());
    let (_, acts) = feed(&mut t, vec![ended(), ended()]);
    assert_eq!(acts, [Out::Send(Command::Prompt("next".into())), Out::Stop]);
}

#[test]
fn a_timeout_names_the_background_work_that_will_stop() {
    let mut run = talk(Harness::ClaudeCode, false, false, true);
    let task = ev(Event::Task(TaskUpdate::Started { id: "b7".into(), description: "test".into() }));
    feed(&mut run, vec![started(), task, ev(Event::TurnEnded(Ending::Completed))]);
    let (text, acts) = feed(&mut run, vec![Input::Silence]);
    assert!(text.contains("stopping background tasks: b7"), "{text}");
    assert!(matches!(acts.as_slice(), [Out::Exit(Err(_))]));
}

#[test]
fn a_line_typed_for_a_request_that_closed_never_answers_the_next_one() {
    let mut t = talk(Harness::Codex, true, true, true);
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
    assert_eq!(acts, [Out::Send(Command::Answer(second.id, Answer::Allow))]);

    // The terminal knows which request a line was typed under when Enter came first.
    let third = approval("cargo publish", false);
    let (text, acts) = feed(&mut t, vec![ev(Event::Ask(third)), Input::Stale]);
    assert!(acts.is_empty() && text.matches("cargo publish").count() == 2, "{text}");
}

#[test]
fn a_line_typed_for_a_request_that_closed_is_not_sent_as_a_message() {
    let mut t = talk(Harness::Codex, true, true, true);
    let ask = approval("git status", false);
    feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), ev(Event::Resolved(ask.id))]);
    let (text, _) = feed(&mut t, vec![typed("a")]);
    assert!(text.contains("nothing was sent"), "{text}");
    let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
    assert!(acts.is_empty(), "no prompt \"a\" was queued: {text} {acts:?}");

    // What can't be an answer to an approval is the message it looks like.
    let ask = approval("git status", false);
    let (_, acts) =
        feed(&mut t, vec![ev(Event::Ask(ask.clone())), ev(Event::Resolved(ask.id)), typed("Also run the tests")]);
    assert_eq!(acts, [Out::Send(Command::Prompt("Also run the tests".into()))]);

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
fn a_message_sent_as_a_request_arrives_stays_a_message() {
    let mut t = talk(Harness::Codex, true, true, true);
    let ask = approval("rm -rf build", false);
    let (_, acts) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), Input::Message("a".into())]);
    assert!(acts.is_empty(), "{acts:?}");
    let (_, acts) = feed(&mut t, vec![typed("d"), ev(Event::TurnEnded(Ending::Completed))]);
    assert_eq!(acts, [Out::Send(Command::Answer(ask.id, Answer::Deny)), Out::Send(Command::Prompt("a".into()))]);
}

#[test]
fn a_background_agents_request_can_be_answered_after_the_turn_ends() {
    let mut t = talk(Harness::ClaudeCode, true, true, true);
    let ask = approval("cargo test", false);
    let (text, _) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), ev(Event::TurnEnded(Ending::Completed))]);
    assert!(text.ends_with("a or d › "), "still asked: {text}");
    let (_, acts) = feed(&mut t, vec![typed("a")]);
    assert_eq!(acts, [Out::Send(Command::Answer(ask.id, Answer::Allow))]);
}

#[test]
fn a_prompt_that_meets_the_agents_own_follow_up_is_kept_and_sent_after_it() {
    let refused = || ev(Event::PromptRejected("Wait for the current operation to finish.".into()));
    let ready = || {
        let mut t = talk(Harness::ClaudeCode, true, true, true);
        feed(&mut t, vec![started(), ev(Event::TurnEnded(Ending::Completed)), typed("Next")]);
        t
    };
    let done = || ev(Event::TurnEnded(Ending::Completed));
    let mut t = ready();
    let (text, acts) = feed(&mut t, vec![ev(Event::Continuation), refused()]);
    assert!(acts.is_empty() && text.contains("queued until this turn ends"), "{text} {acts:?}");
    let (_, acts) = feed(&mut t, vec![done()]);
    assert_eq!(acts, [Out::Send(Command::Prompt("Next".into()))]);

    // The follow-up can also end before the agent reads the prompt, which then runs.
    let mut t = ready();
    feed(&mut t, vec![ev(Event::Continuation), done(), typed("After that")]);
    let (_, acts) = feed(&mut t, vec![ev(Event::Text("Working on Next".into()))]);
    assert!(acts.is_empty(), "the prompt is still running: {acts:?}");
    let (_, acts) = feed(&mut t, vec![done()]);
    assert_eq!(acts, [Out::Send(Command::Prompt("After that".into()))]);
}
