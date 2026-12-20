use super::*;

fn first() -> (Session, Vec<Said>) {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    s.p.open();
    s.feed(INITIALIZED);
    let pending = s.p.line(&OPENED.replace("<cwd>", &s.cwd));
    (s, pending)
}

fn confirm(s: &mut Session, pending: &[Said], setting: &Value) -> Value {
    let read = &sent(pending)[0];
    assert_eq!(read["method"], "config/read");
    assert_eq!(read["params"], json!({"cwd":s.cwd,"includeLayers":false}));
    let reply = json!({"id":read["id"],"result":{"config":{"model_reasoning_summary":setting}}});
    let turn = sent(&s.p.line(&reply.to_string()));
    assert_eq!(turn[0]["method"], "turn/start");
    turn[0]["params"]["summary"].clone()
}

#[test]
fn summaries_follow_the_current_worktree_setting_every_turn() {
    let (mut s, pending) = first();
    assert_eq!(confirm(&mut s, &pending, &json!("none")), "none");
    s.feed_all(&[TURN_STARTED, COMPLETED]);
    let next = s.p.command(Command::Prompt("then?".into()));
    assert_eq!(confirm(&mut s, &next, &json!("detailed")), "detailed");
    let (mut s, pending) = first();
    assert_eq!(confirm(&mut s, &pending, &Value::Null), "auto");
}

#[test]
fn a_missing_config_reply_cannot_delay_or_repeat_the_prompt_forever() {
    let (mut s, pending) = first();
    let key =
        pending.iter().find_map(|said| if let Said::Alarm(_, key) = said { Some(key.as_str()) } else { None }).unwrap();
    let turn = sent(&s.p.alarm(key));
    assert_eq!(turn[0]["method"], "turn/start");
    assert!(turn[0]["params"].get("summary").is_none());
    assert!(s.p.alarm(key).is_empty());
    assert!(s.p.line(&json!({"id":sent(&pending)[0]["id"],"result":{"config":{}}}).to_string()).is_empty());
}

#[test]
fn interrupt_during_config_read_never_passes_the_prompt_to_codex() {
    let (mut s, pending) = first();
    assert_eq!(s.p.interrupt(), [Said::TurnEnded(Ending::Stopped)]);
    let id = sent(&pending)[0]["id"].clone();
    assert!(s.p.line(&json!({"id":id,"result":{"config":{}}}).to_string()).is_empty());
    assert!(s.p.alarm(&id.to_string()).is_empty());
    let another = s.prompt("another");
    assert_eq!(sent(&another)[0]["params"]["input"][0]["text"], "another");
}

#[test]
fn while_reading_settings_an_interrupt_returns_to_idle_without_a_turn() {
    use crate::harness::session::{Effect, Input, Machine, State, step};

    let s = session(RuntimeMode::ApprovalRequired, |_| {});
    let mut machine = Machine::new(s.p, true);
    step(&mut machine, Input::Spawned);
    step(&mut machine, Input::Line(INITIALIZED.into()));
    let waiting = step(&mut machine, Input::Line(OPENED.replace("<cwd>", &s.cwd)));
    assert!(matches!(waiting.last(), Some(Effect::Alarm(_, _))));
    assert_eq!(step(&mut machine, Input::Interrupt), [Effect::Emit(Event::TurnEnded(Ending::Stopped))]);
    assert_eq!(machine.state, State::Idle);
    assert!(step(&mut machine, Input::Line(r#"{"id":3,"result":{"config":{}}}"#.into())).is_empty());
    let next = step(&mut machine, Input::Command(Command::Prompt("after".into())));
    assert!(matches!(&next[0], Effect::Write(s) if s.contains("config/read")));
}
