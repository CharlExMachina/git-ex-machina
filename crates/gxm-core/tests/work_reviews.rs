//! What the work list says about a pull request's review and checks, against a world's GitHub that
//! answers as the real one does: it never offers to merge what GitHub would hold, never claims a
//! check passed that hasn't said so, reads every thread and every request, and survives answers
//! that make no sense.

use std::sync::Arc;

use gxm_core::forge::model::Pull;
use gxm_core::forge::{self, Forge, ForgeError};
use gxm_core::remote::Remote;
use gxm_core::work::rules::{self, Next, ThreadState};
use gxm_core::work::{Item, Section, Work};
use gxm_world::fixtures::ANA;
use gxm_world::hub::{self, CheckData, CommentData, PullData, Reporter, ThreadData, Verdict};
use gxm_world::{World, days, hours};
use serde_json::json;

/// The world's GitHub, for `owner`'s repository calc.
fn github(w: &World, owner: &str) -> Arc<dyn Forge> {
    let mut env = w.env().clone();
    env.forge.github_token = Some(hub::TOKEN.to_owned());
    let remote =
        Remote::parse(&format!("git@github.com:{owner}/calc.git")).unwrap_or_else(|| panic!("{owner}'s remote"));
    forge::connect(&env, &remote).unwrap_or_else(|e| panic!("{}", e.message()))
}

/// What the list says about Ana's #1: what's next, where its review stands, and why it's stuck.
fn said(w: &World, work: &Work) -> (Next, String, Vec<String>) {
    let p = work.pull(1).unwrap_or_else(|| panic!("#1 is open"));
    let now = w.env().now();
    let why = rules::stuck(p, "ana-ruiz", work.conflict(1)).iter().map(|r| r.sentence(now)).collect();
    (rules::next(p), rules::review_state(p).0, why)
}

#[test]
fn ana_is_offered_a_merge_only_when_github_would_merge_and_told_why_when_it_wouldnt() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    r.branch("feat/sums");
    let sums = r.commit(ANA, w.ago(days(5)), "Add sums", &["b"]);
    r.push("feat/sums");
    let gh = w.hub();
    let at = |n| w.ago(days(n));
    gh.add_pull("studio", "calc", PullData::new(1, hub::ANA, "feat/sums", &sums, at(5)));
    let edit = |f: &dyn Fn(&mut PullData)| gh.edit_pull("studio", "calc", 1, f);
    let forge = github(&w, "studio");
    let read = || Work::read(w.env(), r.path(), Some(&*forge)).unwrap_or_else(|e| panic!("read the work: {e}"));
    let waits = |why: &str| {
        let (next, _, reasons) = said(&w, &read());
        assert!(matches!(next, Next::Wait(_)), "{next:?}: {reasons:?}");
        assert!(reasons.iter().any(|r| r.contains(why)), "nothing says {why:?}: {reasons:?}");
        assert!(!reasons.iter().any(|r| r.contains("ready to merge")), "{reasons:?}");
    };

    // Kenji approves. Nothing has reported a check, so nothing says one passed.
    edit(&|p| p.review(hub::KENJI, Verdict::Approve, at(4)));
    let (next, _, why) = said(&w, &read());
    assert_eq!(next, Next::Merge, "GitHub would merge it: {why:?}");
    assert_eq!(why, ["Approved, and no checks have reported: ready to merge"]);
    // CI starts, then passes: only now has every check passed.
    edit(&|p| p.checks = vec![CheckData { queued: true, ..CheckData::new("build", true) }]);
    waits("still running");
    edit(&|p| p.checks = vec![CheckData::new("build", true)]);
    assert_eq!(said(&w, &read()).2, ["Approved and every check passed: ready to merge"]);

    // Lea asks for changes, then comments: the request still stands, and GitHub still counts it.
    edit(&|p| p.review(hub::LEA, Verdict::RequestChanges, at(3)));
    waits("Lea asked for changes");
    edit(&|p| p.review(hub::LEA, Verdict::Comment, at(2)));
    waits("Lea asked for changes");
    // Ana asks Lea again: it stands until Lea answers.
    gh.request_review("studio", "calc", 1, hub::LEA, at(1));
    waits("Lea asked for changes");
    waits("Waiting on Lea's review for 1 day");
    assert_eq!(said(&w, &read()).1, "Lea asked for changes");
    edit(&|p| {
        p.requested.clear();
        p.review(hub::LEA, Verdict::Approve, at(1));
    });
    assert_eq!(said(&w, &read()).0, Next::Merge);

    // The repository starts asking for three approvals: two aren't enough.
    let rules = |rules: serde_json::Value| {
        gh.edit_settings("studio", "calc", |s| {
            s.collaborators = ["ana-ruiz", "kenji-mori", "lea-brandt"].map(|l| (l.into(), "write".into())).to_vec();
            s.rulesets = vec![json!({ "id": 1, "name": "main", "target": "branch", "enforcement": "active",
                "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"] } }, "rules": rules })];
        });
    };
    let approvals = |n: u64| json!({ "type": "pull_request", "parameters": { "required_approving_review_count": n } });
    rules(json!([approvals(3)]));
    waits("needs another approving review");
    let error = forge.squash_merge(read().pull(1).unwrap(), "Add sums").unwrap_err().to_string();
    assert!(error.contains("rule violations"), "GitHub refuses it too: {error}");
    rules(json!([approvals(2)]));
    assert_eq!(said(&w, &read()).0, Next::Merge, "two approvals are what it asks for");

    // A required check that never reports holds it, though everything that did report passed.
    rules(json!([{ "type": "required_status_checks", "parameters": {
        "required_status_checks": [{ "context": "build" }, { "context": "deploy" }] } }]));
    waits("GitHub won't merge it yet");
    // So does a base that moved on, where branches must be up to date.
    rules(json!([{ "type": "required_status_checks", "parameters": {
        "required_status_checks": [{ "context": "build" }], "strict_required_status_checks_policy": true } }]));
    assert_eq!(said(&w, &read()).0, Next::Merge);
    r.checkout("main");
    r.commit(ANA, w.ago(hours(9)), "Tidy up", &["c"]);
    r.push("main");
    waits("behind main");
    rules(json!([]));

    // Right after a push GitHub doesn't know yet. That's neither a yes nor a failure.
    gh.set_computing("studio", "calc", 1, true);
    waits("GitHub is still working out");
    assert!(!said(&w, &read()).2.iter().any(|r| r.contains("onflict")));
    gh.set_computing("studio", "calc", 1, false);
    assert_eq!(said(&w, &read()).0, Next::Merge);
}

