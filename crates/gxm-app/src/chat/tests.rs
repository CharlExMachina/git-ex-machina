use gxm_core::harness::{Answer, ApprovalKind, Ask, AskId, Command, Ending, Event, Grants, Request};

use super::flow::Effect;
use super::{Flow, Input, Phase};

#[test]
fn approvals_follow_the_request_and_only_success_releases_the_next_prompt() {
    let mut f = Flow::default();
    f.prompt.text = "hello".into();
    assert!(matches!(f.step(Input::Send), Some(Effect::Open(_))));
    f.step(Input::Received(Event::Started { session: "one".into() }));
    f.prompt.text = "follow up".into();
    assert!(f.step(Input::Send).is_none());
    let ask = || Ask {
        id: AskId::fresh(),
        request: Request::Approval { kind: ApprovalKind::Command, detail: "git status".into(), grants: Grants::Once },
    };
    let a = ask();
    let b = ask();
    f.step(Input::Received(Event::Ask(a.clone())));
    f.step(Input::Received(Event::Ask(b.clone())));
    f.step(Input::Received(Event::Resolved(a.id)));
    assert!(f.step(Input::Answer(a.id, Answer::Allow)).is_none());
    assert!(f.step(Input::Answer(b.id, Answer::AllowSession)).is_none());
    assert!(
        matches!(f.step(Input::Answer(b.id,Answer::Allow)),Some(Effect::Send(Command::Answer(id,Answer::Allow))) if id==b.id)
    );
    assert!(f.step(Input::Answer(b.id, Answer::Allow)).is_none());
    f.step(Input::Received(Event::Resolved(b.id)));
    f.step(Input::Received(Event::Delta { item: "1".into(), text: "Draft".into() }));
    f.step(Input::Received(Event::Message { item: "1".into(), text: "Ready".into() }));
    assert_eq!(f.feed.entries.len(), 2);
    assert_eq!(f.feed.entries[1].text, "Ready");
    assert!(
        matches!(f.step(Input::Received(Event::TurnEnded(Ending::Completed))),Some(Effect::Send(Command::Prompt(p))) if p.text=="follow up")
    );
    f.prompt.text = "must not run".into();
    f.step(Input::Send);
    assert!(f.step(Input::Received(Event::TurnEnded(Ending::Failed("error".into())))).is_none());
    assert!(f.queue.is_empty());
    assert!(f.asks.is_empty());
    assert!(f.feed.entries.last().is_some_and(|e| e.text.contains("Not sent")));
}

#[test]
fn an_instruction_that_the_provider_declines_leaves_a_newer_draft_alone() {
    let mut f = Flow::default();
    f.prompt.text = "Review".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "one".into() }));
    for message in ["Check tests", "Check docs"] {
        f.prompt.text = message.into();
        assert!(matches!(f.step(Input::Steer), Some(Effect::Send(Command::Steer(_)))));
    }
    f.prompt.text = "new draft".into();
    f.step(Input::Received(Event::SteerRejected { text: "Check tests".into(), reason: "too late".into() }));
    assert_eq!(f.feed.entries[1].text, "Not sent · Check tests\ntoo late");
    assert_eq!(f.feed.entries[2].text, "Check docs");
    assert_eq!(f.prompt.text, "new draft");
    assert!(f.queue.is_empty() && f.phase == Phase::Working);
}

#[test]
fn stopping_during_startup_retains_the_writer_until_the_provider_has_exited() {
    let mut f = Flow::default();
    f.prompt.text = "Go".into();
    f.step(Input::Send);
    assert!(matches!(f.step(Input::Interrupt), Some(Effect::Stop)));
    f.step(Input::Received(Event::Started { session: "late".into() }));
    f.prompt.text = "another".into();
    assert!(!f.can_send() && f.phase == Phase::Closing);
    f.step(Input::Received(Event::Ended(Ending::Stopped)));
    assert!(f.can_send() && f.phase == Phase::Draft);
    assert!(f.session.is_none());
}

