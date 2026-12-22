use super::*;
use crate::harness::{Answer, Command, Ending, Grants, Request};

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
    assert!(matches!(a.request, Request::Approval { grants: Grants::Once, .. }));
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
    let values = [("include".into(), vec!["Yes".into()]), ("rows".into(), vec!["7".into()])].into();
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

#[test]
fn a_queued_steer_can_start_after_the_result_for_the_first_prompt() {
    let mut s = Stream::new("First");
    s.open();
    s.line(r#"{"type":"control_response","response":{"request_id":"gxm-settings","subtype":"error"}}"#);
    let user = response(&s.line(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}"#,
    ));
    let first = &user["uuid"];
    s.line(&json!({"type":"system","subtype":"init","session_id":"id","user_message_uuid":first}).to_string());
    let steer = response(&s.command(Command::Steer("Change of plan".into())));
    let second = &steer["uuid"];
    s.line(&json!({"type":"command_lifecycle","command_uuid":second,"state":"queued"}).to_string());
    let first_result =
        json!({"type":"result","subtype":"success","user_message_uuid":first,"session_id":"id"}).to_string();
    let events = s.line(&first_result);
    assert!(!events.iter().any(|s| matches!(s, Said::TurnEnded(_))), "the provider has an unread steer");
    assert_ne!(first, second);
    assert_eq!(steer["priority"], "next");
    s.line(&json!({"type":"command_lifecycle","command_uuid":second,"state":"started"}).to_string());
    s.line(&json!({"type":"system","subtype":"init","session_id":"id","user_message_uuids":[second]}).to_string());
    assert!(s.line(&first_result).is_empty(), "ignore a late result");
    let end =
        s.line(&json!({"type":"result","subtype":"success","user_message_uuid":second,"session_id":"id"}).to_string());
    assert_eq!(end.last(), Some(&Said::TurnEnded(Ending::Completed)));
}

