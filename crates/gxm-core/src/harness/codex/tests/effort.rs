use super::*;
use crate::harness::History;

fn configured() -> String {
    let mut opened: Value = serde_json::from_str(OPENED).unwrap();
    opened["result"]["reasoningEffort"] = json!("xhigh");
    opened.to_string()
}

fn level(turn: &Value, expected: &Value) {
    let p = &turn["params"];
    assert_eq!(p["effort"], *expected);
    assert_eq!(p["collaborationMode"]["settings"]["reasoning_effort"], *expected);
}

#[test]
fn each_turn_keeps_the_effort_codex_reported_unless_the_person_picked_one() {
    for history in
        [History::New, History::Resume(THREAD.into()), History::Fork { session: CHILD.into(), through: None }]
    {
        for explicit in [None, Some("medium")] {
            let mut s = session(RuntimeMode::ApprovalRequired, |st| {
                st.history = history.clone();
                st.effort = explicit.map(str::to_owned);
            });
            s.p.open();
            s.feed(INITIALIZED);
            let expected = json!(explicit.unwrap_or("xhigh"));
            level(&sent(&s.feed(&configured()))[0], &expected);
            s.feed_all(&[TURN_ANSWER, COMPLETED]);
            s.p.command(Command::SetPlanning(true));
            let next = &sent(&s.p.command(Command::Prompt("make a plan".into())))[0];
            assert_eq!(next["params"]["collaborationMode"]["mode"], "plan");
            level(next, &expected);
        }
    }
}

#[test]
fn switching_to_a_model_without_the_profiles_effort_uses_that_models_default() {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    let model = |id: &str, level: &str| Model { id: id.into(), name: id.into(), efforts: vec![level.into()] };
    let catalog = Catalog {
        models: vec![model("gpt-6-luna", "xhigh"), model("small", "low")],
        modes: vec![RuntimeMode::ApprovalRequired],
    };
    s.p = super::super::conversation(
        &Start { dir: s.cwd.clone().into(), prompt: "hello".into(), ..Start::default() },
        Some(catalog),
    )
    .1;
    s.p.open();
    s.feed(INITIALIZED);
    level(&sent(&s.feed(&configured()))[0], &json!("xhigh"));
    for (name, expected) in [("small", Value::Null), ("gpt-6-luna", json!("xhigh"))] {
        s.feed(&TURN_STARTED.replace(TURN, name));
        s.feed(&COMPLETED.replace(TURN, name));
        let change = s.p.command(Command::SetModel(name.into()));
        assert_eq!(events(&change), [Event::ModelChanged(name.into())]);
        let next = &sent(&s.p.command(Command::Prompt("another".into())))[0];
        level(next, &expected);
    }
}