#[test]
fn every_team_thread_and_request_is_read_and_what_cant_be_is_said() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    let start = r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    let gh = w.hub();
    let at = |n| w.ago(days(n));
    let mut p = PullData::new(1, hub::ANA, "feat/sums", &start, at(5));
    // A hundred and thirty threads, all settled but the last, where Kenji waits for an answer.
    p.threads = (1..=130)
        .map(|n| ThreadData {
            id: format!("T{n}"),
            path: "a".to_owned(),
            line: n,
            side: "RIGHT",
            resolved: n < 130,
            comments: vec![CommentData { author: hub::KENJI, body: format!("Note {n}"), at: at(3), review: None }],
        })
        .collect();
    p.checks = vec![CheckData::new("build", true)];
    gh.add_pull("studio", "calc", p);
    let forge = github(&w, "studio");
    let read = || Work::read(w.env(), r.path(), Some(&*forge)).unwrap_or_else(|e| panic!("read the work: {e}"));

    // Only a team is asked to review it, which isn't no one.
    gh.request_team("studio", "calc", 1, "design", at(2));
    let work = read();
    let (_, review, why) = said(&w, &work);
    assert_eq!(review, "waiting on the design team");
    assert!(why.contains(&"Waiting on the design team's review for 2 days".to_owned()), "{why:?}");
    // And the one open thread is found, past GitHub's first hundred.
    let open = rules::unresolved(work.pull(1).unwrap(), "ana-ruiz");
    let ids: Vec<&str> = open.iter().map(|(t, _)| t.id.as_str()).collect();
    assert_eq!((ids, open[0].1.clone()), (vec!["T130"], ThreadState::NeedsYou));
    assert!(why.contains(&"You haven't answered Kenji's comment in 3 days".to_owned()), "{why:?}");
    assert_eq!(forge.pull(1).unwrap().threads.len(), 130);

    // Losing the second page of threads doesn't hide the pull request, or pass for having none.
    gh.script("ThreadPage", Some(r#"{"errors":[{"message":"Something went wrong"}]}"#));
    let why = said(&w, &read()).2;
    assert!(why.iter().any(|r| r.contains("Some review threads unavailable")), "{why:?}");
    gh.script("ThreadPage", None);

    // A token that may not read the organisation can't name the team, but still reads the work.
    gh.deny_org_access();
    let (_, review, why) = said(&w, &read());
    assert_eq!(review, "waiting on a team");
    assert!(why.iter().any(|r| r.starts_with("Waiting on a team's review")), "{why:?}");
}

#[test]
fn an_answer_that_makes_no_sense_is_an_error_never_a_crash() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    let start = r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    w.hub().add_pull("studio", "calc", PullData::new(1, hub::ANA, "feat/sums", &start, w.ago(days(5))));
    let forge = github(&w, "studio");
    let p = forge.pull(1).unwrap();
    type Ask<'a> = &'a dyn Fn() -> Result<(), ForgeError>;
    let asks: [(&str, Ask<'_>); 6] = [
        ("viewer", &|| forge.viewer().map(drop)),
        ("pulls", &|| forge.pulls().map(drop)),
        ("pull", &|| forge.pull(1).map(drop)),
        ("open_pulls", &|| forge.open_pulls().map(drop)),
        ("proposed", &|| forge.proposed(&["feat/sums"]).map(drop)),
        ("squash_merge", &|| forge.squash_merge(&p, "Add sums")),
    ];
    let broken = [
        "null",
        "[]",
        "\"x\"",
        "7",
        "{}",
        r#"{"data":null}"#,
        r#"{"data":[]}"#,
        r#"{"data":"x"}"#,
        r#"{"data":{}}"#,
        r#"{"data":{"viewer":[],"repository":[],"node":[]}}"#,
        r#"{"data":{"viewer":null,"repository":null,"node":null}}"#,
        r#"{"data":{"viewer":{"login":7},"repository":{"a0":[],"pullRequests":"x","pullRequest":[],"open":[],"merged":7}}}"#,
        r#"{"data":{"repository":{"a0":{"nodes":7},"pullRequests":{"nodes":[7,"x",[]],"pageInfo":[]},"pullRequest":{"number":-1},"open":{"nodes":[[]]}}}}"#,
        r#"{"errors":"x"}"#,
        r#"{"errors":[7]}"#,
    ];
    for body in broken {
        w.hub().script("", Some(body));
        for (name, ask) in &asks {
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask));
            let Ok(answer) = answer else { panic!("{name} crashed on {body}") };
            // Ana's merge says it worked only when GitHub says so. A null viewer is a ghost.
            assert!(answer.is_err(), "{name} read {body} as an answer");
        }
        // A commit nothing is known about has no pull request: at worst that's what this says.
        let landed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| forge.landed_by(&[start.as_str()])));
        assert!(landed.is_ok_and(|l| l.is_err() || l == Ok(std::collections::HashMap::new())), "landed_by on {body}");
    }
}