#[test]
fn a_refused_steer_is_visible_and_finishes_the_waiting_turn() {
    let mut s = Stream::new("First");
    let sent = response(&s.command(Command::Steer("Later".into())));
    let held = s.line(r#"{"type":"result","subtype":"success"}"#);
    assert!(held.contains(&Said::AwaitTurn));
    let refused =
        s.line(&json!({"type":"command_lifecycle","state":"refused","command_uuid":sent["uuid"]}).to_string());
    assert!(
        matches!(&refused[..], [Said::Event(Event::SteerRejected { text, .. }), Said::TurnEnded(Ending::Completed)] if text=="Later")
    );
}

#[test]
fn a_late_control_request_cannot_block_or_ask_on_a_different_turn() {
    let mut s = Stream::new("Now");
    let stale = json!({"type":"control_request","request_id":"r","user_message_uuid":"old",
        "request":{"subtype":"can_use_tool","tool_name":"Write","input":{}}});
    let reply = response(&s.line(&stale.to_string()));
    assert_eq!(reply["response"]["request_id"], "r");
    assert_eq!(reply["response"]["subtype"], "error");
}

#[test]
fn no_prompt_runs_with_uncertain_permissions() {
    let mut s = Stream::new("First");
    let mode = response(&s.command(Command::SetMode(RuntimeMode::ApprovalRequired)));
    let events = s.command(Command::Prompt("Next".into()));
    assert!(matches!(&events[..], [Said::Event(Event::Warning(_))]));
    let refusal = json!({"type":"control_response","response":{"subtype":"error","request_id":mode["request_id"],"error":"disabled"}});
    assert_eq!(s.line(&refusal.to_string()), [Said::Event(Event::SettingRejected("disabled".into()))]);
    assert_eq!(response(&s.command(Command::Prompt("After refusal".into())))["message"]["content"], "After refusal");
}

#[test]
fn both_drivers_can_skip_optional_mcp_fields_and_submit_enum_values_by_label() {
    let mut s = Stream::new("MCP");
    let a = ask(
        &mut s,
        "form",
        &json!({"subtype":"elicitation","mcp_server_name":"docs","mode":"form","message":"Where?",
        "requested_schema":{"type":"object","required":["place"],"properties":{
            "place":{"type":"string","oneOf":[{"const":"a","title":"Alpha"},{"const":"b","title":"Beta"}]},
            "extra":{"type":"string"}
        }}}),
    );
    let answer = Answer::Submit([("place".into(), vec!["Beta".into()])].into());
    assert!(a.accepts(&answer));
    let sent = response(&s.command(Command::Answer(a.id, answer)));
    assert_eq!(sent["response"]["response"]["content"], json!({"place":"b"}));
}

#[test]
fn a_native_fork_uses_the_last_assistant_uuid_and_never_the_parent_id() {
    let mut s = Stream::new("First");
    s.line(r#"{"type":"assistant","uuid":"m1","message":{"content":[{"type":"text","text":"Done"}]}}"#);
    s.line(r#"{"type":"result","uuid":"r1","subtype":"success"}"#);
    assert_eq!(s.checkpoint(), Some("m1"));
    let req = Start {
        history: crate::harness::History::Fork { session: "old".into(), through: Some("m1".into()) },
        ..Start::default()
    };
    let (args, mut fork) = ClaudeCode.launch(&req);
    assert!(args.contains(&"--fork-session".to_owned()));
    assert!(args.windows(2).any(|pair| pair == ["--resume-session-at", "m1"]));
    assert!(matches!(
        &fork.line(r#"{"type":"system","subtype":"init","session_id":"old"}"#)[..],
        [Said::TurnEnded(Ending::Failed(_))]
    ));
}

#[test]
fn a_managed_permission_downgrade_is_reported_before_any_prompt() {
    let start = Start { mode: RuntimeMode::FullAccess, prompt: "edit".into(), ..Start::default() };
    let (_, mut s) = ClaudeCode.launch(&start);
    s.open();
    let events=s.line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{"current_permission_mode":"default","bypass_permissions_disabled":true}}}"#);
    assert!(matches!(&events[..], [Said::TurnEnded(Ending::Failed(why))] if why.why().contains("Full access")));
}

#[test]
fn model_and_mode_changes_wait_for_their_own_acknowledgement() {
    let mut s = Stream::new("First");
    s.open();
    s.line(r#"{"type":"control_response","response":{"request_id":"gxm-settings","subtype":"error"}}"#);
    s.line(r#"{"type":"control_response","response":{"request_id":"gxm-initialize","subtype":"success","response":{"models":[{"value":"sonnet"},{"value":"default"}]}}}"#);
    assert!(matches!(&s.command(Command::SetModel("invented".into()))[..], [Said::Event(Event::SettingRejected(_))]));
    let first = response(&s.command(Command::SetModel("sonnet".into())));
    assert_eq!(first["request"], json!({"subtype":"set_model","model":"sonnet"}));
    let reply =
        |key: &Value| json!({"type":"control_response","response":{"request_id":key,"subtype":"success"}}).to_string();
    assert_eq!(s.line(&reply(&first["request_id"])), [Said::Event(Event::ModelChanged("sonnet".into()))]);
    let reset = response(&s.command(Command::SetModel("default".into())));
    assert_eq!(reset["request"], json!({"subtype":"set_model","model":null}));
    assert!(s.line(&reply(&first["request_id"])).is_empty());
    assert_eq!(s.line(&reply(&reset["request_id"])), [Said::Event(Event::ModelChanged("default".into()))]);
    let mode = response(&s.command(Command::SetMode(RuntimeMode::ApprovalRequired)));
    let answer = json!({"type":"control_response","response":{"request_id":mode["request_id"],"subtype":"success","response":{"mode":"acceptEdits"}}});
    assert!(
        matches!(&s.line(&answer.to_string())[..], [Said::Event(Event::SettingRejected(why))] if why.contains("Auto-accept edits"))
    );
}

#[test]
fn a_usage_warning_says_which_window_and_when_it_resets() {
    let mut s = Stream::new("first");
    let frame = json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"seven_day_sonnet","resetsAt":1893456000_i64}});
    let events = s.line(&frame.to_string());
    assert!(
        matches!(&events[..],[Said::Event(Event::Warning(w))] if w.contains("Sonnet") && w.contains("7 days") && w.contains("2030-01-01")),
        "{events:?}"
    );
}

#[test]
fn native_reports_ignore_headers_and_foreign_replies_and_work_without_a_subscription() {
    use crate::harness::{Inspection, Report, Server};
    let mut s = Stream::new("first");
    let check = response(&s.command(Command::Inspect(Inspection::Servers)));
    assert_eq!(check["request"]["subtype"], "mcp_status");
    let reply = |id: &Value| {
        json!({"type":"control_response","response":{"request_id":id,"subtype":"success","response":{"mcpServers":[{"name":"search","status":"connected","config":{"headers":{"private":"do not print"}}}]}}}).to_string()
    };
    assert!(s.line(&reply(&json!("old"))).is_empty());
    let events = s.line(&reply(&check["request_id"]));
    assert_eq!(
        events,
        [Said::Event(Event::Report(Report::Servers(vec![Server {
            name: "search".into(),
            status: "connected".into()
        }])))]
    );
    assert!(s.line(&reply(&check["request_id"])).is_empty());
    let usage = response(&s.command(Command::Inspect(Inspection::Usage)));
    assert_eq!(usage["request"], json!({"subtype":"get_usage","skip_behaviors":true}));
    let empty = json!({"type":"control_response","response":{"request_id":usage["request_id"],"subtype":"success","response":{"rate_limits":null}}});
    assert_eq!(s.line(&empty.to_string()), [Said::Event(Event::Report(Report::Usage(Vec::new())))]);
}

#[test]
fn an_unrecognized_permission_policy_never_starts_a_turn() {
    let mut s = Stream::new("edit");
    s.open();
    let answer = json!({"type":"control_response","response":{"request_id":"gxm-initialize","subtype":"success","response":{"current_permission_mode":"customUnsupervised"}}});
    let seen = s.line(&answer.to_string());
    assert!(matches!(&seen[..], [Said::TurnEnded(Ending::Failed(_))]), "{seen:?}");
}

#[test]
fn claude_proposes_a_plan_without_approving_its_implementation() {
    let mut s = Stream::new("Plan an edit");
    let request = json!({"type":"control_request","request_id":"p","request":{"subtype":"can_use_tool","tool_name":"ExitPlanMode","input":{"plan":"Edit two files."}}});
    let seen = s.line(&request.to_string());
    assert!(seen.iter().any(|item|matches!(item,Said::Event(e) if e.line().contains("Proposed plan") && e.line().contains("Edit two files."))),"{seen:?}");
    assert!(seen.iter().any(|item|matches!(item,Said::Reply(line) if serde_json::from_str::<Value>(line).unwrap()["response"]["response"]["behavior"]=="deny")));
}

#[test]
fn the_next_instruction_waits_for_claude_to_leave_plan_mode() {
    let start =
        Start { planning: true, mode: RuntimeMode::AutoAcceptEdits, prompt: "outline".into(), ..Start::default() };
    let (args, mut s) = ClaudeCode.launch(&start);
    assert!(args.windows(2).any(|p| p == ["--permission-mode", "plan"]));
    s.open();
    s.line(r#"{"type":"control_response","response":{"request_id":"gxm-settings","subtype":"error"}}"#);
    let reply = json!({"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{"current_permission_mode":"plan"}}});
    assert_eq!(response(&s.line(&reply.to_string()))["message"]["content"], "outline");
    let change = response(&s.command(Command::SetPlanning(false)));
    assert_eq!(change["request"]["mode"], "acceptEdits");
    assert!(matches!(&s.command(Command::Prompt("not yet".into()))[..], [Said::Event(Event::Warning(_))]));
    let confirmed = json!({"type":"control_response","response":{"subtype":"success","request_id":change["request_id"],"response":{"mode":"acceptEdits"}}});
    assert_eq!(s.line(&confirmed.to_string()), [Said::Event(Event::PlanningChanged(false))]);
    assert_eq!(response(&s.command(Command::Prompt("implement".into())))["message"]["content"], "implement");
}

#[test]
fn an_unexpected_mode_blocks_follow_up_prompts_until_confirmed() {
    let mut s = Stream::new("hello");
    for (mode, confirmed) in [("unknown", false), ("manual", true)] {
        let change = response(&s.command(Command::SetMode(RuntimeMode::ApprovalRequired)));
        let reply = json!({"type":"control_response","response":{"subtype":"success","request_id":change["request_id"],"response":{"mode":mode}}});
        let events = s.line(&reply.to_string());
        let follow = s.command(Command::Prompt("continue".into()));
        if confirmed {
            assert_eq!(events, [Said::Event(Event::ModeChanged(RuntimeMode::ApprovalRequired))]);
            assert_eq!(response(&follow)["message"]["content"], "continue");
        } else {
            assert!(matches!(&events[..], [Said::Event(Event::SettingRejected(_))]));
            assert!(matches!(&follow[..], [Said::Event(Event::Warning(_))]));
        }
    }
}

#[test]
fn dismissing_a_question_does_not_interrupt_the_turn() {
    let mut s = Stream::new("ask");
    let question = json!({"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Why?","options":[{"label":"a"},{"label":"b"}]}]}});
    let a = ask(&mut s, "q", &question);
    let answer = response(&s.command(Command::Answer(a.id, Answer::Cancel)));
    let sent = &answer["response"]["response"];
    assert_eq!(sent["behavior"], "deny");
    assert_ne!(sent["interrupt"], true);
}

#[test]
fn first_prompt_waits_for_optional_display_settings_at_most_once() {
    let init =
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}"#;
    let settings = r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-settings","response":{"effective":{}}}}"#;
    for key in ["settings", "timeout", "cancel"] {
        let mut s = Stream::new("first");
        s.open();
        let after = s.line(init);
        let [Said::Alarm(limit, id)] = &after[..] else { panic!("prompt sent before settings: {after:?}") };
        assert!(*limit <= std::time::Duration::from_secs(1));
        assert!(s.line(init).is_empty());
        match key {
            "settings" => {
                let sent = s.line(settings);
                assert_eq!(sent.len(), 2);
                assert_eq!(response(&sent)["request"]["thinking_display"], "summarized");
                assert_eq!(response(&sent[1..])["message"]["content"], "first");
            }
            "timeout" => {
                assert_eq!(response(&s.alarm(id))["message"]["content"], "first");
            }
            _ => assert!(s.cancel_unsent()),
        }
        assert!(s.alarm(id).is_empty());
        assert!(!s.line(settings).iter().any(|msg| matches!(msg,Said::Reply(text) if text.contains("first"))));
    }
}

