//! A pull request as the fake's GraphQL answers read it: its review, whether it can merge, its
//! checks and its threads, worked out the way GitHub does, which isn't always the way its field
//! names read. What real answers show (182 open pull requests of six busy repositories):
//!
//! - `latestReviews` is each person's newest review of any kind, so a comment hides the verdict
//!   before it. It leaves out the author, and everyone whose review is asked for again.
//! - `latestOpinionatedReviews` is each person's newest verdict. Neither a comment nor a new
//!   request takes it away; only another verdict or a dismissal does.

use serde_json::{Value, json};

use super::admin::Settings;
use super::graphql::bound;
use super::{CheckData, CommentData, Person, PullData, Reporter, ReviewData, State, Verdict};

pub(super) fn person(p: &Person) -> Value {
    json!({ "login": p.login, "name": p.name })
}

/// A pull request's id: `PR_<owner>_<name>_<number>`.
pub(super) fn node_id(owner: &str, name: &str, number: u64) -> String {
    format!("PR_{owner}_{name}_{number}")
}

pub(super) fn summary(owner: &str, name: &str, p: &PullData) -> Value {
    json!({
        "number": p.number,
        "title": p.title,
        "state": if p.merged { "MERGED" } else { "OPEN" },
        "isDraft": p.draft && !p.merged,
        "url": format!("https://github.com/{owner}/{name}/pull/{}", p.number),
        "headRefName": p.head_ref,
        "isCrossRepository": p.fork_owner.is_some(),
        "headRepository": { "nameWithOwner": format!("{}/{name}", p.fork_owner.unwrap_or(owner)) },
        "headRefOid": p.head_sha,
        "baseRefName": p.base_ref,
        "mergeCommit": p.merge_commit.as_ref().map(|oid| json!({ "oid": oid })),
        "author": person(&p.author),
    })
}

pub(super) fn verdict_state(v: Verdict) -> &'static str {
    match v {
        Verdict::Comment => "COMMENTED",
        Verdict::Approve => "APPROVED",
        Verdict::RequestChanges => "CHANGES_REQUESTED",
    }
}

/// A comment is public once it isn't part of a pending review.
fn public(p: &PullData, c: &CommentData) -> bool {
    c.review.as_ref().is_none_or(|id| p.reviews.iter().any(|r| r.id == *id && r.verdict.is_some()))
}

/// What merging `p` into its base would do, by real git in the world's bare repository, as
/// GitHub works it out on its own copy.
fn mergeable(s: &State, owner: &str, name: &str, p: &PullData) -> &'static str {
    if p.merged || s.computing.contains(&(format!("{owner}/{name}"), p.number)) {
        return "UNKNOWN";
    }
    let bare = s.remotes.join("github.com").join(owner).join(format!("{name}.git"));
    let base = format!("refs/heads/{}", p.base_ref);
    // A fixture's pull request whose branch was never pushed: as if GitHub had it, cleanly.
    if gxm_core::git::run(&s.env, &bare, &["cat-file", "-e", &format!("{}^{{commit}}", p.head_sha)]).is_err() {
        return "MERGEABLE";
    }
    match gxm_core::git::run(&s.env, &bare, &["merge-tree", "--write-tree", "--no-messages", &base, &p.head_sha]) {
        Ok(_) => "MERGEABLE",
        Err(gxm_core::git::GitError::Failed { code: Some(1), .. }) => "CONFLICTING",
        Err(_) => "UNKNOWN",
    }
}

/// The id of `p`'s check rollup: that of its head commit, so a push makes it another one.
pub(super) fn rollup_id(owner: &str, name: &str, p: &PullData) -> String {
    format!("SCR_{owner}_{name}_{}_{}", p.number, p.head_sha)
}

/// A page of `p`'s checks as `statusCheckRollup.contexts` answers it: `first` after position
/// `from`, the position after the last being the cursor.
pub(super) fn contexts(s: &State, owner: &str, name: &str, p: &PullData, from: usize, first: usize) -> Value {
    let nodes: Vec<Value> = p.checks.iter().enumerate().skip(from).take(first).map(|(i, c)| context(p, i, c)).collect();
    let end = from + nodes.len();
    let looping = s.looping.iter().any(|(r, n, _)| *r == format!("{owner}/{name}") && *n == p.number);
    let (more, cursor) = if looping { (true, "1".to_owned()) } else { (end < p.checks.len(), end.to_string()) };
    let page = json!({ "hasNextPage": more, "endCursor": (!nodes.is_empty()).then_some(cursor) });
    json!({ "nodes": nodes, "pageInfo": page })
}

