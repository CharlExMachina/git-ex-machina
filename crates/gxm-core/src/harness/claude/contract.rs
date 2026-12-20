use super::*;
use crate::harness::{Answer, Command, Request};

fn ask(stream: &mut Stream, id: &str, request: &Value) -> crate::harness::Ask {
    let frame = json!({"type":"control_request","request_id":id,"request":request});
    let said = stream.line(&frame.to_string());
    let [Said::Event(Event::Ask(ask))] = &said[..] else { panic!("no live request: {said:?}") };
    ask.clone()
}

fn response(said: &[Said]) -> Value {
    let [Said::Reply(line), ..] = said else { panic!("no reply: {said:?}") };
    serde_json::from_str(line).unwrap()
}

#[test]
fn the_actual_write_request_is_answered_without_changing_its_input() {
    let mut s = Stream::new("Write to a file");
    let input = json!({"file_path":"note.txt","content":"one\ntwo"});
    let request = json!({"subtype":"can_use_tool","tool_name":"Write","input":input,
        "description":"Write note.txt","tool_use_id":"tool1",
        "permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}]});
    let a = ask(&mut s, "first", &request);
    assert!(matches!(a.request, Request::Approval { allow_session: false, .. }));
    let reply = response(&s.command(Command::Answer(a.id, Answer::Deny)));
    assert_eq!(reply["response"]["request_id"], "first");
    assert_eq!(reply["response"]["response"]["behavior"], "deny");
    let b = ask(&mut s, "second", &request);
    let granted = response(&s.command(Command::Answer(b.id, Answer::Allow)));
    assert_eq!(granted["type"], "control_response");
    assert_eq!(granted["response"]["response"]["updatedInput"], input);
    assert_eq!(granted["response"]["response"]["behavior"], "allow");
    assert!(granted["response"]["response"].get("updatedPermissions").is_none());
    assert!(s.command(Command::Answer(b.id, Answer::Deny)).is_empty());
}

#[test]
fn questions_keep_their_native_ids_and_cancel_retires_the_right_request() {
    let mut s = Stream::new("Ask");
    let request = json!({"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[
        {"header":"Choose","question":"Which one?","options":[{"label":"Ours","description":"Keep our text"},{"label":"Both"}]},
        {"header":"Review","question":"Where?","multiSelect":true,"options":[{"label":"a"},{"label":"b"}]}
    ]}});
    let a = ask(&mut s, "q-1", &request);
    let b = ask(&mut s, "q-2", &request);
    assert!(matches!(a.request,Request::Questions(ref q) if q[0].id=="Which one?" && q[1].multiple));
    let cancel = s.line(r#"{"type":"control_cancel_request","request_id":"q-1"}"#);
    assert_eq!(cancel, [Said::Event(Event::Resolved(a.id))]);
    let answers = [("Which one?".into(), vec!["Ours".into()]), ("Where?".into(), vec!["a".into(), "b".into()])].into();
    let sent = response(&s.command(Command::Answer(b.id, Answer::Submit(answers))));
    let value = &sent["response"]["response"]["updatedInput"];
    assert!(value["questions"].is_array());
    assert_eq!(value["answers"], json!({"Which one?":"Ours","Where?":"a, b"}));
}

#[test]
fn mcp_forms_preserve_value_types_and_unknown_controls_receive_an_error() {
    let mut s = Stream::new("MCP");
    let a = ask(
        &mut s,
        "elicitation",
        &json!({"subtype":"elicitation","mode":"form","mcp_server_name":"docs","message":"Options",
        "requested_schema":{"type":"object","properties":{"include":{"type":"boolean"},"rows":{"type":"integer"}}}}),
    );
    let values = [("include".into(), vec!["true".into()]), ("rows".into(), vec!["7".into()])].into();
    let reply = response(&s.command(Command::Answer(a.id, Answer::Submit(values))));
    assert_eq!(reply["response"]["response"], json!({"action":"accept","content":{"include":true,"rows":7}}));
    let error = response(&s.line(r#"{"type":"control_request","request_id":"x","request":{"subtype":"future"}}"#));
    assert_eq!(error["response"]["request_id"], "x");
    assert_eq!(error["response"]["subtype"], "error");
}

#[test]
fn a_follow_up_reuses_the_thread_and_only_its_own_result_can_end_it() {
    let mut s = Stream::new("First");
    let init = r#"{"type":"system","subtype":"init","session_id":"actual"}"#;
    assert_eq!(s.line(init), [Said::Event(Event::Started { session: "actual".into() }), Said::TurnStarted]);
    let result = r#"{"type":"result","subtype":"success","session_id":"actual"}"#;
    assert!(s.line(r#"{"type":"result","subtype":"success","session_id":"unrelated"}"#).is_empty());
    assert!(
        s.line(r#"{"type":"result","subtype":"success","parent_tool_use_id":"child","session_id":"actual"}"#)
            .is_empty()
    );
    assert_eq!(s.line(result), [Said::TurnEnded(Ending::Completed)]);
    let reply = response(&s.command(Command::Prompt("Second".into())));
    assert_eq!(reply["message"]["content"], "Second");
    assert_eq!(s.line(init), [Said::TurnStarted]);
    s.line(r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg1"}}}"#);
    assert_eq!(s.line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}}"#),
        [Said::Event(Event::Delta {item:"msg1:0".into(),text:"hi".into()})]);
    assert_eq!(
        s.line(r#"{"type":"assistant","message":{"id":"msg1","content":[{"type":"text","text":"hi!"}]}}"#),
        [Said::Event(Event::Message { item: "msg1:0".into(), text: "hi!".into() })]
    );
    assert_eq!(s.line(result), [Said::TurnEnded(Ending::Completed)]);
}