#[test]
fn a_command_approval_shows_everything_the_command_was_given() {
    let mut s = Stream::new("Build");
    let input = json!({"command":"make deploy","description":"Build the site","timeout":600_000,
        "run_in_background":true,"dangerouslyDisableSandbox":true,"allowed_domains":["example.com"]});
    let a = ask(&mut s, "bash", &json!({"subtype":"can_use_tool","tool_name":"Bash","input":input}));
    let shown = a.description();
    for part in [
        "make deploy",
        "Runs outside the sandbox",
        "Keeps running in the background",
        "Build the site",
        "timeout: 600000",
        r#"allowed_domains: ["example.com"]"#,
    ] {
        assert!(shown.contains(part), "{part:?} is missing from\n{shown}");
    }
    let granted = response(&s.command(Command::Answer(a.id, Answer::Allow)));
    assert_eq!(granted["response"]["response"]["updatedInput"], input);

    let plain = json!({"command":"git status","run_in_background":false,"dangerouslyDisableSandbox":false});
    let b = ask(&mut s, "plain", &json!({"subtype":"can_use_tool","tool_name":"Bash","input":plain}));
    assert_eq!(b.description(), "Bash\ngit status", "what's off isn't worth a line");
}

#[test]
fn a_session_rule_is_offered_only_when_claude_code_would_keep_it() {
    let mut s = Stream::new("Build");
    let mut request = json!({"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"make"},
        "permission_suggestions":[{"type":"addRules","behavior":"allow","destination":"session",
            "rules":[{"toolName":"Bash","ruleContent":"make"}]}]});
    assert!(ask(&mut s, "offered", &request).accepts(&Answer::AllowSession));
    for (id, flag) in [("suppressed", "suppress_always_allow_rule"), ("unchecked", "auto_mode_unchecked")] {
        request[flag] = json!(true);
        let a = ask(&mut s, id, &request);
        assert!(!a.accepts(&Answer::AllowSession), "{flag}");
        assert!(!a.description().contains("Session rule"), "{flag}");
        request.as_object_mut().unwrap().remove(flag);
    }
}

