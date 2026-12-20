use super::*;
use crate::harness::{Inspection, Report, Server};

#[test]
fn model_and_mode_changes_respect_the_selected_profiles_catalog() {
    let mut s = session(RuntimeMode::ApprovalRequired, |_| {});
    let start = Start { dir: PathBuf::from(&s.cwd), prompt: "start".into(), ..Start::default() };
    let catalog = Catalog {
        models: ["provider-default", "second"]
            .map(|m| Model { id: m.into(), name: m.into(), efforts: Vec::new() })
            .into(),
        modes: vec![RuntimeMode::ApprovalRequired],
    };
    s.p = super::super::conversation(&start, Some(catalog)).1;
    s.open_thread();
    s.feed(TURN_ANSWER);
    s.feed(COMPLETED);
    assert!(matches!(&s.p.command(Command::SetMode(RuntimeMode::FullAccess))[..], [Said::Event(Event::Warning(_))]));
    assert!(matches!(&s.p.command(Command::SetModel("missing".into()))[..], [Said::Event(Event::Warning(_))]));
    assert_eq!(
        s.p.command(Command::SetModel("default".into())),
        [Said::Event(Event::ModelChanged("provider-default".into()))]
    );
    assert_eq!(s.p.command(Command::SetModel("second".into())), [Said::Event(Event::ModelChanged("second".into()))]);
    let next = sent(&s.p.command(Command::Prompt("next".into())));
    assert_eq!(next[0]["params"]["model"], "second");
    assert_eq!(next[0]["params"]["approvalPolicy"], "untrusted");
}

#[test]
fn a_usage_limit_update_reports_the_reset_and_workspace_reason_separately_from_tokens() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let p = json!({"rateLimits":{"limitName":"Codex","primary":{"windowDurationMins":300,"usedPercent":100,"resetsAt":1893456000_i64},"rateLimitReachedType":"workspace_member_credits_depleted"}});
    let update = json!({"method":"account/rateLimits/updated","params":p}).to_string();
    let warnings = events(&s.feed(&update));
    assert!(
        matches!(&warnings[..],[Event::Warning(w)] if w.contains("5 hours") && w.contains("2030-01-01") && w.contains("workspace") && w.contains("credits")),
        "{warnings:?}"
    );
}

#[test]
fn a_server_report_waits_for_the_last_page_and_never_prints_configuration() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    s.feed(COMPLETED);
    let requests = sent(&s.p.command(Command::Inspect(Inspection::Servers)));
    assert_eq!(requests[0]["method"], "mcpServerStatus/list");
    assert_eq!(requests[0]["params"]["threadId"], THREAD);
    let reply = |id: &Value, name: &str, cursor: Option<&str>| {
        json!({"id":id,"result":{
            "data":[{"name":name,"authStatus":"notLoggedIn","config":{"headers":{"secret":"do not print"}}}],
            "nextCursor":cursor
        }})
        .to_string()
    };
    let next = s.feed(&reply(&requests[0]["id"], "a", Some("page-two")));
    assert!(events(&next).is_empty(), "{next:?}");
    let follow = sent(&next);
    assert_eq!(follow[0]["params"]["cursor"], "page-two");
    let done = s.feed(&reply(&follow[0]["id"], "b", None));
    assert_eq!(
        events(&done),
        [Event::Report(Report::Servers(
            ["a", "b"].map(|name| Server { name: name.into(), status: "Sign in with Codex".into() }).into()
        ))]
    );
}

#[test]
fn skill_discovery_uses_the_threads_folder_and_omits_disabled_entries() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    s.feed(COMPLETED);
    let sent = sent(&s.p.command(Command::Inspect(Inspection::Skills)));
    assert_eq!(sent[0]["params"]["cwds"], json!([s.cwd]));
    let reply = json!({"id":sent[0]["id"],"result":{"data":[{"skills":[{"name":"lint","enabled":true},{"name":"gone","enabled":false},{"name":"lint"}]}]}});
    assert_eq!(events(&s.feed(&reply.to_string())), [Event::Report(Report::Skills(vec!["lint".into()]))]);
}

#[test]
fn a_proposal_and_its_progress_belong_only_to_the_turn_we_started() {
    let mut s = live(RuntimeMode::ApprovalRequired);
    let frame = |turn: &str| {
        json!({"method":"item/completed","params":{"threadId":THREAD,"turnId":turn,"item":{"type":"plan","id":"p","text":"Refactor the parser."}}}).to_string()
    };
    assert!(s.feed(&frame("elsewhere")).is_empty());
    let proposal = events(&s.feed(&frame(TURN)));
    assert!(
        proposal.iter().any(|e| e.line().contains("Proposed plan") && e.line().contains("Refactor the parser.")),
        "{proposal:?}"
    );
    let update = json!({"method":"turn/plan/updated","params":{"threadId":THREAD,"turnId":TURN,"plan":[{"step":"Run tests","status":"inProgress"},{"step":"Report","status":"pending"}]}});
    let report = events(&s.feed(&update.to_string()));
    assert!(report.iter().any(|e| e.line().contains("Run tests") && e.line().contains("Report")), "{report:?}");
}

#[test]
fn codex_uses_its_own_plan_instructions_and_clears_them_before_implementation() {
    let mut s = session(RuntimeMode::AutoAcceptEdits, |r| {
        r.planning = true;
        r.effort = Some("medium".into());
    });
    let first = s.open_thread();
    assert_eq!(
        first["params"]["collaborationMode"],
        json!({"mode":"plan","settings":{"model":"gpt-6-luna","reasoning_effort":"medium"}})
    );
    assert_eq!(first["params"]["sandboxPolicy"]["type"], "readOnly");
    s.feed_all(&[TURN_ANSWER, COMPLETED]);
    assert_eq!(s.p.command(Command::SetPlanning(false)), [Said::Event(Event::PlanningChanged(false))]);
    let next = sent(&s.p.command(Command::Prompt("implement".into())));
    assert_eq!(next[0]["params"]["collaborationMode"]["mode"], "default");
    assert_eq!(next[0]["params"]["sandboxPolicy"]["type"], "workspaceWrite");
}