#[test]
fn a_process_that_dies_of_being_stopped_was_stopped_and_did_not_fail() {
    let killed = || Input::Received(Event::Ended(Ending::Failed("the agent was killed".into())));
    let mut f = Flow::default();
    f.prompt.text = "Go".into();
    f.step(Input::Send);
    f.step(Input::Interrupt);
    f.step(killed());
    assert_eq!((f.last.take(), f.error.take()), (Some(Ending::Stopped), None));
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "one".into() }));
    f.step(Input::Received(Event::TurnEnded(Ending::Completed)));
    f.step(Input::Close);
    f.step(killed());
    assert_eq!((f.last.take(), f.error.take()), (Some(Ending::Completed), None), "its turn was over");
}

#[test]
fn a_refused_launch_leaves_one_editable_prompt_and_does_not_send_the_queue_later() {
    let mut f = Flow::default();
    f.prompt.text = "inspect".into();
    f.images.push("icon.png".into());
    f.step(Input::Send);
    f.prompt.text = "send only on success".into();
    f.step(Input::Send);
    f.step(Input::Rejected("sign-in changed".into()));
    assert_eq!(f.prompt.text, "inspect");
    assert_eq!(f.images, vec![std::path::PathBuf::from("icon.png")]);
    assert!(f.queue.is_empty());
    assert!(f.feed.entries.iter().all(|e| e.speaker != super::Speaker::You));
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "two".into() }));
    assert!(f.step(Input::Received(Event::TurnEnded(Ending::Completed))).is_none());
    assert_eq!(f.feed.entries.iter().filter(|e| e.speaker == super::Speaker::You).count(), 1);
}

#[test]
fn hiding_a_stopped_chat_preserves_the_last_turn_status_when_the_agent_exits_cleanly() {
    let mut f = Flow::default();
    f.prompt.text = "inspect".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "one".into() }));
    f.step(Input::Interrupt);
    f.step(Input::Received(Event::TurnEnded(Ending::Stopped)));
    f.step(Input::Close);
    f.step(Input::Received(Event::Ended(Ending::Completed)));
    assert_eq!(f.last, Some(Ending::Stopped));
}

#[test]
fn a_late_refusal_never_displaces_the_next_draft_or_resends_a_prompt() {
    let mut f = Flow::default();
    f.prompt.text = "first".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "one".into() }));
    f.step(Input::Received(Event::TurnEnded(Ending::Completed)));
    f.prompt.text = "image too large".into();
    f.step(Input::Send);
    f.prompt.text = "new prompt".into();
    f.step(Input::Received(Event::PromptRejected("too large".into())));
    assert_eq!(f.prompt.text, "new prompt");
    assert!(f.queue.is_empty());
    assert!(f.feed.entries.iter().all(|e| e.speaker != super::Speaker::You || e.text != "image too large"));
    assert!(f.feed.entries.iter().any(|e| e.text.contains("Not sent · image too large")));
}

/// A conversation with one turn behind it.
fn settled() -> Flow {
    let mut f = Flow::default();
    f.prompt.text = "go".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Started { session: "one".into() }));
    f.step(Input::Received(Event::TurnEnded(Ending::Completed)));
    assert!(f.phase == Phase::Idle);
    f
}

#[test]
fn a_background_agents_request_is_answered_without_a_turn_to_stop() {
    let ask = Ask {
        id: AskId::fresh(),
        request: Request::Approval { kind: ApprovalKind::Command, detail: "make".into(), grants: Grants::Once },
    };
    // It can ask during the turn and still wait once it ends, or ask between turns.
    for during in [true, false] {
        let mut f = settled();
        if during {
            f.prompt.text = "audit".into();
            f.step(Input::Send);
            f.step(Input::Received(Event::Ask(ask.clone())));
            f.step(Input::Received(Event::TurnEnded(Ending::Completed)));
        } else {
            f.step(Input::Received(Event::Ask(ask.clone())));
        }
        assert_eq!(f.asks.len(), 1);
        assert!(f.phase == Phase::Idle && f.active(), "nothing closes a session that's waiting for the person");
        assert!(f.step(Input::Interrupt).is_none(), "there's no turn to stop");
        assert!(f.phase == Phase::Idle, "{}", f.status());
        assert!(matches!(f.step(Input::Answer(ask.id, Answer::Deny)), Some(Effect::Send(_))));
        f.step(Input::Received(Event::Resolved(ask.id)));
        assert!(!f.active());
    }
}