/// Check `i` of `p` as the rollup lists it: a check run, a GitHub Actions job's or another
/// app's, or a commit status.
fn context(p: &PullData, i: usize, c: &CheckData) -> Value {
    if c.reporter == Reporter::Status {
        let state = match (c.queued, c.passed) {
            (true, _) => "PENDING",
            (false, true) => "SUCCESS",
            (false, false) => "FAILURE",
        };
        return json!({ "__typename": "StatusContext", "context": c.name, "state": state, "description": c.title });
    }
    let started = p.created;
    let done = started.checked_add(jiff::SignedDuration::from_secs(c.seconds)).unwrap_or(started);
    let (status, conclusion, done) = if c.queued {
        ("QUEUED", Value::Null, Value::Null)
    } else {
        ("COMPLETED", json!(if c.passed { "SUCCESS" } else { "FAILURE" }), json!(done.to_string()))
    };
    let run = json!({ "databaseId": super::actions::run_id(p.number, c.workflow), "event": c.event,
                      "workflow": { "name": c.workflow_name } });
    let (id, run) = match c.reporter {
        Reporter::Actions => (json!(super::actions::job_id(p.number, i)), run),
        Reporter::ActionsUnnumbered => (Value::Null, run),
        Reporter::App | Reporter::Status => (json!(super::actions::app_check_id(p.number, i)), Value::Null),
    };
    json!({ "__typename": "CheckRun", "name": c.name, "status": status, "conclusion": conclusion,
            "title": c.title, "startedAt": started.to_string(), "completedAt": done, "databaseId": id,
            "checkSuite": { "workflowRun": run } })
}

/// The rules of `owner/name` that guard `base`: every `rules` entry of its active rule sets for
/// that branch.
fn rules<'a>(settings: Option<&'a Settings>, base: &str) -> Vec<&'a Value> {
    let Some(st) = settings else { return Vec::new() };
    let covers = |pattern: &str| match pattern {
        "~ALL" => true,
        "~DEFAULT_BRANCH" => base == st.default_branch,
        p => {
            let p = p.strip_prefix("refs/heads/").unwrap_or(p);
            p.strip_suffix('*').map_or(p == base, |start| base.starts_with(start))
        }
    };
    let guards = |r: &&Value| {
        let include = r["conditions"]["ref_name"]["include"].as_array();
        r["enforcement"] == "active"
            && r["target"] == "branch"
            && include.is_some_and(|i| i.iter().filter_map(Value::as_str).any(covers))
    };
    st.rulesets.iter().filter(guards).filter_map(|r| r["rules"].as_array()).flatten().collect()
}

/// Each reviewer's newest review that `counts`, in the order they gave them.
fn newest(p: &PullData, counts: impl Fn(&ReviewData) -> bool) -> Vec<&ReviewData> {
    let mut newest: Vec<&ReviewData> = Vec::new();
    for r in p.reviews.iter().filter(|r| r.verdict.is_some() && r.author != p.author && counts(r)) {
        newest.retain(|n| n.author != r.author);
        newest.push(r);
    }
    newest
}

/// Each reviewer's newest verdict: `latestOpinionatedReviews`.
fn opinions(p: &PullData) -> Vec<&ReviewData> {
    newest(p, |r| r.verdict != Some(Verdict::Comment))
}

/// `reviewDecision`: null unless a rule asks for reviews, then what the people who can write to
/// the repository say.
fn decision(settings: Option<&Settings>, p: &PullData) -> Option<&'static str> {
    let needed = rules(settings, &p.base_ref)
        .iter()
        .filter(|r| r["type"] == "pull_request")
        .filter_map(|r| r["parameters"]["required_approving_review_count"].as_u64())
        .max()
        .filter(|n| *n > 0)?;
    let writes = |r: &&&ReviewData| {
        settings.is_none_or(|st| matches!(st.role_of(r.author.login), "write" | "maintain" | "admin"))
    };
    let verdicts: Vec<Option<Verdict>> = opinions(p).iter().filter(writes).map(|r| r.verdict).collect();
    let approvals = verdicts.iter().filter(|v| **v == Some(Verdict::Approve)).count() as u64;
    Some(if verdicts.contains(&Some(Verdict::RequestChanges)) {
        "CHANGES_REQUESTED"
    } else if approvals >= needed {
        "APPROVED"
    } else {
        "REVIEW_REQUIRED"
    })
}

/// `mergeStateStatus`: whether GitHub would merge it now, by the repository's rules.
pub(super) fn merge_state(s: &State, owner: &str, name: &str, p: &PullData) -> &'static str {
    let settings = s.settings.iter().find(|((o, n), _)| o == owner && n == name).map(|(_, st)| st);
    match mergeable(s, owner, name, p) {
        "MERGEABLE" => {}
        "CONFLICTING" => return "DIRTY",
        _ => return "UNKNOWN",
    }
    if p.draft {
        return "DRAFT";
    }
    let rules = rules(settings, &p.base_ref);
    let statuses: Vec<&Value> =
        rules.iter().filter(|r| r["type"] == "required_status_checks").map(|r| &r["parameters"]).collect();
    let passed = |c: &CheckData| c.passed && !c.queued;
    // A required check that never reported holds the merge as much as one that failed.
    let met = |required: &Value| p.checks.iter().any(|c| required["context"] == c.name.as_str() && passed(c));
    let required = statuses.iter().filter_map(|r| r["required_status_checks"].as_array()).flatten();
    if matches!(decision(settings, p), Some("REVIEW_REQUIRED" | "CHANGES_REQUESTED")) || !required.into_iter().all(met)
    {
        return "BLOCKED";
    }
    let bare = s.remotes.join("github.com").join(owner).join(format!("{name}.git"));
    let base = format!("refs/heads/{}", p.base_ref);
    let up_to_date = || gxm_core::git::run(&s.env, &bare, &["merge-base", "--is-ancestor", &base, &p.head_sha]).is_ok();
    if statuses.iter().any(|r| r["strict_required_status_checks_policy"] == true) && !up_to_date() {
        return "BEHIND";
    }
    if p.checks.iter().all(passed) { "CLEAN" } else { "UNSTABLE" }
}

