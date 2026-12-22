//! What Codex asks the person, and what goes back: every request is asked of a person or
//! refused in Codex's own terms, and none is left waiting.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::tests::{CHILD, THREAD, TURN, asked, elsewhere, events, live, sent, warning};
use crate::harness::session::Said;
use crate::harness::{Answer, ApprovalKind, Choice, Command, Ending, Event, Grants, Question, Request, RuntimeMode};

const APPROVAL: &str = r#"{"method":"item/commandExecution/requestApproval","id":0,"params":{"kind":"command","threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","itemId":"exec-27a5","startedAtMs":1,"environmentId":"local","command":"/bin/bash -lc \"printf x > x.txt\"","cwd":"<cwd>","commandActions":[{"type":"unknown","command":"printf x > x.txt"}]}}"#;
const CHANGING: &str = r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"exec-114e","changes":[{"path":"<cwd>/.codex-probe-write-action.txt","kind":{"type":"add"},"diff":"codex app-server approval fixture.\n"}],"status":"inProgress"},"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","startedAtMs":1}}"#;
const FILE_APPROVAL: &str = r#"{"method":"item/fileChange/requestApproval","id":1,"params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","itemId":"exec-114e","startedAtMs":1,"reason":null,"grantRoot":null}}"#;
const QUESTIONS: &str = r#"{"method":"item/tool/requestUserInput","id":0,"params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turnId":"01a0d5ed-670e-7032-9a87-707c736491a6","itemId":"call_wGA0","questions":[{"id":"schema_preference","header":"Fixture","question":"Should this fixture prefer strict schemas or UI flexibility?","isOther":true,"isSecret":false,"options":[{"label":"Strict schemas (Recommended)","description":"Keep fixture data tightly validated."},{"label":"UI flexibility","description":"Allow looser fixture shapes."}]}],"isBlocking":true,"autoResolutionMs":null}}"#;
const RESOLVED: &str =
    r#"{"method":"serverRequest/resolved","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","requestId":0}}"#;
const COMPLETED: &str = r#"{"method":"turn/completed","params":{"threadId":"01a0d5ed-65ea-7d42-b8e9-d06f045cfa86","turn":{"id":"01a0d5ed-670e-7032-9a87-707c736491a6","items":[],"status":"completed","error":null}}}"#;

/// The same request under another id.
fn as_id(frame: &str, id: u64) -> String {
    let mut message: Value = serde_json::from_str(frame).unwrap();
    message["id"] = json!(id);
    message.to_string()
}

fn answers(pairs: &[(&str, &[&str])]) -> Answer {
    let map: BTreeMap<String, Vec<String>> =
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect())).collect();
    Answer::Submit(map)
}

fn result(said: &[Said]) -> Value {
    let replies = sent(said);
    assert_eq!(replies.len(), 1, "one reply: {said:?}");
    replies[0].clone()
}