#[test]
fn a_prompt_that_meets_the_agents_own_follow_up_is_kept_and_sent_after_it() {
    let refused = || Event::PromptRejected("Wait for the current operation to finish.".into());
    let done = || Input::Received(Event::TurnEnded(Ending::Completed));
    let mut f = settled();
    f.prompt.text = "next".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Continuation));
    f.step(Input::Received(refused()));
    assert!(f.phase == Phase::Working, "the agent is still working: {}", f.status());
    assert!(f.queue.iter().map(|p| p.text.as_str()).eq(["next"]));
    assert!(matches!(f.step(done()), Some(Effect::Send(Command::Prompt(p))) if p.text == "next"));

    // The follow-up can also end before the agent reads the prompt, which then runs.
    let mut f = settled();
    f.prompt.text = "next".into();
    f.step(Input::Send);
    f.step(Input::Received(Event::Continuation));
    assert!(f.step(done()).is_none());
    assert!(f.phase == Phase::Working, "leaving now would end the running prompt: {}", f.status());
    f.step(done());
    assert!(f.phase == Phase::Idle);
}

#[test]
fn a_follow_up_turn_during_a_settings_change_is_shown_as_work() {
    let mut f = settled();
    f.step(Input::Mode(gxm_core::harness::RuntimeMode::AutoAcceptEdits));
    f.step(Input::Received(Event::Continuation));
    assert!(f.phase == Phase::Working);
    f.step(Input::Received(Event::ModeChanged(gxm_core::harness::RuntimeMode::AutoAcceptEdits)));
    assert!(f.phase == Phase::Working, "{}", f.status());
}