/// A page of `p`'s review threads: `first` after position `from`.
pub(super) fn threads(p: &PullData, from: usize, first: usize) -> Value {
    let open: Vec<_> = p.threads.iter().filter(|t| t.comments.first().is_some_and(|c| public(p, c))).collect();
    let nodes: Vec<Value> = open
        .iter()
        .skip(from)
        .take(first)
        .map(|t| {
            let comments: Vec<Value> = t.comments.iter().filter(|c| public(p, c)).map(comment).collect();
            json!({ "id": t.id, "isResolved": t.resolved, "path": t.path, "line": t.line, "diffSide": t.side,
                    "comments": { "nodes": comments } })
        })
        .collect();
    let end = from + nodes.len();
    let page = json!({ "hasNextPage": end < open.len(), "endCursor": (!nodes.is_empty()).then(|| end.to_string()) });
    json!({ "nodes": nodes, "pageInfo": page })
}

fn comment(c: &CommentData) -> Value {
    json!({ "author": person(&c.author), "body": c.body, "createdAt": c.at.to_string() })
}

fn review(r: &ReviewData) -> Value {
    json!({
        "author": person(&r.author),
        "state": r.verdict.map_or("PENDING", verdict_state),
        "body": r.body,
        "submittedAt": r.at.to_string(),
        "commit": r.commit.as_ref().map(|oid| json!({ "oid": oid })),
    })
}

/// `p` in full, with the fields `query` asks for.
pub(super) fn pull(s: &State, owner: &str, name: &str, p: &PullData, query: &str) -> Value {
    let mut v = summary(owner, name, p);
    let list = |nodes: Vec<Value>| json!({ "nodes": nodes });
    let reviews = |rs: Vec<&ReviewData>| list(rs.into_iter().map(review).collect());
    let submitted: Vec<&ReviewData> = p.reviews.iter().filter(|r| r.verdict.is_some()).collect();
    let asked_again = |r: &ReviewData| p.requested.iter().any(|q| q.person == r.author);
    let settings = s.settings.iter().find(|((o, n), _)| o == owner && n == name).map(|(_, st)| st);
    v["id"] = json!(node_id(owner, name, p.number));
    v["body"] = json!(p.body);
    v["createdAt"] = json!(p.created.to_string());
    v["mergeable"] = json!(mergeable(s, owner, name, p));
    v["mergeStateStatus"] = json!(merge_state(s, owner, name, p));
    v["reviewDecision"] = json!(decision(settings, p));
    v["commits"] = json!({ "totalCount": p.commits });
    // Each request, then when it was made. A team answers only to a query that asks about teams.
    let mut asked: Vec<(Value, String)> = p.requested.iter().map(|r| (person(&r.person), r.at.to_string())).collect();
    asked.extend(s.team_requests.iter().filter(|t| t.repo == format!("{owner}/{name}") && t.number == p.number).map(
        |t| {
            let team = json!({ "__typename": "Team", "name": t.team, "combinedSlug": format!("{owner}/{}", t.team) });
            (if query.contains("... on Team") { team } else { json!({ "__typename": "Team" }) }, t.at.to_string())
        },
    ));
    v["reviewRequests"] = list(asked.iter().map(|(who, _)| json!({ "requestedReviewer": who })).collect());
    v["timelineItems"] =
        list(asked.iter().map(|(who, at)| json!({ "createdAt": at, "requestedReviewer": who })).collect());
    v["latestReviews"] = reviews(newest(p, |r| !asked_again(r)));
    v["latestOpinionatedReviews"] = reviews(opinions(p));
    v["viewerLatestReview"] =
        p.reviews.iter().rfind(|r| r.author == s.viewer && r.verdict.is_some()).map_or(Value::Null, review);
    v["reviews"] = reviews(submitted.into_iter().take(bound(query, "reviews(")).collect());
    v["comments"] = list(p.comments.iter().map(comment).collect());
    v["reviewThreads"] = threads(p, 0, bound(query, "reviewThreads("));
    // GitHub has no rollup for a commit nothing reported on.
    let first = bound(query, "contexts(");
    let rollup = (!p.checks.is_empty())
        .then(|| json!({ "id": rollup_id(owner, name, p), "contexts": contexts(s, owner, name, p, 0, first) }));
    v["lastCommit"] = json!({ "nodes": [{ "commit": { "statusCheckRollup": rollup } }] });
    // Like GitHub, answer only what was asked: a field the app forgets to ask for isn't there.
    if let Some(fields) = v.as_object_mut() {
        fields.retain(|field, _| query.contains(field.as_str()));
    }
    v
}