/// The SDK names the subagent inside the request, so its ask can outlive the turn that began it.
#[test]
fn a_background_subagents_request_waits_for_an_answer_after_the_turn_ends() {
    let mut s = Stream::new("Audit");
    let frame = |id: &str, agent: Option<&str>| {
        let mut request =
            json!({"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"cargo test"},"tool_use_id":id});
        if let Some(agent) = agent {
            request["agent_id"] = json!(agent);
        }
        json!({"type":"control_request","request_id":id,"user_message_uuid":"an-earlier-prompt","request":request})
            .to_string()
    };
    let said = s.line(&frame("child", Some("a1b2")));
    let [Said::Event(Event::Ask(child))] = &said[..] else { panic!("the subagent was not heard: {said:?}") };
    let root = ask(
        &mut s,
        "root",
        &json!({"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"root"}),
    );
    s.line(r#"{"type":"result","subtype":"success"}"#);
    assert!(s.keeps(child.id) && !s.keeps(root.id));
    let reply = response(&s.command(Command::Answer(child.id, Answer::Allow)));
    assert_eq!(reply["response"]["request_id"], "child");
    assert_eq!(reply["response"]["response"]["behavior"], "allow");
    assert!(!s.keeps(child.id), "answered once");
}

#[test]
fn a_written_file_is_added_or_changed_as_claude_code_reports_it() {
    use crate::harness::Change;
    for (result, change) in [
        (json!({"type":"create","filePath":"a.txt"}), Change::Added),
        (json!({"type":"update","filePath":"a.txt"}), Change::Modified),
        (Value::Null, Change::Modified),
    ] {
        let mut s = Stream::new("Write");
        s.line(r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"w","name":"Write","input":{"file_path":"a.txt","content":"x"}}]}}"#);
        let done = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"w","content":"ok"}]},"tool_use_result":result});
        let said = s.line(&done.to_string());
        let [Said::Event(Event::Edit(files))] = &said[..] else { panic!("no edit: {said:?}") };
        assert_eq!(files[0].change, change, "{result}");
    }
}