fn drive(chat: &mut super::Chat, until: impl Fn(&super::Chat) -> bool) {
    let start = std::time::Instant::now();
    loop {
        chat.poll();
        if until(chat) {
            return;
        }
        assert!(start.elapsed().as_secs() < 10, "stalled in {} with {:?}", chat.flow.status(), chat.flow.error);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn refreshing_a_chat_cannot_move_its_history_to_another_account() {
    use gxm_world::fixtures::agents;

    let w = gxm_world::World::new();
    let dir = w.env().home.join("code/atlas-web");
    std::fs::create_dir(&dir).unwrap_or_else(|e| panic!("make chat folder: {e}"));
    agents::codex_chat(&w);
    let mut chat = super::Chat::new(w.env(), dir, None);
    drive(&mut chat, super::Chat::ready);
    chat.flow.prompt.text = "Hello".into();
    chat.input(Input::Send);
    drive(&mut chat, |c| c.flow.phase == Phase::Idle);
    chat.input(Input::Close);
    drive(&mut chat, |c| c.flow.phase == Phase::Draft);
    let script = std::fs::read_to_string(w.env().home.join(".local/bin/codex"))
        .unwrap_or_else(|e| panic!("read fake codex: {e}"));
    w.install_tool("codex", &script.replace("ana@example.com", "different@example.com"));
    chat.flow.prompt.text = "keep this private".into();
    chat.input(Input::Send);
    drive(&mut chat, |c| c.flow.phase == Phase::Draft);
    assert!(chat.flow.error.as_deref().is_some_and(|s| s.contains("account changed")));
    chat.refresh();
    drive(&mut chat, |c| !c.jobs.busy());
    assert!(!chat.ready(), "a different account must not inherit this session");
    assert_eq!(chat.flow.prompt.text, "keep this private");
    chat.input(Input::Send);
    assert!(chat.flow.phase == Phase::Draft);
    chat.change(super::Change::New);
    drive(&mut chat, super::Chat::ready);
    assert!(chat.flow.history.source().is_none());
    assert!(chat.flow.feed.entries.is_empty());
}

#[test]
fn closing_the_window_cleans_up_working_and_still_starting_chats() {
    use crate::state::App;
    use gxm_world::fixtures::agents;
    use std::time::{Duration, Instant};

    let world = gxm_world::World::new();
    let first = world.code().join("atlas-web");
    let second = world.code().join("other");
    for path in [&first, &second] {
        std::fs::create_dir(path).unwrap_or_else(|e| panic!("make test folder: {e}"));
    }
    agents::codex_chat(&world);
    let script = std::fs::read_to_string(world.env().home.join(".local/bin/codex"))
        .unwrap_or_else(|e| panic!("read installed fixture: {e}"));
    let mut app = App::new(world.env().clone());
    let original = "        *) finish 'Ready.' ;;";
    let tool = r#"        *'long build'*) (exec /bin/sleep 15) & echo $! > "$HOME/build.pid" ;;"#;
    world.install_tool("codex", &script.replace(original, tool));
    app.chat_in(first.clone());
    let chat = app.chats.active_mut().unwrap_or_else(|| panic!("first chat"));
    drive(chat, super::Chat::ready);
    chat.flow.prompt.text = "long build".into();
    chat.input(Input::Send);
    let pid_path = |file: &str| world.env().home.join(file);
    drive(chat, |c| c.flow.phase == Phase::Working && pid_path("build.pid").exists());
    app.back_from_chat();
    assert!(app.chats.owns(&first));

    // A check in a second worktree is still reading the profile at quit.
    let probe = "#!/bin/sh\necho $$ > \"$HOME/check.pid\"\nexec /bin/sleep 15\n";
    world.install_tool("codex", probe);
    app.chat_in(second);
    drive(app.chats.active_mut().unwrap_or_else(|| panic!("second chat")), |_| pid_path("check.pid").exists());
    let ids = ["build.pid", "check.pid"]
        .map(|f| std::fs::read_to_string(pid_path(f)).unwrap_or_else(|e| panic!("read pid: {e}")).trim().to_string());
    let alive = |id: &str| {
        let out = std::process::Command::new("ps")
            .args(["-p", id, "-o", "stat="])
            .output()
            .unwrap_or_else(|e| panic!("read process status: {e}"));
        let state = String::from_utf8_lossy(&out.stdout);
        !state.trim().is_empty() && !state.trim().starts_with('Z')
    };
    assert!(ids.iter().all(|id| alive(id)));
    let mut tx = rune::Tx::default();
    super::desk::shutdown(&mut app, &mut tx);
    super::desk::shutdown(&mut app, &mut tx);
    assert!(app.chats.active().is_none() && app.chats.running().next().is_none());
    let at = Instant::now();
    for id in ids {
        while alive(&id) {
            assert!(at.elapsed() < Duration::from_secs(3), "process {id} still running after shutdown");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn interleaved_commands_each_keep_one_output_and_their_own_result() {
    use super::{Feed, Speaker};
    use gxm_core::harness::{Tail, Tool, ToolEnd, ToolStatus};

    let mut feed = Feed::default();
    let tool = |id: &str| Tool { id: id.into(), by: None, name: "command".into(), detail: "make".into() };
    let output = |id: &str, text: &str| Event::ToolOutput { id: id.into(), text: text.into() };
    feed.record(&Event::Tool(tool("a")));
    feed.record(&Event::Tool(tool("b")));
    for i in 0..100 {
        feed.record(&output("b", &format!("line {i}")));
    }
    feed.record(&output("a", "building"));
    assert!(feed.entries[1].output.cut());
    assert_eq!(feed.entries[1].output.text().lines().count(), Tail::LINES);
    assert_eq!(feed.entries[0].output.text(), "building");
    feed.entries[0].expanded = true;
    feed.record(&Event::ToolEnded(ToolEnd::new(tool("b"), ToolStatus::Completed, "")));
    let failed = ToolStatus::Failed { exit: Some(17), error: None };
    feed.record(&Event::ToolEnded(ToolEnd::new(tool("a"), failed, "error: missing file\n")));
    assert_eq!(feed.entries.len(), 2);
    assert!(feed.entries[0].expanded && feed.entries[0].speaker == Speaker::Problem);
    assert!(feed.entries[0].text.contains("exit code 17"));
    assert_eq!(feed.entries[0].output.text(), "error: missing file");
    assert!(feed.entries[1].output.text().ends_with("line 99"));
    assert!(feed.entries[1].text.contains("done"));
    feed.record(&output("b", "late"));
    assert!(!feed.entries[1].output.text().contains("late"));
    feed.record(&Event::ToolEnded(ToolEnd::new(
        tool("c"),
        ToolStatus::Declined { why: Some("Outside the project".into()) },
        "",
    )));
    assert_eq!(feed.entries.len(), 3);
    assert!(feed.entries[2].text.contains("Outside the project"));
}

#[test]
fn a_symlink_to_a_worktree_reopens_the_same_chat() -> Result<(), Box<dyn std::error::Error>> {
    use crate::state::{App, RepoEntry};
    use gxm_core::repo::RepoSummary;

    let world = gxm_world::World::new();
    let repo = world.repo("github.com", "studio", "calc");
    let alias = world.code().join("alias");
    std::os::unix::fs::symlink(repo.path(), &alias)?;
    let mut app = App::new(world.env().clone());
    for path in [repo.path(), &alias] {
        let summary = RepoSummary::read(world.env(), path)?;
        assert_eq!(summary.path, path);
        app.repos.push(RepoEntry { summary, pinned: false });
    }
    app.selected_repo = Some(0);
    app.open_chat();
    app.chats.active_mut().unwrap_or_else(|| panic!("chat for repo")).flow.prompt.text = "unfinished".into();
    app.back_from_chat();
    app.selected_repo = Some(1);
    app.open_chat();
    let reopened = app.chats.active().unwrap_or_else(|| panic!("chat from link"));
    assert_eq!(reopened.flow.prompt.text, "unfinished");
    assert_eq!(reopened.dir, repo.path().canonicalize()?);
    Ok(())
}

#[test]
fn a_failed_turn_explains_what_to_fix_in_chat() {
    use gxm_core::harness::{Cause, Failure};

    for (cause, hint) in [(Cause::SignIn, "Sign in"), (Cause::Limit { reset: None }, "limit")] {
        let mut f = Flow::default();
        f.prompt.text = "hello".into();
        f.step(Input::Send);
        f.step(Input::Received(Event::Started { session: "one".into() }));
        let failure = Failure::new(cause, "Request refused");
        f.step(Input::Received(Event::TurnEnded(Ending::Failed(failure))));
        let message = f.error.as_deref().unwrap_or_default();
        assert!(message.contains("Request refused") && message.contains(hint), "{message}");
    }
}

#[test]
fn startup_names_the_requested_operation_only_until_the_provider_answers() {
    use gxm_core::harness::History;
    for (history, expected) in [
        (History::New, "Starting…"),
        (History::Resume("old".into()), "Resuming…"),
        (History::Fork { session: "old".into(), through: Some("answer".into()) }, "Forking…"),
    ] {
        let mut f = Flow { history, ..Flow::default() };
        f.prompt.text = "Go".into();
        f.step(Input::Send);
        assert_eq!(f.status(), expected);
        f.step(Input::Received(Event::Started { session: "other".into() }));
        assert_eq!(f.status(), "Working…");
        f.step(Input::Interrupt);
        assert_eq!(f.status(), "Stopping…");
    }
}
