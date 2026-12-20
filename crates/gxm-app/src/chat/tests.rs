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

fn drive(chat: &mut super::Chat, until: impl Fn(&super::Chat) -> bool) {
    let start = std::time::Instant::now();
    loop {
        chat.poll();
        if until(chat) {
            return;
        }
        assert!(start.elapsed().as_secs() < 10, "stalled in {} with {:?}", chat.flow.phase.label(), chat.flow.error);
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
    let mut chat = super::Chat::new(w.env().clone(), dir, None);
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