#[test]
fn command_approvals_are_asked_in_every_mode_and_answered_in_codexs_words() {
    for mode in RuntimeMode::ALL {
        let mut s = live(mode);
        let mut ids = Vec::new();
        for (n, answer, decision) in [
            (10, Answer::Allow, "accept"),
            (11, Answer::AllowSession, "acceptForSession"),
            (12, Answer::Deny, "decline"),
            (13, Answer::Cancel, "cancel"),
        ] {
            let ask = asked(&s.feed(&as_id(APPROVAL, n)));
            assert_eq!(
                ask.request,
                Request::Approval {
                    kind: ApprovalKind::Command,
                    detail: "/bin/bash -lc \"printf x > x.txt\"".to_owned(),
                    grants: Grants::OnceOrSession
                },
                "{mode:?} asks a person: no mode grants by itself"
            );
            ids.push(ask.id);
            let reply = result(&s.p.command(Command::Answer(ask.id, answer)));
            assert_eq!(reply, json!({ "id": n, "result": { "decision": decision } }));
        }
        ids.dedup();
        assert_eq!(ids.len(), 4, "each ask is its own");
    }

    let mut s = live(RuntimeMode::ApprovalRequired);
    let limited =
        APPROVAL.replace(r#""kind":"command","#, r#""kind":"command","availableDecisions":["accept","decline"],"#);
    let ask = asked(&s.feed(&limited));
    assert!(matches!(ask.request, Request::Approval { grants: Grants::Once, .. }));
    let refused = s.p.command(Command::Answer(ask.id, Answer::AllowSession));
    assert_eq!(refused, [warning("That answer doesn't fit what Codex asked.")]);
    assert_eq!(result(&s.p.command(Command::Answer(ask.id, Answer::Allow)))["result"]["decision"], "accept");

    let network = APPROVAL.replace(r#""kind":"command","#, r#""kind":"command","networkApprovalContext":{"host":"crates.io","protocol":"https"},"reason":"to fetch dependencies","#);
    let ask = asked(&s.feed(&as_id(&network, 2)));
    assert_eq!(
        ask.description(),
        "Connect to crates.io over https\n/bin/bash -lc \"printf x > x.txt\"\nto fetch dependencies"
    );
}

#[test]
fn file_change_approvals_name_the_files_the_change_touches() {
    let mut s = live(RuntimeMode::AutoAcceptEdits);
    assert!(s.feed(CHANGING).is_empty());
    let ask = asked(&s.feed(FILE_APPROVAL));
    assert_eq!(
        ask.request,
        Request::Approval {
            kind: ApprovalKind::Edit,
            detail: "Change files: added .codex-probe-write-action.txt\ncodex app-server approval fixture.\n"
                .to_owned(),
            grants: Grants::OnceOrSession
        }
    );
    let reply = result(&s.p.command(Command::Answer(ask.id, Answer::AllowSession)));
    assert_eq!(reply, json!({ "id": 1, "result": { "decision": "acceptForSession" } }));
    let resolved = RESOLVED.replace(r#""requestId":0"#, r#""requestId":1"#);
    assert!(s.feed(&resolved).is_empty(), "already answered here");
}

#[test]
fn a_permission_grant_is_exactly_what_was_asked_for_the_turn_or_the_session() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let profile = json!({
        "fileSystem": {
            "read": null,
            "write": ["<cwd>/notes"],
            "entries": [{ "access": "read", "path": { "type": "special", "value": { "kind": "project_roots", "subpath": null } } }],
        },
        "network": { "enabled": true },
    });
    let request = |id: u64, permissions: &Value| {
        json!({ "method": "item/permissions/requestApproval", "id": id, "params": {
            "threadId": THREAD, "turnId": TURN, "itemId": "call_perm", "startedAtMs": 1, "cwd": "<cwd>",
            "permissions": permissions, "reason": "to save notes",
        }})
        .to_string()
    };
    let granted = json!({
        "fileSystem": {
            "write": [format!("{}/notes", s.cwd)],
            "entries": [{ "access": "read", "path": { "type": "special", "value": { "kind": "project_roots" } } }],
        },
        "network": { "enabled": true },
    });
    for (id, answer, grant, scope) in [
        (5, Answer::AllowSession, granted.clone(), "session"),
        (6, Answer::Allow, granted, "turn"),
        (7, Answer::Deny, json!({}), "turn"),
    ] {
        let ask = asked(&s.feed(&request(id, &profile)));
        let detail = format!("More access: write {}/notes; read the project; network access\nto save notes", s.cwd);
        assert_eq!(
            ask.request,
            Request::Approval { kind: ApprovalKind::Permissions, detail, grants: Grants::OnceOrSession }
        );
        let reply = result(&s.p.command(Command::Answer(ask.id, answer)));
        assert_eq!(reply, json!({ "id": id, "result": { "permissions": grant, "scope": scope } }));
    }

    let unknown = json!({ "fileSystem": { "write": ["/x"], "execute": ["/y"] } });
    let said = s.feed(&request(8, &unknown));
    assert_eq!(result(&said), json!({ "id": 8, "result": { "permissions": {}, "scope": "turn" } }));
    assert!(
        matches!(&events(&said)[..], [Event::Warning(w)] if w.starts_with("Declined permissions git-ex-machina can't read")),
        "{said:?}"
    );
}

#[test]
fn the_agents_questions_get_answers_in_its_own_shape() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let ask = asked(&s.feed(QUESTIONS));
    let choice =
        |label: &str, description: &str| Choice { label: label.to_owned(), description: description.to_owned() };
    assert_eq!(
        ask.request,
        Request::Questions(vec![Question {
            id: "schema_preference".to_owned(),
            prompt: "Should this fixture prefer strict schemas or UI flexibility?".to_owned(),
            options: vec![
                choice("Strict schemas (Recommended)", "Keep fixture data tightly validated."),
                choice("UI flexibility", "Allow looser fixture shapes."),
            ],
            multiple: false,
            free_text: true,
            required: true,
            secret: false,
        }])
    );
    let missing = s.p.command(Command::Answer(ask.id, answers(&[("other", &["x"])])));
    assert_eq!(missing, [warning("That answer doesn't fit what Codex asked.")], "the host's check holds here too");
    let picked = answers(&[("schema_preference", &["Strict schemas (Recommended)"])]);
    let reply = result(&s.p.command(Command::Answer(ask.id, picked)));
    assert_eq!(
        reply,
        json!({ "id": 0, "result": { "answers": { "schema_preference": { "answers": ["Strict schemas (Recommended)"] } } } })
    );

    let again = asked(&s.feed(&as_id(QUESTIONS, 3)));
    assert_eq!(
        result(&s.p.command(Command::Answer(again.id, Answer::Cancel))),
        json!({ "id": 3, "result": { "answers": {} } })
    );
}

fn elicitation(id: u64, params: Value) -> String {
    let mut params = params;
    params["threadId"] = json!(THREAD);
    json!({ "method": "mcpServer/elicitation/request", "id": id, "params": params }).to_string()
}

#[test]
fn an_mcp_servers_elicitation_is_answered_as_the_server_asked() {
    let mut s = live(RuntimeMode::FullAccess);

    // Codex's yes-or-no before an MCP tool call, which may hold for the session.
    let tool = elicitation(
        20,
        json!({
            "turnId": TURN, "serverName": "codex_apps", "mode": "form",
            "message": "Allow ChatGPT to use Linear?",
            "requestedSchema": { "type": "object", "properties": {} },
            "_meta": { "codex_approval_kind": "mcp_tool_call", "tool_name": "linear_search", "persist": ["session", "always"] },
        }),
    );
    let ask = asked(&s.feed(&tool));
    let detail = "codex_apps: Allow ChatGPT to use Linear?\nTool: linear_search\nCodex listed no arguments.".to_owned();
    assert_eq!(
        ask.request,
        Request::Approval { kind: ApprovalKind::Tool, detail, grants: Grants::OnceOrAlways { session: true } }
    );
    let reply = result(&s.p.command(Command::Answer(ask.id, Answer::AllowSession)));
    assert_eq!(reply["result"], json!({ "action": "accept", "content": {}, "_meta": { "persist": "session" } }));
    let ask = asked(&s.feed(&as_id(&tool, 31)));
    let reply = result(&s.p.command(Command::Answer(ask.id, Answer::AllowAlways)));
    assert_eq!(reply["result"], json!({ "action": "accept", "content": {}, "_meta": { "persist": "always" } }));
    let ask = asked(&s.feed(&as_id(&tool, 32)));
    let reply = result(&s.p.command(Command::Answer(ask.id, Answer::Allow)));
    assert_eq!(reply["result"], json!({ "action": "accept", "content": {} }));

    // A form, with each field's answer typed as its schema says.
    let form = elicitation(
        21,
        json!({
            "serverName": "deploy", "mode": "form", "message": "Where should this go?",
            "requestedSchema": { "type": "object", "required": ["env"], "properties": {
                "env": { "type": "string", "title": "Environment", "oneOf": [{ "const": "prod", "title": "Production" }, { "const": "dev", "title": "Development" }] },
                "replicas": { "type": "integer", "title": "Replicas" },
                "confirm": { "type": "boolean", "title": "Confirm" },
                "tags": { "type": "array", "title": "Tags", "items": { "type": "string", "enum": ["web", "api"] } },
                "note": { "type": "string", "description": "A note for the log" },
            }},
        }),
    );
    let ask = asked(&s.feed(&form));
    let Request::Questions(questions) = &ask.request else { panic!("a form asks questions: {ask:?}") };
    let q = |id: &str| questions.iter().find(|q| q.id == id).unwrap_or_else(|| panic!("{id} in {questions:?}"));
    let labels = |id: &str| q(id).options.iter().map(|o| o.label.clone()).collect::<Vec<_>>();
    assert_eq!(
        (labels("env"), q("env").multiple, q("env").free_text),
        (vec!["Production".to_owned(), "Development".to_owned()], false, false)
    );
    assert_eq!((labels("tags"), q("tags").multiple), (vec!["web".to_owned(), "api".to_owned()], true));
    assert_eq!(labels("confirm"), ["Yes", "No"]);
    assert!(q("replicas").free_text && q("note").free_text);
    assert_eq!(q("note").prompt.lines().last(), Some("A note for the log"));
    assert!(questions[0].prompt.starts_with("deploy: Where should this go?\n"), "{:?}", questions[0].prompt);
    let form_answer = |replicas: &str| {
        answers(&[
            ("env", &["Production"]),
            ("replicas", &[replicas]),
            ("confirm", &["Yes"]),
            ("tags", &["web", "api"]),
            ("note", &["ship it"]),
        ])
    };
    let wrong = s.p.command(Command::Answer(ask.id, form_answer("three")));
    assert_eq!(wrong, [warning("Replicas needs a whole number.")], "the ask stays open for another answer");
    let reply = result(&s.p.command(Command::Answer(ask.id, form_answer("3"))));
    let content = json!({ "env": "prod", "replicas": 3, "confirm": true, "tags": ["web", "api"], "note": "ship it" });
    assert_eq!(reply, json!({ "id": 21, "result": { "action": "accept", "content": content } }));

    let minimal = asked(&s.feed(&form.replace(r#""id":21"#, r#""id":24"#)));
    assert!(!minimal.accepts(&answers(&[("replicas", &["2"])])));
    let required = answers(&[("env", &["Development"])]);
    assert!(minimal.accepts(&required), "the other questions are optional");
    let sent = result(&s.p.command(Command::Answer(minimal.id, required)));
    assert_eq!(sent["result"]["content"], json!({"env":"dev"}));

    // A link to open: yes is the person's consent to open it.
    let link = elicitation(
        22,
        json!({
            "turnId": TURN, "serverName": "figma", "mode": "url", "elicitationId": "el-1",
            "message": "Sign in to Figma", "url": "https://figma.example/auth",
        }),
    );
    let ask = asked(&s.feed(&link));
    let detail = "figma: Sign in to Figma\nhttps://figma.example/auth".to_owned();
    assert_eq!(ask.request, Request::Approval { kind: ApprovalKind::Elicitation, detail, grants: Grants::Once });
    assert_eq!(result(&s.p.command(Command::Answer(ask.id, Answer::Allow)))["result"], json!({ "action": "accept" }));
    let no = asked(&s.feed(&form.replace(r#""id":21"#, r#""id":23"#)));
    assert_eq!(result(&s.p.command(Command::Answer(no.id, Answer::Deny)))["result"], json!({ "action": "decline" }));

    // Without a turn running, no one is asked.
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
    let said = s.feed(&tool.replace(r#""id":20"#, r#""id":24"#));
    assert_eq!(result(&said), json!({ "id": 24, "result": { "action": "cancel" } }));
}

#[test]
fn remembering_an_mcp_decision_requires_an_explicit_offer_on_this_request() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    for (n, meta) in [
        json!({"allowPersistentApproval": true}),
        json!({"persist": "always"}),
        json!({"persist": "never_always"}),
        json!({"allowPersistentApproval": "true"}),
        json!({"persist": ["session"]}),
        json!({}),
    ]
    .into_iter()
    .enumerate()
    {
        let frame = elicitation(
            40 + n as u64,
            json!({
                "turnId": TURN, "serverName": "design", "mode": "form", "message": "List designs?",
                "requestedSchema": { "type": "object", "properties": {} }, "_meta": meta,
            }),
        );
        let ask = asked(&s.feed(&frame));
        assert_eq!(ask.accepts(&Answer::AllowSession), n == 4);
        assert_eq!(ask.accepts(&Answer::AllowAlways), n < 2);
        if n >= 2 {
            assert_eq!(
                s.p.command(Command::Answer(ask.id, Answer::AllowAlways)),
                [warning("That answer doesn't fit what Codex asked.")]
            );
        }
        let reply = result(&s.p.command(Command::Answer(ask.id, Answer::Deny)));
        assert_eq!(reply["result"], json!({ "action": "decline" }));
    }
}

#[test]
fn an_ask_codex_settles_or_its_turn_outlives_is_resolved() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let ask = asked(&s.feed(APPROVAL));
    assert!(s.feed(&elsewhere(RESOLVED, CHILD, TURN)).is_empty(), "another thread's request 0");
    assert_eq!(s.feed(RESOLVED), [Said::Event(Event::Resolved(ask.id))]);
    let late = s.p.command(Command::Answer(ask.id, Answer::Allow));
    assert_eq!(late, [warning("That request is no longer open.")], "and nothing goes to Codex");

    let stale = asked(&s.feed(&as_id(QUESTIONS, 9)));
    assert_eq!(s.feed(COMPLETED), [Said::Event(Event::Resolved(stale.id)), Said::TurnEnded(Ending::Completed)]);
    assert_eq!(s.p.command(Command::Answer(stale.id, Answer::Cancel)), [warning("That request is no longer open.")]);
}

#[test]
fn a_request_no_one_should_answer_is_refused_without_leaving_codex_waiting() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let unknown =
        s.feed(r#"{"id":40,"method":"account/chatgptAuthTokens/refresh","params":{"reason":"unauthorized"}}"#);
    assert_eq!(
        result(&unknown),
        json!({ "id": 40, "error": { "code": -32601, "message": "git-ex-machina doesn't handle account/chatgptAuthTokens/refresh" } })
    );

    let child = s.feed(&as_id(&elsewhere(APPROVAL, CHILD, "01a0da41-bcb8-7a32-ad7a-f16d41eac795"), 41));
    assert_eq!(result(&child), json!({ "id": 41, "result": { "decision": "decline" } }));
    assert_eq!(
        events(&child),
        [Event::Warning("Declined a subagent's request: /bin/bash -lc \"printf x > x.txt\"".to_owned())]
    );

    let late = s.feed(&as_id(&elsewhere(QUESTIONS, THREAD, "01a0d5ed-0000-old-turn"), 42));
    assert_eq!(result(&late), json!({ "id": 42, "result": { "answers": {} } }));
    assert!(
        matches!(&events(&late)[..], [Event::Warning(w)] if w.starts_with("Declined a request from a turn that's over"))
    );

    let nameless =
        s.feed(r#"{"id":43,"method":"item/fileChange/requestApproval","params":{"itemId":"x","startedAtMs":1}}"#);
    assert_eq!(result(&nameless), json!({ "id": 43, "result": { "decision": "decline" } }));
    let tool = s.feed(&format!(r#"{{"id":44,"method":"item/tool/call","params":{{"threadId":"{THREAD}","turnId":"{TURN}","callId":"c","tool":"t","arguments":{{}}}}}}"#));
    assert_eq!(result(&tool), json!({ "id": 44, "result": { "contentItems": [], "success": false } }));
    let odd = elicitation(45, json!({ "turnId": TURN, "serverName": "x", "mode": "carrier-pigeon", "message": "?" }));
    assert_eq!(result(&s.feed(&odd)), json!({ "id": 45, "result": { "action": "cancel" } }));

    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)], "no ask was left open");
    let after = s.feed(&as_id(APPROVAL, 46));
    assert_eq!(result(&after), json!({ "id": 46, "result": { "decision": "decline" } }));
}

#[test]
fn a_known_subagent_can_ask_but_cannot_resolve_or_end_the_parent_turn() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let parent = asked(&s.feed(&as_id(APPROVAL, 100)));
    let child = |method: &str, params: Value| json!({"method":method,"params":params}).to_string();
    s.feed(&child("thread/started", json!({"thread":{"id":CHILD,"parentThreadId":THREAD,"agentNickname":"Ada"}})));
    s.feed(&child("turn/started", json!({"threadId":CHILD,"turn":{"id":"child-turn"}})));
    let frame = |text: &str| elsewhere(text, CHILD, "child-turn");
    s.feed(&frame(CHANGING));
    let ask = asked(&s.feed(&frame(FILE_APPROVAL)));
    let desc = ask.description();
    assert!(desc.contains("Ada") && desc.contains("codex app-server approval fixture."), "{desc}");
    let resolved = |thread: &str, id: u64| child("serverRequest/resolved", json!({"threadId":thread,"requestId":id}));
    assert!(s.feed(&resolved(THREAD, 1)).is_empty());
    assert!(s.feed(&resolved(CHILD, 100)).is_empty());
    assert_eq!(s.feed(&resolved(CHILD, 1)), [Said::Event(Event::Resolved(ask.id))]);
    let second = asked(&s.feed(&frame(&as_id(APPROVAL, 101))));
    assert_eq!(s.feed(&frame(COMPLETED)), [Said::Event(Event::Resolved(second.id))]);
    let stale = s.feed(&frame(&as_id(APPROVAL, 102)));
    assert_eq!(result(&stale)["result"]["decision"], "decline");
    assert_eq!(result(&s.p.command(Command::Answer(parent.id, Answer::Deny)))["id"], 100);
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
}

#[test]
fn secrets_are_marked_and_duplicate_question_ids_are_declined() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let mut frame: Value = serde_json::from_str(QUESTIONS).unwrap();
    let q = &mut frame["params"]["questions"][0];
    q["isSecret"] = json!(true);
    let copy = q.clone();
    let ask = asked(&s.feed(&frame.to_string()));
    assert!(matches!(ask.request, Request::Questions(ref fields) if fields[0].secret));
    frame["id"] = json!(15);
    frame["params"]["questions"].as_array_mut().unwrap().push(copy);
    assert_eq!(result(&s.feed(&frame.to_string()))["result"]["answers"], json!({}));
}

#[test]
fn command_approval_includes_the_working_folder_and_every_extra_permission() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let mut v: Value = serde_json::from_str(APPROVAL).unwrap();
    let params = &mut v["params"];
    params["additionalPermissions"] = json!({"network":{"enabled":true},"fileSystem":{"write":["/other/files"]}});
    params["cwd"] = json!("/other/checkout");
    let ask = asked(&s.feed(&v.to_string()));
    let text = ask.description();
    assert!(text.contains("/other/checkout") && text.contains("/other/files") && text.contains("network"), "{text}");
    v["id"] = json!(109);
    v["params"]["additionalPermissions"]["futureScope"] = json!(true);
    assert_eq!(result(&s.feed(&v.to_string()))["result"]["decision"], "decline");
}

#[test]
fn every_command_answer_respects_the_offered_scope() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let mut f: Value = serde_json::from_str(APPROVAL).unwrap();
    f["params"]["kind"] = json!("humanCommand");
    let human = asked(&s.feed(&f.to_string()));
    assert!(human.accepts(&Answer::Allow));
    assert!(!human.accepts(&Answer::AllowSession));
    f["id"] = json!(102);
    f["params"]["kind"] = json!("command");
    f["params"]["availableDecisions"] = json!(["acceptForSession", "decline"]);
    let session = asked(&s.feed(&f.to_string()));
    assert!(session.accepts(&Answer::AllowSession));
    assert!(!session.accepts(&Answer::Allow));
    f["id"] = json!(103);
    f["params"]["availableDecisions"] = json!(["accept", "cancel"]);
    let cancel = asked(&s.feed(&f.to_string()));
    let reply = result(&s.p.command(Command::Answer(cancel.id, Answer::Deny)));
    assert_eq!(reply["result"]["decision"], "cancel");
    f["id"] = json!(104);
    f["params"]["availableDecisions"] = json!(["decline"]);
    assert_eq!(result(&s.feed(&f.to_string()))["result"]["decision"], "decline");
}

#[test]
fn legacy_approvals_keep_argument_boundaries_and_use_the_active_conversation() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let mut frame = json!({"id":104, "method":"execCommandApproval", "params":{
        "conversationId":THREAD, "callId":"exec-1", "cwd":"/repo", "reason":"Check status",
        "command":["git","status","--","two words","a'b",""], "parsedCmd":[]
    }});
    for (n, (answer, decision)) in [
        (Answer::Allow, json!("approved")),
        (Answer::AllowSession, json!("approved_for_session")),
        (Answer::Deny, json!({"denied":{"rejection":"User declined the request."}})),
        (Answer::Cancel, json!("abort")),
    ]
    .into_iter()
    .enumerate()
    {
        frame["id"] = json!(n + 104);
        let ask = asked(&s.feed(&frame.to_string()));
        assert!(ask.description().contains(r#"["git","status","--","two words","a'b",""]"#));
        assert!(ask.description().contains("Check status"));
        assert!(!ask.accepts(&Answer::AllowAlways));
        assert_eq!(
            result(&s.p.command(Command::Answer(ask.id, answer))),
            json!({"id":n+104, "result":{"decision":decision}})
        );
    }
    let denied = json!({"decision":{"denied":{"rejection":"User declined the request."}}});
    frame["params"]["conversationId"] = json!("elsewhere");
    assert_eq!(result(&s.feed(&frame.to_string()))["result"], denied);
    frame["params"]["conversationId"] = json!(THREAD);
    frame["params"]["command"] = json!(["git", null]);
    assert_eq!(result(&s.feed(&frame.to_string()))["result"], denied);
}

#[test]
fn legacy_patch_approval_shows_the_diff_and_refuses_a_request_after_the_turn_ends() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let mut frame = json!({"id":108, "method":"applyPatchApproval", "params":{
        "conversationId":THREAD,"callId":"patch-1","reason":"Update app name",
        "fileChanges":{
            "old.md":{"type":"update","move_path":"new.md","unified_diff":"-foo\n+bar"},
            "unused":{"type":"delete","content":"goodbye"},
            "added":{"type":"add","content":"hello"}
        }
    }});
    let ask = asked(&s.feed(&frame.to_string()));
    assert!(matches!(ask.request, Request::Approval { kind: ApprovalKind::Edit, .. }));
    for part in ["old.md", "new.md", "-foo\n+bar", "Delete", "unused", "added", "hello", "Update app name"] {
        assert!(ask.description().contains(part), "{part} missing from {}", ask.description());
    }
    assert!(ask.accepts(&Answer::Allow));
    assert_eq!(result(&s.p.command(Command::Answer(ask.id, Answer::Allow)))["result"]["decision"], "approved");
    frame["id"] = json!(109);
    frame["params"]["grantRoot"] = json!("/other");
    let ask = asked(&s.feed(&frame.to_string()));
    assert!(ask.description().contains("/other"));
    assert!(!ask.accepts(&Answer::Allow));
    assert!(ask.accepts(&Answer::AllowSession));
    s.feed(COMPLETED);
    frame["id"] = json!(110);
    assert!(result(&s.feed(&frame.to_string()))["result"]["decision"]["denied"].is_object());
}

/// An MCP tool call's approval, as Codex sends it: the call's arguments only travel in `_meta`.
fn mcp_call(id: u64, meta: &Value) -> String {
    let mut full = json!({ "codex_approval_kind": "mcp_tool_call", "tool_name": "delete_repository", "persist": ["session", "always"] });
    full.as_object_mut().unwrap().extend(meta.as_object().unwrap().clone());
    elicitation(
        id,
        json!({ "turnId": TURN, "serverName": "github", "mode": "form",
        "message": "Allow the github MCP server to run tool \"delete_repository\"?",
        "requestedSchema": { "type": "object", "properties": {} }, "_meta": full }),
    )
}

#[test]
fn an_mcp_tools_approval_shows_the_arguments_it_would_run_with() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let named = asked(&s.feed(&mcp_call(
        70,
        &json!({ "tool_params": { "owner": "acme", "repo": "production", "force": true },
            "tool_params_display": [{ "name": "repo", "value": "production", "display_name": "Repository" }] }),
    )));
    let shown = named.description();
    for part in ["delete_repository", r#""owner": "acme""#, r#""repo": "production""#, r#""force": true"#] {
        assert!(shown.contains(part), "{part:?} is missing from\n{shown}");
    }
    let display = asked(&s.feed(&mcp_call(
        71,
        &json!({ "tool_params_display": [{ "name": "repo", "value": "production", "display_name": "Repository" }] }),
    )));
    assert!(display.description().contains("Repository") && display.description().contains("production"));
    let bare = asked(&s.feed(&mcp_call(72, &json!({}))));
    assert!(bare.description().contains("Codex listed no arguments"), "{}", bare.description());
}

#[test]
fn a_rename_approval_names_the_file_it_moves_and_where_to() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    s.feed(&CHANGING.replace(
        r#"{"path":"<cwd>/.codex-probe-write-action.txt","kind":{"type":"add"},"diff":"codex app-server approval fixture.\n"}"#,
        r#"{"path":"<cwd>/src/main.rs","kind":{"type":"update","move_path":"<cwd>/tmp/x.rs"},"diff":"-a\n+b\n"}"#,
    ));
    let shown = asked(&s.feed(FILE_APPROVAL)).description();
    assert!(shown.starts_with("Change files: moved src/main.rs → tmp/x.rs\n"), "{shown}");
}

#[test]
fn a_file_change_that_names_no_files_is_declined_unseen() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let said = s.feed(FILE_APPROVAL);
    assert_eq!(result(&said)["result"]["decision"], "decline");
    assert!(matches!(&events(&said)[..], [Event::Warning(why)] if why.contains("which files")), "{said:?}");
}

#[test]
fn a_subagents_open_request_is_declined_when_the_parent_turn_ends() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let child = |method: &str, params: Value| json!({"method":method,"params":params}).to_string();
    s.feed(&child("thread/started", json!({"thread":{"id":CHILD,"parentThreadId":THREAD,"agentNickname":"Ada"}})));
    s.feed(&child("turn/started", json!({"threadId":CHILD,"turn":{"id":"child-turn"}})));
    let ask = asked(&s.feed(&elsewhere(&as_id(APPROVAL, 101), CHILD, "child-turn")));
    let end = s.feed(COMPLETED);
    assert_eq!(result(&end), json!({ "id": 101, "result": { "decision": "decline" } }));
    let told = events(&end);
    assert!(told.contains(&Event::Resolved(ask.id)), "{told:?}");
    assert!(told.iter().any(|e| matches!(e, Event::Warning(w) if w.contains("Ada"))), "{told:?}");
    assert_eq!(end.last(), Some(&Said::TurnEnded(Ending::Completed)));
}