#[test]
fn a_check_runs_again_by_its_own_id_and_a_refusal_says_what_github_said() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    let start = r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    let gh = w.hub();
    let mut p = PullData::new(1, hub::ANA, "feat/sums", &start, w.ago(days(5)));
    // Two workflows each have a job called build, and a third party reports a build too.
    let build = |workflow, workflow_name, reporter| CheckData {
        workflow,
        workflow_name,
        reporter,
        ..CheckData::new("build", false)
    };
    p.checks = vec![
        build(0, "CI", Reporter::Actions),
        build(1, "Docs", Reporter::Actions),
        build(0, "CI", Reporter::App),
        CheckData::new("lint", true),
    ];
    gh.add_pull("studio", "calc", p);
    let forge = github(&w, "studio");
    let read = || forge.pull(1).unwrap();
    let job = |p: &Pull, label: &str| {
        let check = p.checks.iter().find(|c| rules::check_label(c, &p.checks) == label);
        check.unwrap_or_else(|| panic!("no {label}")).rerunnable().cloned()
    };
    // The one asked for is the one that runs, whatever its namesakes. The app's check and one that
    // passed have nothing to run again.
    let pull = read();
    assert_eq!((job(&pull, "build"), job(&pull, "lint")), (None, None));
    let docs = job(&pull, "Docs / build").unwrap();
    forge.rerun_check(&docs).unwrap_or_else(|e| panic!("run the docs build again: {e}"));
    assert_eq!(gh.actions_asked("studio", "calc"), [format!("jobs/{}", hub::job_id(1, 1))]);

    // GitHub's own words, whatever they are, then what Ana can do about it.
    for (status, message) in [
        (403, "This workflow run is already running"),
        (403, "Unable to retry this workflow run because it was created over a month ago"),
        (403, "Resource not accessible by personal access token"),
        (404, "Not Found"),
    ] {
        gh.refuse_reruns(status, message);
        for error in [forge.rerun_check(&docs).unwrap_err(), forge.rerun_failed(&pull).unwrap_err()] {
            let error = error.to_string();
            assert!(error.contains(message), "{error}");
            assert!(!error.contains("the token isn't allowed") && !error.contains("this repository (404)"), "{error}");
            let advice = if status == 403 { "write access" } else { "Refresh" };
            assert!(error.contains(advice), "{error}");
        }
    }
}

#[test]
fn opening_a_pull_request_is_suggested_only_for_work_that_has_none() {
    let w = World::new();
    let r = w.repo("github.com", "studio", "calc");
    r.commit(ANA, w.ago(days(9)), "Start the calculator", &["a"]);
    r.push("main");
    let gh = w.hub();
    let worktree = |name: &str, args: &[&str]| {
        let path = w.root().join(name);
        r.git(&[&["worktree", "add", "--quiet", &path.display().to_string()][..], args].concat());
        w.open(&path)
    };
    // The main checkout moves off main, and a second worktree takes it.
    r.git(&["checkout", "--quiet", "-b", "elsewhere"]);
    worktree("on-main", &["main"]);
    // Nothing is asked about it: in a busy repository, hundreds of forks propose from their main.
    gh.script("Proposed", Some("{}"));
    let on_main = Work::read(w.env(), r.path(), Some(&*github(&w, "studio"))).unwrap();
    assert_eq!((on_main.entries, on_main.open.unwrap().branches), (vec![], Ok(vec![])));
    gh.script("Proposed", None);
    // Ana pushed `fix` to a fork of their own by its address, so nothing here records where it went, and
    // opened #5 from there. `spike` is only here.
    let fix = worktree("fix", &["-b", "fix", "main"]);
    let head = fix.commit(ANA, w.ago(days(2)), "Fix rounding", &["b"]);
    worktree("spike", &["-b", "spike", "main"]).commit(ANA, w.ago(days(1)), "Try fractions", &["c"]);
    let from_fork = |head: &str, sha: &str, n| PullData {
        fork_owner: Some("ana-ruiz"),
        ..PullData::new(n, hub::ANA, head, sha, w.ago(days(2)))
    };
    gh.add_pull("studio", "calc", from_fork("fix", &head, 5));
    let suggested = |w: &World, repo: &std::path::Path, owner: &str| -> Vec<String> {
        let work = Work::read(w.env(), repo, Some(&*github(w, owner))).unwrap_or_else(|e| panic!("{e}"));
        let of = |i: &Item| match i {
            Item::Worktree(p) => p.file_name().unwrap().to_string_lossy().into_owned(),
            Item::Pull(n) => format!("#{n}"),
        };
        work.entries.iter().filter(|e| e.section == Section::Unproposed).map(|e| of(&e.item)).collect()
    };
    assert_eq!(suggested(&w, r.path(), "studio"), ["spike"]);
    gh.edit_pull("studio", "calc", 5, |p| p.merged = true);
    assert_eq!(suggested(&w, r.path(), "studio"), ["spike"], "it had one, though it's done");
    // One Lea opened from a branch called spike isn't Ana's.
    let leas =
        |branch: &str, n| PullData { fork_owner: Some("lea-brandt"), author: hub::LEA, ..from_fork(branch, &head, n) };
    gh.add_pull("studio", "calc", leas("spike", 8));
    assert_eq!(suggested(&w, r.path(), "studio"), ["spike"]);
    // Signed out, the worktree on main isn't work waiting for a pull request either.
    let offline = Work::read(w.env(), r.path(), None).unwrap();
    assert!(!offline.entries.iter().any(|e| matches!(&e.item, Item::Worktree(p) if p.ends_with("on-main"))));

    // From a clone of the fork itself, whose pull requests live in studio's repository.
    let (studio, fork) = (w.remote("github.com", "studio", "calc"), w.remote("github.com", "ana-ruiz", "calc"));
    w.git(w.root(), &["clone", "--quiet", "--bare", &studio.display().to_string(), &fork.display().to_string()]);
    let clone = w.root().join("fork");
    w.git(w.root(), &["clone", "--quiet", "git@github.com:ana-ruiz/calc.git", &clone.display().to_string()]);
    let f = w.open(&clone);
    gh.fork("ana-ruiz", "calc", "studio");
    for name in ["rounding", "roots"] {
        let path = w.root().join(format!("fork-{name}"));
        f.git(&["worktree", "add", "--quiet", "-b", name, &path.display().to_string(), "main"]);
        let sha = w.open(&path).commit(ANA, w.ago(days(1)), name, &["d"]);
        f.git(&["push", "--quiet", "origin", name]);
        if name == "rounding" {
            gh.add_pull("studio", "calc", from_fork(name, &sha, 6));
        }
    }
    // Lea's fork has a branch called roots in a pull request too, which isn't Ana's.
    gh.add_pull("studio", "calc", leas("roots", 7));
    assert_eq!(suggested(&w, f.path(), "ana-ruiz"), ["fork-roots"]);

    // studio starts asking for single sign-on, which this token hasn't been through. Whether there
    // are pull requests can't be known, so none is suggested, but the work is still listed.
    let refused = "Resource protected by organization SAML enforcement";
    gh.script("Parent", Some(&json!({ "errors": [{ "type": "FORBIDDEN", "message": refused }] }).to_string()));
    let work = Work::read(w.env(), f.path(), Some(&*github(&w, "ana-ruiz"))).unwrap_or_else(|e| panic!("{e}"));
    let sections: Vec<Section> = work.entries.iter().map(|e| e.section).collect();
    assert_eq!(sections, [Section::Local, Section::Local], "rounding and roots");
    assert!(work.open.unwrap().branches.unwrap_err().contains(refused));
}
